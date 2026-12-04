//! Screenshot: one decoded BGRA frame to a PNG file.

use std::io::Write;
use std::path::{Path, PathBuf};

/// Writes one BGRA frame (top row first) as a PNG.
pub fn save_png(bgra: &[u8], width: u32, height: u32, path: &Path) -> Result<(), String> {
    let file = std::fs::File::create(path).map_err(|e| e.to_string())?;
    let mut w = std::io::BufWriter::new(file);
    let mut enc = png::Encoder::new(&mut w, width, height);
    enc.set_color(png::ColorType::Rgba);
    enc.set_depth(png::BitDepth::Eight);
    let mut writer = enc.write_header().map_err(|e| e.to_string())?;
    writer.write_image_data(bgra).map_err(|e| e.to_string())?;
    drop(writer); // finalizes the PNG (IEND) before flushing the buffer
    w.flush().map_err(|e| e.to_string())
}

/// Suggested screenshot file name inside `dir`.
pub fn default_name(dir: &Path, now_ms: u128) -> PathBuf {
    dir.join(format!("pantul-{now_ms}.png"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn writes_a_valid_png() {
        let dir = std::env::temp_dir();
        let path = default_name(&dir, 42);
        let _ = std::fs::remove_file(&path);
        let px = [10u8, 20, 30, 255, 40, 50, 60, 255]; // 2x1 RGBA
        save_png(&px, 2, 1, &path).unwrap();
        let bytes = std::fs::read(&path).unwrap();
        assert!(bytes.starts_with(&[0x89, b'P', b'N', b'G']));
        std::fs::remove_file(&path).ok();
    }

    #[test]
    fn name_has_png_suffix() {
        assert_eq!(
            default_name(Path::new("/tmp/out"), 7),
            PathBuf::from("/tmp/out/pantul-7.png")
        );
    }
}
