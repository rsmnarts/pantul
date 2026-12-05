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
pub const SYSTEM_DDI_DIRS: [&str; 3] = [
    "/Library/Developer/DeveloperDiskImages",
    "/Applications/Xcode.app/Contents/Developer/Platforms/iPhoneOS.platform/Library/Developer/CoreDevice/DeveloperDiskImages",
    "/Applications/Xcode-beta.app/Contents/Developer/Platforms/iPhoneOS.platform/Library/Developer/CoreDevice/DeveloperDiskImages",
];

fn read_manifest(restore_dir: &Path) -> Option<plist::Dictionary> {
    let bytes = std::fs::read(restore_dir.join("BuildManifest.plist")).ok()?;
    plist::from_bytes(&bytes).ok()
}

/// True when `restore_dir`'s `BuildManifest.plist` carries any `Cryptex1,*`
/// payload entries (as opposed to an Xcode <= 26 PDI-only `PersonalizedDMG`
/// bundle).
pub fn manifest_has_cryptex_entries(restore_dir: &Path) -> bool {
    let Some(manifest) = read_manifest(restore_dir) else {
        return false;
    };
    manifest
        .get("BuildIdentities")
        .and_then(|v| v.as_array())
        .is_some_and(|identities| {
            identities.iter().any(|id| {
                id.as_dictionary()
                    .and_then(|d| d.get("Manifest"))
                    .and_then(|m| m.as_dictionary())
                    .is_some_and(|m| m.keys().any(|k| k.starts_with("Cryptex1,")))
            })
        })
}

/// True when `restore_dir` contains a Cryptex1 build identity `idevice` can
/// personalize and mount through `cryptexd`.
pub fn has_cryptex_identity(restore_dir: &Path) -> bool {
    read_manifest(restore_dir)
        .is_some_and(|m| idevice::tss::select_cryptex_build_identity(&m).is_ok())
}

/// The `Restore` directory of the iOS developer disk image, if present.
///
/// The bundle layout is `<root>/iOS_DDI/Restore` on current Xcode releases and
/// `<root>/iOS_DDI.dmg` on older ones; only the unpacked form can be
/// personalized without mounting a DMG, so only it is returned. When multiple
/// bundles exist on the machine, prefers one carrying a Cryptex1 identity.
pub fn find_restore_dir() -> Option<PathBuf> {
    let mut candidates = Vec::new();
    for base in SYSTEM_DDI_DIRS {
        let candidate = Path::new(base).join("iOS_DDI").join("Restore");
        if candidate.join("BuildManifest.plist").is_file() {
            candidates.push(candidate);
        }
    }
    // `Library/Developer` also holds a per-user copy on some installs.
    if let Some(home) = std::env::var_os("HOME") {
        let candidate =
            Path::new(&home).join("Library/Developer/DeveloperDiskImages/iOS_DDI/Restore");
        if candidate.join("BuildManifest.plist").is_file() {
            candidates.push(candidate);
        }
    }
    if let Some(cryptex) = candidates.iter().find(|dir| has_cryptex_identity(dir)) {
        return Some(cryptex.clone());
    }
    candidates.into_iter().next()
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

/// What to tell the user when the local `iOS_DDI` is a pre-Cryptex1 PDI bundle
/// (e.g. from Xcode 26 or earlier) that has no `Cryptex1,*` payloads.
pub fn legacy_pdi_hint(build: Option<&str>) -> String {
    match build {
        Some(b) => format!(
            "the local Xcode developer disk image (build {b}) uses the legacy PDI format \
             and includes no Cryptex1 payload. Install a newer Xcode (or Xcode beta) \
             matching this iPhone's iOS version."
        ),
        None => "the local Xcode developer disk image uses the legacy PDI format and \
                 includes no Cryptex1 payload. Install a newer Xcode (or Xcode beta) \
                 matching this iPhone's iOS version."
            .to_string(),
    }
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
        if !manifest_has_cryptex_entries(&dir) {
            println!(
                "skipped: local developer disk image at {} (build {:?}) is a pre-Cryptex1 PDI bundle",
                dir.display(),
                local_ddi_build(&dir)
            );
            return;
        }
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
    fn pre_cryptex_pdi_manifest_is_distinguished_from_cryptex_bundle() {
        let base = std::env::temp_dir().join(format!("pantul-ddi-test-{}", std::process::id()));
        let pdi_dir = base.join("pdi").join("Restore");
        let cryptex_dir = base.join("cryptex").join("Restore");
        let _ = std::fs::remove_dir_all(&base);
        std::fs::create_dir_all(&pdi_dir).unwrap();
        std::fs::create_dir_all(&cryptex_dir).unwrap();

        let make_manifest = |variant: &str, payload_key: &str| -> Vec<u8> {
            let mut manifest_entries = plist::Dictionary::new();
            manifest_entries.insert(
                payload_key.into(),
                plist::Value::Dictionary(plist::Dictionary::new()),
            );
            let mut info = plist::Dictionary::new();
            info.insert("Variant".into(), plist::Value::String(variant.into()));
            let mut identity = plist::Dictionary::new();
            identity.insert("Info".into(), plist::Value::Dictionary(info));
            identity.insert(
                "Manifest".into(),
                plist::Value::Dictionary(manifest_entries),
            );
            let mut root = plist::Dictionary::new();
            root.insert(
                "BuildIdentities".into(),
                plist::Value::Array(vec![plist::Value::Dictionary(identity)]),
            );
            let mut buf = Vec::new();
            plist::Value::Dictionary(root)
                .to_writer_xml(&mut buf)
                .unwrap();
            buf
        };

        std::fs::write(
            pdi_dir.join("BuildManifest.plist"),
            make_manifest("Customer iOS Developer PDI", "PersonalizedDMG"),
        )
        .unwrap();
        std::fs::write(
            cryptex_dir.join("BuildManifest.plist"),
            make_manifest(
                "iOS Customer Developer Disk Image Cryptex",
                "Cryptex1,GenericDmg",
            ),
        )
        .unwrap();

        assert!(!manifest_has_cryptex_entries(&pdi_dir));
        assert!(!has_cryptex_identity(&pdi_dir));
        assert!(manifest_has_cryptex_entries(&cryptex_dir));
        assert!(has_cryptex_identity(&cryptex_dir));
        assert!(legacy_pdi_hint(Some("23G80")).contains("23G80"));

        let _ = std::fs::remove_dir_all(&base);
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
