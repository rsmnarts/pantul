//! The Preferences window: 4-tab customization suite for language, theme,
//! window geometry, stream quality, capture/auto-shot tuning, and connection.

use std::path::{Path, PathBuf};

use slint::ComponentHandle;

use crate::{AppWindow, PreferencesWindow, Theme};
use pantul_core::i18n::{t, Key, Lang};
use pantul_core::settings::Settings;

/// The live Preferences window (one instance, reused so reopening is instant).
static PREFERENCES: std::sync::Mutex<Option<slint::Weak<PreferencesWindow>>> =
    std::sync::Mutex::new(None);

/// The folder as the user chose it, or `None` when it is not usable.
///
/// A folder that cannot be created or written is not a valid choice, and
/// saying so here is what stops auto-screenshots from silently failing later.
pub fn validate(dir: &str) -> Result<PathBuf, String> {
    let trimmed = dir.trim();
    if trimmed.is_empty() {
        return Err("Choose a folder first.".into());
    }
    let path = PathBuf::from(trimmed);
    if !path.is_absolute() {
        return Err("The folder must be a full path.".into());
    }
    if let Err(e) = std::fs::create_dir_all(&path) {
        return Err(format!("Cannot create that folder: {e}"));
    }
    // Writing a probe file is the only honest test: permissions can deny a
    // directory that exists perfectly well.
    let probe = path.join(".pantul-write-test");
    if let Err(e) = std::fs::write(&probe, b"ok") {
        return Err(format!("Cannot write to that folder: {e}"));
    }
    let _ = std::fs::remove_file(&probe);
    Ok(path)
}

/// Opens the folder in the platform's file manager.
pub fn open_folder(path: &Path) -> Result<(), String> {
    #[cfg(target_os = "macos")]
    let mut cmd = std::process::Command::new("open");
    #[cfg(target_os = "windows")]
    let mut cmd = std::process::Command::new("explorer");
    #[cfg(target_os = "linux")]
    let mut cmd = std::process::Command::new("xdg-open");
    cmd.arg(path)
        .spawn()
        .map(|_| ())
        .map_err(|e| format!("Cannot open the folder: {e}"))
}

/// Shows the Preferences window on the last active tab.
pub fn show(launcher: &AppWindow) {
    show_inner(launcher, None);
}

/// Shows the Preferences window switched directly to `tab` (`0..=3`).
pub fn show_tab(launcher: &AppWindow, tab: i32) {
    show_inner(launcher, Some(tab.clamp(0, 3)));
}

/// Refreshes the Preferences window if it is currently instantiated (e.g. after
/// toggling a Quick Option or Stream Preset directly from the Launcher).
pub fn refresh_if_open(settings: &Settings) {
    if let Ok(guard) = PREFERENCES.lock() {
        if let Some(window) = guard.as_ref().and_then(|w| w.upgrade()) {
            refresh_with(&window, settings, None);
        }
    }
}

fn show_inner(launcher: &AppWindow, tab: Option<i32>) {
    let mut guard = PREFERENCES.lock().unwrap();
    let existing = guard.as_ref().and_then(|w| w.upgrade());
    let window = match existing {
        Some(w) => w,
        None => {
            let Ok(w) = PreferencesWindow::new() else {
                log::warn!("preferences: could not create the window");
                return;
            };
            wire(&w, launcher);
            *guard = Some(w.as_weak());
            w
        }
    };
    if let Some(tab) = tab {
        window.set_active_tab(tab);
    }
    let settings = pantul_core::settings::load();
    refresh_with(&window, &settings, None);
    window.show().ok();
}

