//! User settings, stored as JSON in the per-user data dir.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

fn default_lang() -> String {
    "en".into()
}

fn default_theme() -> String {
    "dark".into()
}

fn default_window_max_dim() -> u32 {
    720
}

fn default_true() -> bool {
    true
}

fn default_video_max_size() -> u32 {
    1920
}

fn default_video_bit_rate() -> u32 {
    8_000_000
}

fn default_video_max_fps() -> u32 {
    60
}

fn default_video_codec() -> String {
    "h264".into()
}

fn default_airplay_name() -> String {
    "Pantul".into()
}

fn default_autoshot_sensitivity() -> String {
    "balanced".into()
}

fn default_autoshot_cooldown_ms() -> u64 {
    1200
}

fn default_autoshot_settle_ms() -> u64 {
    450
}

fn default_platform_mode() -> String {
    "last".into()
}

fn default_launcher_mode() -> String {
    "simple".into()
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Settings {
    #[serde(default = "default_lang")]
    pub lang: String,
    #[serde(default = "default_theme")]
    pub theme: String,
    /// Where recordings and auto-screenshots are written.
    ///
    /// `None` until the user picks one: auto-screenshots refuse to start
    /// without it, so files never land somewhere the user cannot find.
    #[serde(default)]
    pub output_dir: Option<String>,

    // --- Window, Launcher & Startup ---
    /// Hide the launcher window automatically when a mirror session starts.
    #[serde(default)]
    pub hide_launcher_on_connect: bool,
    /// Keep mirror windows floating above ordinary desktop windows.
    #[serde(default)]
    pub mirror_always_on_top: bool,
    /// Target longest side in logical pixels when sizing a mirror window
    /// (`560` compact, `720` balanced, `900` large, `0` fit monitor).
    #[serde(default = "default_window_max_dim")]
    pub window_max_dim: u32,
    /// Show live resolution, codec, and mode badges at the top of the rail.
    #[serde(default = "default_true")]
    pub show_rail_info: bool,
    /// Render the control rail as compact icon-only buttons.
    #[serde(default)]
    pub compact_rail: bool,
    /// Launcher UI complexity mode: `"simple"` (clean, jargon-free) or `"advanced"` (full telemetry & controls).
    #[serde(default = "default_launcher_mode")]
    pub launcher_mode: String,
    /// Which tab the launcher opens on startup: `"last"`, `"android"`, or `"ios"`.
    #[serde(default = "default_platform_mode")]
    pub default_platform: String,
    /// Last active launcher tab (`0` = Android, `1` = iOS).
    #[serde(default)]
    pub last_platform: i32,
    /// Opt-in automatic update check on startup.
    #[serde(default)]
    pub check_updates_on_startup: bool,
    /// User-defined nicknames keyed by device serial or iOS UDID.
    #[serde(default)]
    pub device_nicknames: BTreeMap<String, String>,

    // --- Stream (Video, Audio & AirPlay) ---
    /// Longest video dimension requested from scrcpy (`0` = native).
    #[serde(default = "default_video_max_size")]
    pub video_max_size: u32,
    /// Target video bitrate in bits per second (`8_000_000` = 8 Mbps).
    #[serde(default = "default_video_bit_rate")]
    pub video_bit_rate: u32,
    /// Frame rate cap (`0` = uncapped).
    #[serde(default = "default_video_max_fps")]
    pub video_max_fps: u32,
    /// Preferred Android video codec: `"h264"` or `"h265"`.
    #[serde(default = "default_video_codec")]
    pub video_codec: String,
    /// Stream device audio when supported (Android 11+).
    #[serde(default = "default_true")]
    pub audio_enabled: bool,
    /// Start sessions with audio muted (can be unmuted from the rail).
    #[serde(default)]
    pub start_muted: bool,
    /// Name advertised on the local network for the AirPlay receiver.
    #[serde(default = "default_airplay_name")]
    pub airplay_name: String,

    // --- Android Device Behavior (scrcpy) ---
    /// Keep Android device awake while plugged in and mirroring.
    #[serde(default = "default_true")]
    pub stay_awake: bool,
    /// Turn off physical phone display while mirroring on desktop.
    #[serde(default)]
    pub turn_screen_off: bool,
    /// Show visual touch indicators on the Android screen while mirroring.
    #[serde(default)]
    pub show_touches: bool,
    /// View-only mirroring: disable touch/keyboard/button injection.
    #[serde(default)]
    pub read_only: bool,
    /// Lock/turn off the Android device screen when the mirror window closes.
    #[serde(default)]
    pub power_off_on_close: bool,

    // --- Capture & Auto-Screenshot ---
    /// Screen-change sensitivity preset: `"high"`, `"balanced"`, or `"low"`.
    #[serde(default = "default_autoshot_sensitivity")]
    pub autoshot_sensitivity: String,
    /// Minimum milliseconds between consecutive auto-screenshots.
    #[serde(default = "default_autoshot_cooldown_ms")]
    pub autoshot_cooldown_ms: u64,
    /// Milliseconds a changed screen must stay still before saving.
    #[serde(default = "default_autoshot_settle_ms")]
    pub autoshot_settle_ms: u64,
    /// Automatically arm auto-screenshots when a mirror starts (if folder set).
    #[serde(default)]
    pub auto_shot_on_connect: bool,

    // --- Connection & Clipboard ---
    /// Automatically reconnect remembered Wi-Fi endpoints and arm USB → TCP/IP.
    #[serde(default = "default_true")]
    pub auto_reconnect_wifi: bool,
    /// Automatically copy device clipboard updates to the desktop clipboard.
    #[serde(default = "default_true")]
    pub clipboard_autosync: bool,
    /// Also inject a paste keystroke when pushing desktop clipboard to Android.
    #[serde(default)]
    pub paste_on_push: bool,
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

    /// Theme index for the UI (`0` = Dark Obsidian, `1` = Midnight, `2` = Light).
    pub fn theme_index(&self) -> i32 {
        match self.theme.as_str() {
            "midnight" => 1,
            "light" => 2,
            _ => 0,
        }
    }

    pub fn set_theme_index(&mut self, index: i32) {
        self.theme = match index {
            1 => "midnight".into(),
            2 => "light".into(),
            _ => "dark".into(),
        };
    }

    /// Normalized AirPlay receiver name (never blank).
    pub fn effective_airplay_name(&self) -> String {
        let trimmed = self.airplay_name.trim();
        if trimmed.is_empty() {
            "Pantul".into()
        } else {
            trimmed.chars().take(32).collect()
        }
    }

    /// Luminance threshold (0..=255) for frame-based auto-screenshots.
    pub fn autoshot_luma_threshold(&self) -> u16 {
        match self.autoshot_sensitivity.as_str() {
            "high" => 2,
            "low" => 8,
            _ => 3,
        }
    }

    /// Byte-difference ratio for iOS thumbnail-based auto-screenshots.
    pub fn autoshot_ios_ratio(&self) -> f32 {
        match self.autoshot_sensitivity.as_str() {
            "high" => 0.01,
            "low" => 0.05,
            _ => 0.02,
        }
    }

    /// Short human-readable summary of the active stream preset for the launcher.
    pub fn stream_summary(&self) -> String {
        let res = match self.video_max_size {
            0 => "Native".to_string(),
            1280 => "720p".to_string(),
            1920 => "1080p".to_string(),
            2560 => "1440p".to_string(),
            other => format!("{other}px"),
        };
        let mbps = (self.video_bit_rate / 1_000_000).max(1);
        let fps = if self.video_max_fps == 0 {
            "Max fps".to_string()
        } else {
            format!("{}fps", self.video_max_fps)
        };
        let codec = if self.video_codec == "h265" {
            "H.265"
        } else {
            "H.264"
        };
        format!("{res} · {mbps}M · {fps} · {codec}")
    }

    /// Applies one of the 1-click Launcher stream presets (`"eco"`,
    /// `"balanced"`, `"sharp"`, `"native"`).
    pub fn apply_stream_preset(&mut self, preset: &str) {
        match preset {
            "eco" => {
                self.video_max_size = 1280;
                self.video_bit_rate = 4_000_000;
                self.video_max_fps = 30;
                self.video_codec = "h264".into();
            }
            "balanced" => {
                self.video_max_size = 1920;
                self.video_bit_rate = 8_000_000;
                self.video_max_fps = 60;
                self.video_codec = "h264".into();
            }
            "sharp" => {
                self.video_max_size = 2560;
                self.video_bit_rate = 16_000_000;
                self.video_max_fps = 60;
                self.video_codec = "h264".into();
            }
            "native" => {
                self.video_max_size = 0;
                self.video_bit_rate = 24_000_000;
                self.video_max_fps = 120;
                self.video_codec = "h265".into();
            }
            _ => {}
        }
    }

    /// Identifies which named preset matches the current stream fields, or
    /// `"custom"` when individual sliders/choices diverge.
    pub fn active_stream_preset(&self) -> &'static str {
        match (
            self.video_max_size,
            self.video_bit_rate,
            self.video_max_fps,
            self.video_codec.as_str(),
        ) {
            (1280, 4_000_000, 30, "h264") => "eco",
            (1920, 8_000_000, 60, "h264") => "balanced",
            (2560, 16_000_000, 60, "h264") => "sharp",
            (0, 24_000_000, 120, "h265") => "native",
            _ => "custom",
        }
    }

    /// True when the launcher is in `"advanced"` (Pro) mode rather than `"simple"`.
    pub fn is_advanced_mode(&self) -> bool {
        self.launcher_mode.eq_ignore_ascii_case("advanced")
    }

    /// Sets the launcher mode to `"advanced"` or `"simple"`.
    pub fn set_launcher_mode(&mut self, mode: &str) {
        self.launcher_mode = if mode.eq_ignore_ascii_case("advanced") {
            "advanced".into()
        } else {
            "simple".into()
        };
    }

    /// Which platform tab (`0` = Android, `1` = iOS) should be selected when
    /// the launcher starts.
    pub fn startup_platform(&self) -> i32 {
        match self.default_platform.as_str() {
            "android" => 0,
            "ios" => 1,
            _ => self.last_platform.clamp(0, 1),
        }
    }

    /// Custom nickname assigned to a device serial / UDID, if any.
    pub fn nickname_for(&self, id: &str) -> Option<&str> {
        let key = id.trim();
        if key.is_empty() {
            return None;
        }
        self.device_nicknames
            .get(key)
            .map(String::as_str)
            .filter(|v| !v.trim().is_empty())
    }

    /// Sets or clears a custom nickname for `id` (trimmed, max 32 chars).
    pub fn set_nickname(&mut self, id: &str, alias: &str) {
        let key = id.trim();
        if key.is_empty() {
            return;
        }
        let cleaned: String = alias.trim().chars().take(32).collect();
        if cleaned.is_empty() {
            self.device_nicknames.remove(key);
        } else {
            self.device_nicknames.insert(key.to_string(), cleaned);
        }
    }

    /// Resets customizable preferences to defaults while keeping `output_dir`
    /// and `device_nicknames` so user data is not lost.
    pub fn reset_preserving_folder(&mut self) {
        let folder = self.output_dir.clone();
        let nicknames = self.device_nicknames.clone();
        *self = Self {
            output_dir: folder,
            device_nicknames: nicknames,
            ..Self::default()
        };
    }
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            lang: default_lang(),
            theme: default_theme(),
            output_dir: None,
            hide_launcher_on_connect: false,
            mirror_always_on_top: false,
            window_max_dim: default_window_max_dim(),
            show_rail_info: true,
            compact_rail: false,
            launcher_mode: default_launcher_mode(),
            default_platform: default_platform_mode(),
            last_platform: 0,
            check_updates_on_startup: false,
            device_nicknames: BTreeMap::new(),
            video_max_size: default_video_max_size(),
            video_bit_rate: default_video_bit_rate(),
            video_max_fps: default_video_max_fps(),
            video_codec: default_video_codec(),
            audio_enabled: true,
            start_muted: false,
            airplay_name: default_airplay_name(),
            stay_awake: true,
            turn_screen_off: false,
            show_touches: false,
            read_only: false,
            power_off_on_close: false,
            autoshot_sensitivity: default_autoshot_sensitivity(),
            autoshot_cooldown_ms: default_autoshot_cooldown_ms(),
            autoshot_settle_ms: default_autoshot_settle_ms(),
            auto_shot_on_connect: false,
            auto_reconnect_wifi: true,
            clipboard_autosync: true,
            paste_on_push: false,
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
        // An older settings.json has only lang + theme; all newer fields must
        // populate cleanly from their serde defaults.
        let old = r#"{"lang":"id","theme":"dark"}"#;
        let s: Settings = serde_json::from_str(old).unwrap();
        assert_eq!(s.lang, "id");
        assert!(!s.has_output_dir());
        assert_eq!(s.video_max_size, 1920);
        assert_eq!(s.video_bit_rate, 8_000_000);
        assert_eq!(s.video_max_fps, 60);
        assert_eq!(s.video_codec, "h264");
        assert!(s.audio_enabled);
        assert!(s.auto_reconnect_wifi);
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

    #[test]
    fn stream_summary_and_reset_behave_predictably() {
        let mut s = Settings {
            output_dir: Some("/tmp/shots".into()),
            video_max_size: 2560,
            video_bit_rate: 16_000_000,
            video_max_fps: 120,
            video_codec: "h265".into(),
            airplay_name: "   ".into(),
            ..Settings::default()
        };
        assert_eq!(s.stream_summary(), "1440p · 16M · 120fps · H.265");
        assert_eq!(s.effective_airplay_name(), "Pantul");

        s.reset_preserving_folder();
        assert_eq!(s.output_dir.as_deref(), Some("/tmp/shots"));
        assert_eq!(s.stream_summary(), "1080p · 8M · 60fps · H.264");
    }

    #[test]
    fn stream_presets_and_nicknames_round_trip() {
        let mut s = Settings::default();
        assert_eq!(s.active_stream_preset(), "balanced");

        for preset in ["eco", "sharp", "native", "balanced"] {
            s.apply_stream_preset(preset);
            assert_eq!(s.active_stream_preset(), preset);
        }
        s.video_bit_rate = 12_000_000;
        assert_eq!(s.active_stream_preset(), "custom");

        s.set_nickname("R5CX1234", "  QA Pixel 9  ");
        assert_eq!(s.nickname_for("R5CX1234"), Some("QA Pixel 9"));
        s.reset_preserving_folder();
        assert_eq!(s.nickname_for("R5CX1234"), Some("QA Pixel 9"));
        s.set_nickname("R5CX1234", "   ");
        assert_eq!(s.nickname_for("R5CX1234"), None);
    }

    #[test]
    fn startup_platform_respects_preference() {
        let mut s = Settings {
            last_platform: 1,
            default_platform: "last".into(),
            ..Settings::default()
        };
        assert_eq!(s.startup_platform(), 1);
        s.default_platform = "android".into();
        assert_eq!(s.startup_platform(), 0);
        s.default_platform = "ios".into();
        assert_eq!(s.startup_platform(), 1);
    }

    #[test]
    fn launcher_mode_defaults_to_simple_and_normalizes() {
        let mut s = Settings::default();
        assert_eq!(s.launcher_mode, "simple");
        assert!(!s.is_advanced_mode());

        s.set_launcher_mode("ADVANCED");
        assert_eq!(s.launcher_mode, "advanced");
        assert!(s.is_advanced_mode());

        s.set_launcher_mode("anything-else");
        assert_eq!(s.launcher_mode, "simple");
        assert!(!s.is_advanced_mode());
    }
}
