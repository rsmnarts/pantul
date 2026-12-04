//! User settings, stored as JSON in the per-user data dir.

use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Settings {
    pub lang: String,
    pub theme: String,
    /// Where recordings and auto-screenshots are written.
    ///
    /// `None` until the user picks one: auto-screenshots refuse to start
    /// without it, so files never land somewhere the user cannot find.
    #[serde(default)]
    pub output_dir: Option<String>,
}

impl Settings {
    /// The output folder, when the user has chosen one.
    pub fn output_path(&self) -> Option<PathBuf> {
        self.output_dir
            .as_deref()
            .filter(|p| !p.trim().is_empty())
            .map(PathBuf::from)
    }

    /// True when auto-screenshots and recording have somewhere to write.
    pub fn has_output_dir(&self) -> bool {
        self.output_path().is_some()
    }
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            lang: "en".into(),
            theme: "dark".into(),
            output_dir: None,
        }
    }
}

/// The app's own data dir (settings, logs, downloaded platform tools).
pub fn data_dir() -> Option<PathBuf> {
    dirs::data_local_dir().map(|d| d.join("pantul"))
}

pub fn settings_path_in(base: &Path) -> PathBuf {
    base.join("settings.json")
}

/// Loads settings, falling back to defaults when absent or unreadable.
pub fn load() -> Settings {
    let Some(p) = data_dir().map(|d| settings_path_in(&d)) else {
        return Settings::default();
    };
    std::fs::read(&p)
        .ok()
        .and_then(|b| serde_json::from_slice(&b).ok())
        .unwrap_or_default()
}

/// Saves settings; false when the data dir cannot be created or written.
pub fn save(s: &Settings) -> bool {
    let Some(dir) = data_dir() else {
        return false;
    };
    let p = settings_path_in(&dir);
    if std::fs::create_dir_all(&dir).is_err() {
        return false;
    }
    let body = serde_json::to_vec_pretty(s).unwrap_or_default();
    std::fs::write(&p, body).is_ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn path_is_settings_json() {
        let base = Path::new("/tmp/base");
        assert_eq!(
            settings_path_in(base),
            PathBuf::from("/tmp/base/settings.json")
        );
    }

    #[test]
    fn settings_saved_before_the_folder_existed_still_load() {
        // An older settings.json has no output_dir; it must not fail to parse
        // and lose the user's language choice.
        let old = r#"{"lang":"id","theme":"dark"}"#;
        let s: Settings = serde_json::from_str(old).unwrap();
        assert_eq!(s.lang, "id");
        assert!(!s.has_output_dir());
    }

    #[test]
    fn an_empty_output_dir_counts_as_unset() {
        // A dialog that returns "" must not look like a chosen folder.
        let s = Settings {
            output_dir: Some("   ".into()),
            ..Settings::default()
        };
        assert!(s.output_path().is_none());
        assert!(!s.has_output_dir());
    }

    #[test]
    fn a_chosen_folder_round_trips() {
        let s = Settings {
            output_dir: Some("/Users/me/Pictures/Pantul".into()),
            ..Settings::default()
        };
        let back: Settings = serde_json::from_slice(&serde_json::to_vec(&s).unwrap()).unwrap();
        assert_eq!(s, back);
        assert_eq!(
            back.output_path().unwrap(),
            PathBuf::from("/Users/me/Pictures/Pantul")
        );
    }

    #[test]
    fn defaults_roundtrip() {
        let s = Settings::default();
        let bytes = serde_json::to_vec(&s).unwrap();
        let back: Settings = serde_json::from_slice(&bytes).unwrap();
        assert_eq!(s, back);
    }
}
