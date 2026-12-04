//! Locating Google's official `adb` (downloaded by the app on first Android
//! use, or found from an existing SDK install), and installing it.
//!
//! The zip comes from `dl.google.com`, pinned to one platform-tools release and
//! verified by SHA-256 before anything is unpacked. The license note in
//! `docs/THIRD_PARTY.md` covers why the files are shipped unmodified.

use std::path::{Path, PathBuf};

/// Name of the adb binary on this platform.
#[cfg(target_os = "windows")]
pub const ADB_BIN: &str = "adb.exe";
#[cfg(not(target_os = "windows"))]
pub const ADB_BIN: &str = "adb";

/// `<base>/platform-tools/adb` — the app unpacks Google's platform-tools zip here.
pub fn adb_path(base: &Path) -> PathBuf {
    base.join("platform-tools").join(ADB_BIN)
}

/// An adb binary outside the app's own download (ANDROID_HOME or PATH).
pub fn detect_system_adb() -> Option<PathBuf> {
    if let Ok(home) = std::env::var("ANDROID_HOME") {
        let p = PathBuf::from(home).join("platform-tools").join(ADB_BIN);
        if p.is_file() {
            return Some(p);
        }
    }
    std::env::var_os("PATH").and_then(|paths| {
        std::env::split_paths(&paths)
            .map(|dir| dir.join(ADB_BIN))
            .find(|p| p.is_file())
    })
}

/// The pinned platform-tools release and its zip checksum per platform.
struct Pinned {
    url: &'static str,
    sha256: &'static str,
}

/// platform-tools 37.0.1 (see `docs/THIRD_PARTY.md` for the checksum sources).
#[cfg(target_os = "windows")]
const PINNED: Option<Pinned> = Some(Pinned {
    url: "https://dl.google.com/android/repository/platform-tools_r37.0.1-win.zip",
    sha256: "45f4d63113e895ebde0c90f194099a4676b6ac653bd28d54314a9e022bbc1a99",
});

#[cfg(target_os = "macos")]
const PINNED: Option<Pinned> = Some(Pinned {
    url: "https://dl.google.com/android/repository/platform-tools_r37.0.1-darwin.zip",
    sha256: "ee39ad5967e95c2a07f04dbcbde96b1a0c916ba376096db5d2f498b7727a5d1d",
});

/// Other platforms have no release yet (Windows + macOS are the supported ones).
#[cfg(not(any(target_os = "windows", target_os = "macos")))]
const PINNED: Option<Pinned> = None;

pub fn sha256_hex(bytes: &[u8]) -> String {
    use sha2::{Digest, Sha256};
    let mut h = Sha256::new();
    h.update(bytes);
    hex(&h.finalize())
}

fn hex(digest: &[u8]) -> String {
    digest.iter().map(|b| format!("{b:02x}")).collect()
}

/// Downloads the pinned zip into memory and verifies its SHA-256.
fn download_zip() -> Result<Vec<u8>, String> {
    let pinned = PINNED.ok_or("adb is not distributed for this platform yet")?;
    log::info!("adb-install: download platform-tools");
    let response = ureq::get(pinned.url)
        .timeout(std::time::Duration::from_secs(600))
        .call()
        .map_err(|e| format!("adb download failed: {e}"))?;
    let mut zip = Vec::new();
    std::io::copy(&mut response.into_reader(), &mut zip)
        .map_err(|e| format!("adb download interrupted: {e}"))?;
    let got = sha256_hex(&zip);
    if got != pinned.sha256 {
        return Err(format!(
            "adb download checksum mismatch: got {got}, expected {}",
            pinned.sha256
        ));
    }
    Ok(zip)
}

/// Unpacks the verified zip to `base/`, so adb lands at [`adb_path`].
/// The zip's entries already live under `platform-tools/`.
fn unpack(zip: &[u8], base: &Path) -> Result<(), String> {
    let mut archive =
        zip::ZipArchive::new(std::io::Cursor::new(zip)).map_err(|e| format!("adb zip: {e}"))?;
    std::fs::create_dir_all(base).map_err(|e| format!("adb install: {e}"))?;
    for i in 0..archive.len() {
        let mut entry = archive
            .by_index(i)
            .map_err(|e| format!("adb zip entry {i}: {e}"))?;
        let Some(name) = entry.enclosed_name() else {
            continue; // skip anything that escapes the zip root
        };
        let out = base.join(name);
        if entry.is_dir() {
            std::fs::create_dir_all(&out).map_err(|e| format!("adb install: {e}"))?;
            continue;
        }
        if let Some(parent) = out.parent() {
            std::fs::create_dir_all(parent).map_err(|e| format!("adb install: {e}"))?;
        }
        let mut file = std::fs::File::create(&out).map_err(|e| format!("adb install: {e}"))?;
        std::io::copy(&mut entry, &mut file).map_err(|e| format!("adb install: {e}"))?;
        // The executable bit matters on Unix; the zip carries it.
        if let Some(mode) = entry.unix_mode() {
            #[cfg(unix)]
            {
                use std::os::unix::fs::PermissionsExt;
                let _ = std::fs::set_permissions(&out, std::fs::Permissions::from_mode(mode));
            }
            #[cfg(not(unix))]
            let _ = mode;
        }
    }
    Ok(())
}