/// Fills all labels, values, and theme tokens of the Preferences window.
fn refresh_with(window: &PreferencesWindow, settings: &Settings, custom_status: Option<String>) {
    let lang = Lang::from_tag(&settings.lang);
    let tr = |k: Key| slint::SharedString::from(t(lang, k));

    window.global::<Theme>().set_mode(settings.theme_index());

    // Header & tabs
    window.set_label_title(tr(Key::Preferences));
    window.set_label_tab_general(tr(Key::PrefTabGeneral));
    window.set_label_tab_stream(tr(Key::PrefTabStream));
    window.set_label_tab_capture(tr(Key::PrefTabCapture));
    window.set_label_tab_connection(tr(Key::PrefTabConnection));
    window.set_label_reset(tr(Key::PrefResetDefaults));
    window.set_label_close(tr(Key::PrefDone));

    // Tab 0: General & Appearance
    window.set_label_launcher_mode(tr(Key::PrefLauncherMode));
    window.set_label_launcher_mode_hint(tr(Key::PrefLauncherModeHint));
    window.set_label_mode_simple_desc(tr(Key::PrefModeSimpleDesc));
    window.set_label_mode_advanced_desc(tr(Key::PrefModeAdvancedDesc));
    window.set_current_launcher_mode(
        if settings.is_advanced_mode() {
            "advanced"
        } else {
            "simple"
        }
        .into(),
    );

    window.set_label_lang(tr(Key::PrefLanguage));
    window.set_label_lang_hint(tr(Key::PrefLanguageHint));
    window.set_current_lang(match lang {
        Lang::En => 0,
        Lang::Id => 1,
    });

    window.set_label_theme(tr(Key::PrefTheme));
    window.set_label_theme_dark(tr(Key::PrefThemeDark));
    window.set_label_theme_midnight(tr(Key::PrefThemeMidnight));
    window.set_label_theme_light(tr(Key::PrefThemeLight));
    window.set_current_theme(settings.theme_index());

    window.set_label_window_scale(tr(Key::PrefWindowScale));
    window.set_label_scale_compact(tr(Key::PrefScaleCompact));
    window.set_label_scale_balanced(tr(Key::PrefScaleBalanced));
    window.set_label_scale_large(tr(Key::PrefScaleLarge));
    window.set_label_scale_native(tr(Key::PrefScaleNative));
    window.set_current_window_scale(settings.window_max_dim as i32);

    window.set_label_always_on_top(tr(Key::PrefMirrorAlwaysOnTop));
    window.set_label_always_on_top_hint(tr(Key::PrefMirrorAlwaysOnTopHint));
    window.set_mirror_always_on_top(settings.mirror_always_on_top);

    window.set_label_hide_launcher(tr(Key::PrefHideLauncher));
    window.set_label_hide_launcher_hint(tr(Key::PrefHideLauncherHint));
    window.set_hide_launcher_on_connect(settings.hide_launcher_on_connect);

    window.set_label_show_rail_info(tr(Key::PrefShowRailInfo));
    window.set_label_show_rail_info_hint(tr(Key::PrefShowRailInfoHint));
    window.set_show_rail_info(settings.show_rail_info);

    window.set_label_compact_rail(tr(Key::PrefCompactRail));
    window.set_label_compact_rail_hint(tr(Key::PrefCompactRailHint));
    window.set_compact_rail(settings.compact_rail);

    window.set_label_startup_tab(tr(Key::PrefStartupTab));
    window.set_label_startup_last(tr(Key::PrefStartupLast));
    window.set_label_startup_android(tr(Key::Android));
    window.set_label_startup_ios(tr(Key::Ios));
    window.set_current_startup_tab(settings.default_platform.clone().into());

    window.set_label_check_updates_startup(tr(Key::PrefCheckUpdatesStartup));
    window.set_label_check_updates_startup_hint(tr(Key::PrefCheckUpdatesStartupHint));
    window.set_check_updates_on_startup(settings.check_updates_on_startup);

    // Tab 1: Stream
    window.set_label_resolution(tr(Key::PrefResolution));
    window.set_label_resolution_hint(tr(Key::PrefResolutionHint));
    window.set_video_max_size(settings.video_max_size as i32);

    window.set_label_bitrate(tr(Key::PrefBitrate));
    window.set_label_bitrate_hint(tr(Key::PrefBitrateHint));
    window.set_video_bitrate_mbps((settings.video_bit_rate / 1_000_000).max(1) as i32);

    window.set_label_max_fps(tr(Key::PrefMaxFps));
    window.set_video_max_fps(settings.video_max_fps as i32);

    window.set_label_codec(tr(Key::PrefCodec));
    window.set_label_codec_hint(tr(Key::PrefCodecHint));
    window.set_video_codec_index(if settings.video_codec == "h265" { 1 } else { 0 });

    window.set_label_audio_enabled(tr(Key::PrefAudioEnabled));
    window.set_label_audio_enabled_hint(tr(Key::PrefAudioEnabledHint));
    window.set_audio_enabled(settings.audio_enabled);

    window.set_label_start_muted(tr(Key::PrefStartMuted));
    window.set_label_start_muted_hint(tr(Key::PrefStartMutedHint));
    window.set_start_muted(settings.start_muted);

    window.set_label_airplay_name(tr(Key::PrefAirplayName));
    window.set_label_airplay_name_hint(tr(Key::PrefAirplayNameHint));
    window.set_label_apply(tr(Key::PrefApply));
    window.set_airplay_name(settings.effective_airplay_name().into());

    window.set_label_stay_awake(tr(Key::PrefStayAwake));
    window.set_label_stay_awake_hint(tr(Key::PrefStayAwakeHint));
    window.set_stay_awake(settings.stay_awake);

    window.set_label_turn_screen_off(tr(Key::PrefTurnScreenOff));
    window.set_label_turn_screen_off_hint(tr(Key::PrefTurnScreenOffHint));
    window.set_turn_screen_off(settings.turn_screen_off);

    window.set_label_show_touches(tr(Key::PrefShowTouches));
    window.set_label_show_touches_hint(tr(Key::PrefShowTouchesHint));
    window.set_show_touches(settings.show_touches);

    window.set_label_read_only(tr(Key::PrefReadOnly));
    window.set_label_read_only_hint(tr(Key::PrefReadOnlyHint));
    window.set_read_only(settings.read_only);

    window.set_label_power_off_close(tr(Key::PrefPowerOffClose));
    window.set_label_power_off_close_hint(tr(Key::PrefPowerOffCloseHint));
    window.set_power_off_on_close(settings.power_off_on_close);

    // Tab 2: Capture & Auto-Shot
    window.set_label_output(tr(Key::PrefOutputFolder));
    window.set_label_output_hint(tr(Key::PrefOutputFolderHint));
    window.set_label_choose(tr(Key::PrefChooseFolder));
    window.set_label_open_folder(tr(Key::OpenFolder));
    match settings.output_dir.clone() {
        Some(dir) if settings.has_output_dir() => {
            window.set_output_dir(dir.into());
            window.set_output_dir_set(true);
        }
        _ => {
            window.set_output_dir("".into());
            window.set_output_dir_set(false);
        }
    }

    window.set_label_sensitivity(tr(Key::PrefSensitivity));
    window.set_label_sensitivity_hint(tr(Key::PrefSensitivityHint));
    window.set_label_sens_high(tr(Key::PrefSensHigh));
    window.set_label_sens_balanced(tr(Key::PrefSensBalanced));
    window.set_label_sens_low(tr(Key::PrefSensLow));
    window.set_autoshot_sensitivity_index(match settings.autoshot_sensitivity.as_str() {
        "high" => 0,
        "low" => 2,
        _ => 1,
    });

    window.set_label_cooldown(tr(Key::PrefCooldown));
    window.set_label_cooldown_hint(tr(Key::PrefCooldownHint));
    window.set_autoshot_cooldown_ms(settings.autoshot_cooldown_ms as i32);

    window.set_label_settle(tr(Key::PrefSettle));
    window.set_label_settle_hint(tr(Key::PrefSettleHint));
    window.set_label_settle_fast(tr(Key::PrefSettleFast));
    window.set_label_settle_normal(tr(Key::PrefSettleNormal));
    window.set_label_settle_patient(tr(Key::PrefSettlePatient));
    window.set_autoshot_settle_ms(settings.autoshot_settle_ms as i32);

    window.set_label_autoshot_connect(tr(Key::PrefAutoShotOnConnect));
    window.set_label_autoshot_connect_hint(tr(Key::PrefAutoShotOnConnectHint));
    window.set_auto_shot_on_connect(settings.auto_shot_on_connect);

    // Tab 3: Connection & Data
    window.set_label_auto_reconnect(tr(Key::PrefAutoReconnectWifi));
    window.set_label_auto_reconnect_hint(tr(Key::PrefAutoReconnectWifiHint));
    window.set_auto_reconnect_wifi(settings.auto_reconnect_wifi);

    window.set_label_clip_autosync(tr(Key::PrefClipboardAutosync));
    window.set_label_clip_autosync_hint(tr(Key::PrefClipboardAutosyncHint));
    window.set_clipboard_autosync(settings.clipboard_autosync);

    window.set_label_paste_push(tr(Key::PrefPasteOnPush));
    window.set_label_paste_push_hint(tr(Key::PrefPasteOnPushHint));
    window.set_paste_on_push(settings.paste_on_push);

    window.set_label_remembered(tr(Key::PrefRememberedDevices));
    window.set_label_clear_remembered(tr(Key::PrefClearRemembered));
    if let Some(dir) = pantul_core::settings::data_dir() {
        let rem = pantul_android::remember::load(&dir);
        if rem.is_empty() {
            window.set_remembered_summary(tr(Key::PrefRememberedEmpty));
            window.set_has_remembered_wifi(false);
        } else {
            let list: Vec<String> = rem
                .endpoints
                .iter()
                .map(|e| match &e.label {
                    Some(lbl) => format!("{} ({lbl})", e.address()),
                    None => e.address(),
                })
                .collect();
            window.set_remembered_summary(list.join("  ·  ").into());
            window.set_has_remembered_wifi(true);
        }
        window.set_data_dir_path(dir.display().to_string().into());
    } else {
        window.set_remembered_summary(tr(Key::PrefRememberedEmpty));
        window.set_has_remembered_wifi(false);
        window.set_data_dir_path("—".into());
    }
    window.set_label_data_folder(tr(Key::PrefDataFolder));
    window.set_label_open_data(tr(Key::PrefOpenDataFolder));

    if let Some(msg) = custom_status {
        window.set_status_text(msg.into());
    } else if !settings.has_output_dir() {
        window.set_status_text(tr(Key::StatusNeedOutputDir));
    } else {
        window.set_status_text("".into());
    }
}

