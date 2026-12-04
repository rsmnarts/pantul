//! Update checks: ask the release feed what the newest build is, and verify a
//! downloaded artifact against its published SHA-256 before anything runs.
//!
//! No network call happens at startup unless the caller asks, and a failed
//! check is never fatal — an offline machine keeps working.

use std::io::Read;
use std::time::Duration;

use serde::Deserialize;
use sha2::{Digest, Sha256};

/// What the release feed says about the newest build.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Release {
    /// The version without a leading `v` (`0.2.0`).
    pub version: String,
    /// Where the platform's artifact lives.
    pub asset_url: String,
    /// The artifact's published SHA-256, lowercase hex.
    pub sha256: String,
}

/// Compares two dotted versions numerically.
///
/// `0.10.0` is newer than `0.9.0`, which string comparison would get wrong.
pub fn is_newer(candidate: &str, current: &str) -> bool {
    let parse = |v: &str| -> Vec<u64> {
        v.trim_start_matches('v')
            .split('.')
            .map(|part| part.parse::<u64>().unwrap_or(0))
            .collect()
    };
    let (a, b) = (parse(candidate), parse(current));
    for i in 0..a.len().max(b.len()) {
        let (x, y) = (
            a.get(i).copied().unwrap_or(0),
            b.get(i).copied().unwrap_or(0),
        );
        if x != y {
            return x > y;
        }
    }
    false
}

/// The lowercase hex SHA-256 of `bytes`.
pub fn sha256_hex(bytes: &[u8]) -> String {
    let mut hasher = Sha256::new();
    hasher.update(bytes);
    hasher
        .finalize()
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect()
}

/// True when `bytes` match the published digest.
///
/// The comparison is case-insensitive because release notes are written by
/// hand, and a mismatched digest must stop an update rather than warn about it.
pub fn verify(bytes: &[u8], expected_hex: &str) -> bool {
    let actual = sha256_hex(bytes);
    actual.eq_ignore_ascii_case(expected_hex.trim())
}

/// A parsed GitHub release response, kept minimal.
#[derive(Deserialize)]
struct GhRelease {
    tag_name: String,
    assets: Vec<GhAsset>,
}

#[derive(Deserialize)]
struct GhAsset {
    name: String,
    browser_download_url: String,
    #[serde(default)]
    digest: Option<String>,
}

/// The asset name this platform downloads.
pub fn platform_asset() -> &'static str {
    #[cfg(all(target_os = "macos", target_arch = "aarch64"))]
    return "pantul-aarch64-apple-darwin.dmg";
    #[cfg(all(target_os = "macos", target_arch = "x86_64"))]
    return "pantul-x86_64-apple-darwin.dmg";
    #[cfg(target_os = "windows")]
    return "pantul-x86_64-pc-windows-msvc.msi";
    #[cfg(not(any(target_os = "macos", target_os = "windows")))]
    return "pantul-linux.tar.gz";
}

/// Fetches the newest release for this platform.
///
/// `feed_url` is the GitHub `releases/latest` endpoint; the test points it at a
/// local server. The SHA-256 comes from the release JSON's `digest` field when
/// present (`sha256:...`), which GitHub fills in for uploaded assets.
pub fn check(feed_url: &str, current: &str) -> Result<Option<Release>, String> {
    let body = http_get(feed_url)?;
    parse_release(&body, current)
}

/// Parses a release payload; `None` when this build is already current.
pub fn parse_release(body: &str, current: &str) -> Result<Option<Release>, String> {
    let release: GhRelease =
        serde_json::from_str(body).map_err(|e| format!("release feed: {e}"))?;
    let version = release.tag_name.trim_start_matches('v').to_string();
    if !is_newer(&version, current) {
        return Ok(None);
    }
    let wanted = platform_asset();
    let asset = release
        .assets
        .iter()
        .find(|a| a.name == wanted)
        .ok_or_else(|| format!("release {version} has no asset named {wanted}"))?;
    let digest = asset
        .digest
        .as_deref()
        .and_then(|d| d.strip_prefix("sha256:"))
        .ok_or_else(|| format!("release {version} publishes no sha256 for {wanted}"))?;
    Ok(Some(Release {
        version,
        asset_url: asset.browser_download_url.clone(),
        sha256: digest.to_ascii_lowercase(),
    }))
}

fn http_get(url: &str) -> Result<String, String> {
    let agent = ureq::AgentBuilder::new()
        .timeout_connect(Duration::from_secs(5))
        .timeout_read(Duration::from_secs(10))
        .build();
    let response = agent
        .get(url)
        .set("User-Agent", "Pantul-update-check")
        .call()
        .map_err(|e| format!("update check: {e}"))?;
    let mut body = String::new();
    response
        .into_reader()
        .take(1 << 20) // 1 MiB is far more than a release payload
        .read_to_string(&mut body)
        .map_err(|e| format!("update check: {e}"))?;
    Ok(body)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn numeric_versions_compare_by_number_not_text() {
        assert!(is_newer("0.10.0", "0.9.0"), "0.10 is after 0.9");
        assert!(is_newer("1.0.0", "0.99.99"));
        assert!(!is_newer("0.1.0", "0.1.0"));
        assert!(!is_newer("0.1.0", "0.2.0"));
        assert!(is_newer("v0.2.0", "0.1.0"), "a leading v is tolerated");
    }

    #[test]
    fn digest_matches_case_insensitively() {
        let bytes = b"pantul";
        let upper = sha256_hex(bytes).to_uppercase();
        assert!(verify(bytes, &upper));
        assert!(verify(bytes, &format!("  {upper}  ")));
    }

    #[test]
    fn a_wrong_digest_is_refused() {
        assert!(!verify(b"tampered", &sha256_hex(b"original")));
    }

    #[test]
    fn a_current_build_needs_no_update() {
        let body = r#"{"tag_name":"v0.1.0","assets":[]}"#;
        assert_eq!(parse_release(body, "0.1.0").unwrap(), None);
    }

    #[test]
    fn a_newer_build_uses_this_platforms_asset() {
        let body = format!(
            r#"{{"tag_name":"v0.2.0","assets":[
                {{"name":"other.dmg","browser_download_url":"https://x/other","digest":"sha256:aa"}},
                {{"name":"{}","browser_download_url":"https://x/want","digest":"sha256:ABCDEF"}}
            ]}}"#,
            platform_asset()
        );
        let release = parse_release(&body, "0.1.0").unwrap().unwrap();
        assert_eq!(release.version, "0.2.0");
        assert_eq!(release.asset_url, "https://x/want");
        assert_eq!(release.sha256, "abcdef", "digest is lowercased");
    }

    #[test]
    fn a_release_without_a_digest_is_refused() {
        // Refusing beats downloading something that cannot be verified.
        let body = format!(
            r#"{{"tag_name":"v0.2.0","assets":[{{"name":"{}","browser_download_url":"https://x/want"}}]}}"#,
            platform_asset()
        );
        let err = parse_release(&body, "0.1.0").unwrap_err();
        assert!(err.contains("sha256"), "unhelpful error: {err}");
    }

    #[test]
    fn a_release_without_our_asset_names_the_asset() {
        let body = r#"{"tag_name":"v0.2.0","assets":[]}"#;
        let err = parse_release(body, "0.1.0").unwrap_err();
        assert!(err.contains(platform_asset()), "unhelpful error: {err}");
    }
}