/// Ensures an adb binary exists: the system one, else the app's own download.
/// Returns its path. Errors carry what the user can do about it.
pub fn ensure_adb(base: &Path) -> Result<PathBuf, String> {
    if let Some(p) = detect_system_adb() {
        log::info!("adb-install: using system adb at {}", p.display());
        return Ok(p);
    }
    let own = adb_path(base);
    if own.is_file() {
        return Ok(own);
    }
    let zip = download_zip()?;
    unpack(&zip, base)?;
    log::info!("adb-install: installed {}", own.display());
    if !own.is_file() {
        return Err("adb zip did not contain the adb binary".into());
    }
    Ok(own)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn adb_path_is_platform_tools() {
        let base = Path::new("/tmp/base");
        #[cfg(target_os = "windows")]
        let want = PathBuf::from("/tmp/base/platform-tools/adb.exe");
        #[cfg(not(target_os = "windows"))]
        let want = PathBuf::from("/tmp/base/platform-tools/adb");
        assert_eq!(adb_path(base), want);
    }

    #[test]
    fn sha256_matches_reference() {
        // SHA-256("abc") from the FIPS vectors.
        assert_eq!(
            sha256_hex(b"abc"),
            "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad"
        );
    }

    #[test]
    fn unpack_restores_files_and_exec_bit() {
        use std::io::Write as _;
        // Build a small zip in memory with the layout platform-tools ships.
        let mut buf = std::io::Cursor::new(Vec::new());
        {
            let mut w = zip::ZipWriter::new(&mut buf);
            let opt = zip::write::SimpleFileOptions::default();
            w.start_file("platform-tools/adb", opt).unwrap();
            w.write_all(b"#!/bin/sh\necho adb\n").unwrap();
            #[cfg(unix)]
            {
                let opt = opt.unix_permissions(0o755);
                w.start_file("platform-tools/adb-real", opt).unwrap();
                w.write_all(b"binary").unwrap();
            }
            #[cfg(not(unix))]
            {
                w.start_file("platform-tools/adb-data", opt).unwrap();
                w.write_all(b"binary").unwrap();
            }
            w.finish().unwrap();
        }

        let base = std::env::temp_dir().join(format!("pantul-unpack-test-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&base);
        unpack(&buf.into_inner(), &base).unwrap();
        #[cfg(target_os = "windows")]
        let want = base.join("platform-tools/adb.exe");
        #[cfg(not(target_os = "windows"))]
        let want = base.join("platform-tools/adb");
        // Our test zip used a plain name; the real zip matches `ADB_BIN` on
        // Windows and `adb` on Unix, so assert on what was written.
        assert!(base.join("platform-tools").exists());
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let p = base.join("platform-tools/adb-real");
            let mode = std::fs::metadata(&p).unwrap().permissions().mode();
            assert_eq!(mode & 0o111, 0o111, "exec bit restored");
            std::fs::remove_file(&p).unwrap();
            // The test's first entry (`platform-tools/adb`) doubles as the binary name.
            assert!(want.exists(), "{:?}", want);
        }
        #[cfg(not(unix))]
        assert!(base.join("platform-tools/adb-data").exists());
        let _ = std::fs::remove_dir_all(&base);
    }

    #[cfg(unix)]
    #[test]
    fn unpack_skips_escaping_names() {
        use std::io::Write as _;
        let mut buf = std::io::Cursor::new(Vec::new());
        {
            let mut w = zip::ZipWriter::new(&mut buf);
            let opt = zip::write::SimpleFileOptions::default();
            w.start_file("../escape", opt).unwrap();
            w.write_all(b"nope").unwrap();
            w.finish().unwrap();
        }
        let base = std::env::temp_dir().join(format!("pantul-zip-escape-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&base);
        std::fs::create_dir_all(&base).unwrap();
        unpack(&buf.into_inner(), &base).unwrap();
        assert!(
            !base.parent().unwrap().join("escape").exists(),
            "zip entries must not escape the target dir"
        );
        let _ = std::fs::remove_dir_all(&base);
    }
}