/// Mutates settings, saves to disk, and pushes live updates to Preferences,
/// Launcher, Menu Bar, and any open Mirror/ControlPanel windows.
fn update_and_apply(
    win_weak: &slint::Weak<PreferencesWindow>,
    launcher_weak: &slint::Weak<AppWindow>,
    mutate: impl FnOnce(&mut Settings),
    status_override: Option<Key>,
) {
    let mut settings = pantul_core::settings::load();
    mutate(&mut settings);
    let saved_ok = pantul_core::settings::save(&settings);
    let lang = Lang::from_tag(&settings.lang);
    let msg = if !saved_ok {
        Some("Could not save settings.json.".to_string())
    } else {
        Some(t(lang, status_override.unwrap_or(Key::PrefSaved)).to_string())
    };
    if let Some(w) = win_weak.upgrade() {
        refresh_with(&w, &settings, msg);
    }
    if let Some(l) = launcher_weak.upgrade() {
        crate::android::apply_live_settings(&l, &settings);
    }
}

/// Connects every control in the Preferences window to its live handler.
fn wire(window: &PreferencesWindow, launcher: &AppWindow) {
    let weak = window.as_weak();
    let launcher_weak = launcher.as_weak();

    window.on_launcher_mode_selected({
        let (weak, lw) = (weak.clone(), launcher_weak.clone());
        move |mode| {
            let m = mode.to_string();
            update_and_apply(&weak, &lw, move |s| s.set_launcher_mode(&m), None);
        }
    });

    window.on_lang_selected({
        let (weak, lw) = (weak.clone(), launcher_weak.clone());
        move |idx| {
            update_and_apply(
                &weak,
                &lw,
                |s| s.lang = if idx == 1 { "id".into() } else { "en".into() },
                None,
            );
        }
    });

    window.on_theme_selected({
        let (weak, lw) = (weak.clone(), launcher_weak.clone());
        move |idx| {
            update_and_apply(&weak, &lw, |s| s.set_theme_index(idx), None);
        }
    });

    window.on_window_scale_selected({
        let (weak, lw) = (weak.clone(), launcher_weak.clone());
        move |px| {
            update_and_apply(&weak, &lw, |s| s.window_max_dim = px.max(0) as u32, None);
        }
    });

    window.on_startup_tab_selected({
        let (weak, lw) = (weak.clone(), launcher_weak.clone());
        move |mode| {
            let mode = match mode.as_str() {
                "android" => "android",
                "ios" => "ios",
                _ => "last",
            };
            update_and_apply(
                &weak,
                &lw,
                move |s| s.default_platform = mode.to_string(),
                None,
            );
        }
    });

    window.on_toggle_changed({
        let (weak, lw) = (weak.clone(), launcher_weak.clone());
        move |key, val| {
            let key = key.to_string();
            update_and_apply(
                &weak,
                &lw,
                move |s| match key.as_str() {
                    "mirror-always-on-top" => s.mirror_always_on_top = val,
                    "hide-launcher-on-connect" => s.hide_launcher_on_connect = val,
                    "show-rail-info" => s.show_rail_info = val,
                    "compact-rail" => s.compact_rail = val,
                    "check-updates-on-startup" => s.check_updates_on_startup = val,
                    "audio-enabled" => s.audio_enabled = val,
                    "start-muted" => s.start_muted = val,
                    "stay-awake" => s.stay_awake = val,
                    "turn-screen-off" => s.turn_screen_off = val,
                    "show-touches" => s.show_touches = val,
                    "read-only" => s.read_only = val,
                    "power-off-on-close" => s.power_off_on_close = val,
                    "auto-shot-on-connect" => s.auto_shot_on_connect = val,
                    "auto-reconnect-wifi" => s.auto_reconnect_wifi = val,
                    "clipboard-autosync" => s.clipboard_autosync = val,
                    "paste-on-push" => s.paste_on_push = val,
                    _ => {}
                },
                None,
            );
        }
    });

    window.on_resolution_selected({
        let (weak, lw) = (weak.clone(), launcher_weak.clone());
        move |px| {
            update_and_apply(&weak, &lw, |s| s.video_max_size = px.max(0) as u32, None);
        }
    });

    window.on_bitrate_selected({
        let (weak, lw) = (weak.clone(), launcher_weak.clone());
        move |mbps| {
            let bps = (mbps.clamp(1, 100) as u32) * 1_000_000;
            update_and_apply(&weak, &lw, |s| s.video_bit_rate = bps, None);
        }
    });

    window.on_max_fps_selected({
        let (weak, lw) = (weak.clone(), launcher_weak.clone());
        move |fps| {
            update_and_apply(&weak, &lw, |s| s.video_max_fps = fps.max(0) as u32, None);
        }
    });

    window.on_codec_selected({
        let (weak, lw) = (weak.clone(), launcher_weak.clone());
        move |idx| {
            update_and_apply(
                &weak,
                &lw,
                |s| {
                    s.video_codec = if idx == 1 {
                        "h265".into()
                    } else {
                        "h264".into()
                    }
                },
                None,
            );
        }
    });

    window.on_airplay_name_saved({
        let (weak, lw) = (weak.clone(), launcher_weak.clone());
        move |name| {
            let name = name.trim().to_string();
            update_and_apply(
                &weak,
                &lw,
                |s| {
                    s.airplay_name = if name.is_empty() {
                        "Pantul".into()
                    } else {
                        name.chars().take(32).collect()
                    };
                },
                None,
            );
        }
    });

    window.on_choose_folder_requested({
        let (weak, lw) = (weak.clone(), launcher_weak.clone());
        move || {
            let Some(w) = weak.upgrade() else { return };
            w.set_status_text("Waiting for the folder…".into());
            let picked = rfd::FileDialog::new()
                .set_title("Choose a capture folder")
                .pick_folder();
            let Some(dir) = picked else {
                w.set_status_text("".into());
                return;
            };
            match validate(&dir.to_string_lossy()) {
                Ok(path) => {
                    let mut settings = pantul_core::settings::load();
                    settings.output_dir = Some(path.to_string_lossy().to_string());
                    if !pantul_core::settings::save(&settings) {
                        w.set_status_text("Could not save the setting.".into());
                        return;
                    }
                    refresh_with(&w, &settings, Some(format!("Saved: {}", path.display())));
                    if let Some(l) = lw.upgrade() {
                        crate::android::apply_live_settings(&l, &settings);
                    }
                    log::info!("preferences: output folder set to {}", path.display());
                }
                Err(e) => w.set_status_text(e.into()),
            }
        }
    });

    window.on_open_output_folder_requested({
        let weak = weak.clone();
        move || {
            let Some(w) = weak.upgrade() else { return };
            if let Some(dir) = pantul_core::settings::load().output_path() {
                if let Err(e) = open_folder(&dir) {
                    w.set_status_text(e.into());
                }
            }
        }
    });

    window.on_sensitivity_selected({
        let (weak, lw) = (weak.clone(), launcher_weak.clone());
        move |idx| {
            update_and_apply(
                &weak,
                &lw,
                |s| {
                    s.autoshot_sensitivity = match idx {
                        0 => "high".into(),
                        2 => "low".into(),
                        _ => "balanced".into(),
                    };
                },
                None,
            );
        }
    });

    window.on_cooldown_selected({
        let (weak, lw) = (weak.clone(), launcher_weak.clone());
        move |ms| {
            update_and_apply(
                &weak,
                &lw,
                |s| s.autoshot_cooldown_ms = ms.max(200) as u64,
                None,
            );
        }
    });

    window.on_settle_selected({
        let (weak, lw) = (weak.clone(), launcher_weak.clone());
        move |ms| {
            update_and_apply(
                &weak,
                &lw,
                |s| s.autoshot_settle_ms = ms.max(100) as u64,
                None,
            );
        }
    });

    window.on_clear_remembered_requested({
        let (weak, lw) = (weak.clone(), launcher_weak.clone());
        move || {
            if let Some(dir) = pantul_core::settings::data_dir() {
                pantul_android::remember::save(&dir, &pantul_android::Remembered::default());
            }
            let settings = pantul_core::settings::load();
            let lang = Lang::from_tag(&settings.lang);
            if let Some(w) = weak.upgrade() {
                refresh_with(
                    &w,
                    &settings,
                    Some(t(lang, Key::PrefRememberedCleared).to_string()),
                );
            }
            if let Some(l) = lw.upgrade() {
                crate::android::apply_live_settings(&l, &settings);
            }
        }
    });

    window.on_open_data_folder_requested({
        let weak = weak.clone();
        move || {
            if let Some(dir) = pantul_core::settings::data_dir() {
                let _ = std::fs::create_dir_all(&dir);
                if let Err(e) = open_folder(&dir) {
                    if let Some(w) = weak.upgrade() {
                        w.set_status_text(e.into());
                    }
                }
            }
        }
    });

    window.on_reset_defaults_requested({
        let (weak, lw) = (weak.clone(), launcher_weak.clone());
        move || {
            update_and_apply(
                &weak,
                &lw,
                |s| s.reset_preserving_folder(),
                Some(Key::PrefResetDone),
            );
        }
    });

    window.on_close_requested({
        let weak = window.as_weak();
        move || {
            if let Some(w) = weak.upgrade() {
                w.hide().ok();
            }
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp_dir(tag: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("pantul-prefs-{tag}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        dir
    }

    #[test]
    fn a_usable_folder_is_accepted_and_created() {
        let dir = temp_dir("ok");
        let path = validate(dir.to_string_lossy().as_ref()).unwrap();
        assert!(path.is_dir(), "the folder was created");
        let _ = std::fs::remove_dir_all(&path);
    }

    #[test]
    fn an_empty_choice_is_refused() {
        assert!(validate("").is_err());
        assert!(validate("   ").is_err());
    }

    #[test]
    fn a_relative_path_is_refused() {
        let err = validate("screenshots").unwrap_err();
        assert!(err.contains("full path"), "unhelpful: {err}");
    }

    #[test]
    fn an_unwritable_place_is_refused() {
        let bad = "/dev/null/not-a-directory";
        assert!(validate(bad).is_err(), "must refuse an impossible path");
    }
}
