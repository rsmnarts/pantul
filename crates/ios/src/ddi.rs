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

const CRYPTEX_PAYLOAD_KEYS: [&str; 4] = [
    "Cryptex1,GenericDmg",
    "Cryptex1,GenericTrustCache",
    "Cryptex1,CryptexInfoPlist",
    "Cryptex1,GenericVolume",
];

fn read_manifest(restore_dir: &Path) -> Option<plist::Dictionary> {
    let bytes = std::fs::read(restore_dir.join("BuildManifest.plist")).ok()?;
    plist::from_bytes(&bytes).ok()
}

fn payload_path(build_identity: &plist::Dictionary, key: &str) -> Option<PathBuf> {
    build_identity
        .get("Manifest")
        .and_then(|m| m.as_dictionary())
        .and_then(|m| m.get(key))
        .and_then(|e| e.as_dictionary())
        .and_then(|e| e.get("Info"))
        .and_then(|i| i.as_dictionary())
        .and_then(|i| i.get("Path"))
        .and_then(|p| p.as_string())
        .map(PathBuf::from)
}

fn is_installable_cryptex_identity(identity: &plist::Dictionary) -> bool {
    let has_nonce_domain = identity
        .get("Cryptex1,NonceDomain")
        .and_then(|v| v.as_unsigned_integer())
        .is_some();
    has_nonce_domain
        && CRYPTEX_PAYLOAD_KEYS
            .iter()
            .all(|key| payload_path(identity, key).is_some())
}

/// Selects the Cryptex1 DDI build identity from `BuildManifest.plist`, matching
/// by `idevice`'s variant suffix first and falling back to structural detection
/// of the four Cryptex1 DDI payloads so Xcode releases that rename `Variant`
/// still load while non-DDI manifests are skipped cleanly.
pub fn select_cryptex_identity(manifest: &plist::Dictionary) -> Option<&plist::Dictionary> {
    if let Ok(id) = idevice::tss::select_cryptex_build_identity(manifest) {
        if is_installable_cryptex_identity(id) {
            return Some(id);
        }
    }
    manifest
        .get("BuildIdentities")
        .and_then(|v| v.as_array())
        .and_then(|identities| {
            identities
                .iter()
                .filter_map(|v| v.as_dictionary())
                .find(|id| is_installable_cryptex_identity(id))
        })
}

/// True when `restore_dir` contains an installable Cryptex1 DDI build identity.
pub fn has_cryptex_identity(restore_dir: &Path) -> bool {
    read_manifest(restore_dir).is_some_and(|m| select_cryptex_identity(&m).is_some())
}

/// Loads the four Cryptex1 DDI payloads from `restore_dir`.
pub async fn load_cryptex_assets(
    restore_dir: &Path,
) -> Result<idevice::services::cryptexd::Cryptex1Assets, String> {
    let manifest_path = restore_dir.join("BuildManifest.plist");
    let bytes = tokio::fs::read(&manifest_path)
        .await
        .map_err(|e| format!("cannot read {}: {e}", manifest_path.display()))?;
    let manifest: plist::Dictionary =
        plist::from_bytes(&bytes).map_err(|e| format!("invalid BuildManifest.plist: {e}"))?;
    let build_identity = select_cryptex_identity(&manifest)
        .ok_or_else(|| legacy_pdi_hint(local_ddi_build(restore_dir).as_deref()))?
        .clone();

    let mut payloads = Vec::with_capacity(CRYPTEX_PAYLOAD_KEYS.len());
    for key in CRYPTEX_PAYLOAD_KEYS {
        let rel = payload_path(&build_identity, key)
            .ok_or_else(|| format!("build manifest has no path for {key}"))?;
        let full = restore_dir.join(rel);
        let data = tokio::fs::read(&full)
            .await
            .map_err(|e| format!("cannot read {}: {e}", full.display()))?;
        payloads.push(data);
    }
    let mut payloads = payloads.into_iter();
    Ok(idevice::services::cryptexd::Cryptex1Assets::from_parts(
        payloads.next().expect("four payloads read above"),
        payloads.next().expect("four payloads read above"),
        payloads.next().expect("four payloads read above"),
        payloads.next().expect("four payloads read above"),
        build_identity,
    ))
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
        if !has_cryptex_identity(&dir) {
            println!(
                "skipped: local developer disk image at {} (build {:?}) has no installable Cryptex1 DDI identity",
                dir.display(),
                local_ddi_build(&dir)
            );
            return;
        }
        let rt = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .expect("runtime");
        let assets = rt.block_on(load_cryptex_assets(&dir));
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
        let partial_dir = base.join("partial").join("Restore");
        let cryptex_dir = base.join("cryptex").join("Restore");
        let renamed_dir = base.join("renamed").join("Restore");
        let _ = std::fs::remove_dir_all(&base);
        for d in [&pdi_dir, &partial_dir, &cryptex_dir, &renamed_dir] {
            std::fs::create_dir_all(d).unwrap();
        }

        let make_manifest = |variant: &str, keys: &[&str], with_nonce: bool| -> Vec<u8> {
            let mut manifest_entries = plist::Dictionary::new();
            for &key in keys {
                let mut info = plist::Dictionary::new();
                info.insert("Path".into(), plist::Value::String(format!("{key}.bin")));
                let mut entry = plist::Dictionary::new();
                entry.insert("Info".into(), plist::Value::Dictionary(info));
                manifest_entries.insert(key.into(), plist::Value::Dictionary(entry));
            }
            let mut info = plist::Dictionary::new();
            info.insert("Variant".into(), plist::Value::String(variant.into()));
            let mut identity = plist::Dictionary::new();
            identity.insert("Info".into(), plist::Value::Dictionary(info));
            identity.insert(
                "Manifest".into(),
                plist::Value::Dictionary(manifest_entries),
            );
            if with_nonce {
                identity.insert(
                    "Cryptex1,NonceDomain".into(),
                    plist::Value::Integer(4u64.into()),
                );
            }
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
            make_manifest("Customer iOS Developer PDI", &["PersonalizedDMG"], false),
        )
        .unwrap();
        std::fs::write(
            partial_dir.join("BuildManifest.plist"),
            make_manifest("Customer Cryptex", &["Cryptex1,SystemOS"], false),
        )
        .unwrap();
        std::fs::write(
            cryptex_dir.join("BuildManifest.plist"),
            make_manifest(
                "iOS Customer Developer Disk Image Cryptex",
                &CRYPTEX_PAYLOAD_KEYS,
                true,
            ),
        )
        .unwrap();
        std::fs::write(
            renamed_dir.join("BuildManifest.plist"),
            make_manifest("Customer Developer Cryptex", &CRYPTEX_PAYLOAD_KEYS, true),
        )
        .unwrap();
        for key in CRYPTEX_PAYLOAD_KEYS {
            std::fs::write(renamed_dir.join(format!("{key}.bin")), b"payload").unwrap();
        }

        assert!(!has_cryptex_identity(&pdi_dir));
        assert!(!has_cryptex_identity(&partial_dir));
        assert!(has_cryptex_identity(&cryptex_dir));
        assert!(has_cryptex_identity(&renamed_dir));
        assert!(legacy_pdi_hint(Some("23G80")).contains("23G80"));

        let rt = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap();
        let loaded = rt.block_on(load_cryptex_assets(&renamed_dir)).unwrap();
        assert_eq!(loaded.nonce_domain().unwrap(), 4);
        assert_eq!(loaded.image, b"payload");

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
