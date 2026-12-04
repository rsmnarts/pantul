//! Mounting the developer disk image when the device has none.
//!
//! On iOS 17+ the `com.apple.coredevice.*` services only appear once a
//! DeveloperDiskImage cryptex is installed. iOS 26 sometimes has it mounted
//! already, which is why one phone advertises 82 services and another
//! advertises none at all from the same code.
//!
//! The image itself is shipped by Xcode at
//! `/Library/Developer/DeveloperDiskImages/iOS_DDI/Restore`, and `idevice`
//! can personalize and install it through `cryptexd` — no FairPlay key, no
//! signing identity of our own.
//!
//! Nothing is installed silently: the caller decides, because writing to a
//! developer image is a visible change on the user's phone.

use std::path::{Path, PathBuf};

/// Where Xcode keeps developer disk images on macOS.
pub const SYSTEM_DDI_DIRS: [&str; 2] = [
    "/Library/Developer/DeveloperDiskImages",
    "/Applications/Xcode.app/Contents/Developer/Platforms/iPhoneOS.platform/Library/Developer/CoreDevice/DeveloperDiskImages",
];

/// The `Restore` directory of the iOS developer disk image, if present.
///
/// The bundle layout is `<root>/iOS_DDI/Restore` on current Xcode releases and
/// `<root>/iOS_DDI.dmg` on older ones; only the unpacked form can be
/// personalized without mounting a DMG, so only it is returned.
pub fn find_restore_dir() -> Option<PathBuf> {
    for base in SYSTEM_DDI_DIRS {
        let candidate = Path::new(base).join("iOS_DDI").join("Restore");
        if candidate.join("BuildManifest.plist").is_file() {
            return Some(candidate);
        }
    }
    // `Library/Developer` also holds a per-user copy on some installs.
    if let Some(home) = std::env::var_os("HOME") {
        let candidate =
            Path::new(&home).join("Library/Developer/DeveloperDiskImages/iOS_DDI/Restore");
        if candidate.join("BuildManifest.plist").is_file() {
            return Some(candidate);
        }
    }
    None
}

/// The build the local developer disk image was made for, e.g. `27A5194q`.
///
/// Useful in a message: matching it against the phone's iOS version explains
/// a mismatch without guesswork.
pub fn local_ddi_build(restore_dir: &Path) -> Option<String> {
    let version = restore_dir.parent()?.join("version.plist");
    let bytes = std::fs::read(version).ok()?;
    let dict: plist::Dictionary = plist::from_bytes(&bytes).ok()?;
    dict.get("ProductBuildVersion")
        .and_then(|v| v.as_string())
        .map(str::to_string)
}

/// What to tell the user when no image can be found or installed.
pub fn missing_hint() -> String {
    "This iPhone has no developer disk image mounted, so iOS does not offer its \
     display service yet. Install Xcode (or Xcode beta) and connect the phone once; \
     Pantul can mount the image it ships."
        .to_string()
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The real image on this machine must be readable by the code that
    /// installs it: a manifest or payload key that does not parse would fail
    /// only at mount time on a user's phone.
    #[test]
    fn the_local_image_parses_into_installable_assets() {
        let Some(dir) = find_restore_dir() else {
            println!("skipped: no developer disk image on this machine");
            return;
        };
        let rt = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .expect("runtime");
        let assets = rt.block_on(idevice::services::cryptexd::Cryptex1Assets::load(&dir));
        match assets {
            Ok(a) => {
                assert!(!a.image.is_empty(), "the image payload must not be empty");
                assert!(
                    !a.trustcache.is_empty(),
                    "the trust cache payload must not be empty"
                );
                assert!(
                    a.nonce_domain().is_ok(),
                    "the build identity must carry a nonce domain"
                );
                println!(
                    "image {} bytes, trust cache {} bytes",
                    a.image.len(),
                    a.trustcache.len()
                );
            }
            Err(e) => panic!("the local developer image did not parse: {e}"),
        }
    }

    #[test]
    fn a_missing_directory_is_reported_as_none_not_an_error() {
        // The search must be safe on a machine with no Xcode at all.
        let dir = Path::new("/nonexistent/pantul-test-ddi/iOS_DDI/Restore");
        assert!(!dir.join("BuildManifest.plist").is_file());
        assert_eq!(local_ddi_build(dir), None);
    }

    #[test]
    fn the_hint_names_the_cause_and_the_fix() {
        let hint = missing_hint();
        assert!(hint.contains("developer disk image"), "{hint}");
        assert!(hint.contains("Xcode"), "must say what to install: {hint}");
    }

    #[test]
    fn searching_this_machine_finds_the_expected_shape() {
        // Not an assertion about the machine: it prints what was found so a
        // failing real-world lookup is visible instead of silent.
        match find_restore_dir() {
            Some(dir) => {
                println!("found {}", dir.display());
                println!("build {:?}", local_ddi_build(&dir));
                assert!(dir.join("BuildManifest.plist").is_file());
            }
            None => println!("no developer disk image on this machine"),
        }
    }
}
