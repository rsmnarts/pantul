//! The pinned, unmodified scrcpy server (Apache-2.0): downloaded on first
//! Android use, pushed to the phone at session start and left there only for
//! the session. Checksum: `docs/THIRD_PARTY.md`.

use std::io::Read;
use std::path::{Path, PathBuf};

/// Pinned scrcpy release. The server's first CLI argument must match this
/// version exactly (`Server.java` version check).
pub const SCRCPY_VERSION: &str = "5.0.1";

/// File name the server jar is stored under on the desktop.
pub const SERVER_JAR: &str = "pantul-scrcpy-server.jar";

/// On-phone path the server jar is pushed to.
pub const DEVICE_PATH: &str = "/data/local/tmp/pantul-scrcpy-server.jar";

/// Official release URL for the pinned version.
pub const SERVER_URL: &str =
    "https://github.com/Genymobile/scrcpy/releases/download/v5.0.1/scrcpy-server-v5.0.1";

/// SHA-256 of the pinned release jar (computed from the official file).
pub const SERVER_SHA256: &str = "764eb6f79811d5211fe9df341120882ba9994c7a61b897d7bf3fb662e53bc536";

/// `<base>/pantul-scrcpy-server.jar`.
pub fn server_path(base: &Path) -> PathBuf {
    base.join(SERVER_JAR)
}

/// Ensures the pinned server jar is in `base`, downloading and checksumming it
/// if needed. Returns its bytes for the push.
pub fn ensure_server(base: &Path) -> Result<Vec<u8>, String> {
    let path = server_path(base);
    if let Ok(bytes) = std::fs::read(&path) {
        if matches_checksum(&bytes) {
            return Ok(bytes);
        }
        log::warn!("scrcpy: stored server jar mismatched its checksum; re-downloading");
        let _ = std::fs::remove_file(&path);
    }
    let bytes = fetch_server()?;
    std::fs::create_dir_all(base).map_err(|e| format!("scrcpy server store: {e}"))?;
    std::fs::write(&path, &bytes).map_err(|e| format!("scrcpy server store: {e}"))?;
    Ok(bytes)
}

/// The downloaded jar is only usable when it is exactly the pinned release.
pub fn matches_checksum(bytes: &[u8]) -> bool {
    crate::adb::sha256_hex(bytes) == SERVER_SHA256
}

fn fetch_server() -> Result<Vec<u8>, String> {
    log::info!("scrcpy: download server v{SCRCPY_VERSION}");
    let response = ureq::get(SERVER_URL)
        .timeout(std::time::Duration::from_secs(120))
        .call()
        .map_err(|e| format!("scrcpy server download failed: {e}"))?;
    let mut bytes = Vec::new();
    response
        .into_reader()
        .read_to_end(&mut bytes)
        .map_err(|e| format!("scrcpy server download interrupted: {e}"))?;
    if !matches_checksum(&bytes) {
        let got = crate::adb::sha256_hex(&bytes);
        return Err(format!(
            "scrcpy server checksum mismatch: got {got}, expected {SERVER_SHA256}"
        ));
    }
    Ok(bytes)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn constants_are_consistent() {
        assert!(SERVER_URL.contains(SCRCPY_VERSION));
        assert_eq!(SERVER_SHA256.len(), 64);
        assert_eq!(
            server_path(Path::new("/x")),
            PathBuf::from("/x/").join(SERVER_JAR)
        );
    }

    #[test]
    fn wrong_stored_copy_fails_the_checksum() {
        // No network in tests: a wrong file must never be accepted as the
        // pinned server.
        assert!(!matches_checksum(b"nope"));
        assert!(!matches_checksum(&[]));
    }
}
