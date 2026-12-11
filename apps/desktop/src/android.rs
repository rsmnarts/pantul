//! The Android wiring: device listing, one mirror window per session, and
//! per-window control actions.

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering::Relaxed};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use slint::winit_030::WinitWindowAccessor;
use slint::{ComponentHandle, Timer, TimerMode, Weak};

use pantul_android::devices::DeviceSpecs;
use pantul_android::{AdbClient, AdbDevice, AndroidSession, DeviceState};
use pantul_core::settings::Settings;
use pantul_video::{KeyEvent, NativeWindow, PointerEvent};

use crate::{AppWindow, ControlPanel, DeviceEntry, MirrorWindow, Theme};
use pantul_core::i18n::{t, Key, Lang};

/// The language the UI was started with (settings are read once at startup).
static LANG: Mutex<Lang> = Mutex::new(Lang::En);

/// Sets the language used for every status message.
pub fn set_language(lang: Lang) {
    *LANG.lock().unwrap() = lang;
}

/// The translation of `key` in the current language.
fn tr(key: Key) -> &'static str {
    t(*LANG.lock().unwrap(), key)
}

/// What is behind a mirror window.
///
/// Both platforms live in one list so several can run at once — an Android
/// phone and an iPhone side by side — and so a button pressed in one window can
/// only ever reach that window's own session.
#[derive(Clone)]
enum MirrorSource {
    Android(Arc<Mutex<AndroidSession>>),
    Ios {
        /// The iPhone session; it owns the tunnel, so dropping the last clone
        /// ends the stream. `Arc` because the registry entry is copied out
        /// before acting on it.
        session: Arc<Mutex<pantul_ios::session::SessionHandle>>,
        label: String,
        /// Per-session CoreDevice HID input (`None` on iOS 17–26 without `dtuhidd`).
        hid: Option<Arc<IosInput>>,
        /// Keeps the native video stage alive across the session (dropping
        /// `WinStage` destroys its child HWND) and lets rail actions refocus it.
        view: Arc<Mutex<Option<Box<dyn pantul_video::VideoView>>>>,
    },
}

/// Hands out mirror ids. Slint has no handle identity to compare, so a rail
/// button carries the id of the mirror it belongs to instead.
static NEXT_MIRROR_ID: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(1);

fn next_mirror_id() -> u64 {
    NEXT_MIRROR_ID.fetch_add(1, Relaxed)
}

/// One live mirror: its window, its session and its rail.
#[derive(Clone)]
struct ActiveMirror {
    /// Stable while the window is open; a rail button holds this, not an index.
    id: u64,
    source: MirrorSource,
    window: Weak<MirrorWindow>,
    /// The floating control window parked beside the mirror.
    panel: Weak<ControlPanel>,
    /// Shared with `watch_window_rail` so `toggle_fullscreen` and the watcher
    /// never disagree on whether the rail is currently shown.
    rail_shown: Arc<AtomicBool>,
    /// True while the mirror window is in fullscreen, so `Escape` exits
    /// fullscreen before acting as Android/iOS Back.
    in_fullscreen: Arc<AtomicBool>,
}

impl ActiveMirror {
    /// The Android session, when this mirror is an Android one.
    fn android(&self) -> Option<&Arc<Mutex<AndroidSession>>> {
        match &self.source {
            MirrorSource::Android(session) => Some(session),
            MirrorSource::Ios { .. } => None,
        }
    }

    fn ios(&self) -> Option<&Arc<Mutex<pantul_ios::session::SessionHandle>>> {
        match &self.source {
            MirrorSource::Ios { session, .. } => Some(session),
            MirrorSource::Android(_) => None,
        }
    }

    fn ios_hid(&self) -> Option<&Arc<IosInput>> {
        match &self.source {
            MirrorSource::Ios { hid, .. } => hid.as_ref(),
            MirrorSource::Android(_) => None,
        }
    }

    /// The iPhone's UDID, when this mirror is an iOS one.
    fn ios_udid(&self) -> Option<String> {
        self.ios().map(|s| s.lock().unwrap().udid.clone())
    }

    /// Unique device identifier (Android ADB serial or iOS UDID) backing this session.
    fn device_serial(&self) -> Option<String> {
        match &self.source {
            MirrorSource::Android(session) => session.lock().ok().map(|s| s.serial().to_string()),
            MirrorSource::Ios { session, .. } => session.lock().ok().map(|s| s.udid.clone()),
        }
    }

    /// The device name used for capture folders.
    fn label(&self) -> String {
        match &self.source {
            MirrorSource::Android(session) => session
                .lock()
                .map(|s| s.label())
                .unwrap_or_else(|_| "device".into()),
            MirrorSource::Ios { label, .. } => label.clone(),
        }
    }

    /// The device's current native stream resolution `(width, height)`, if a
    /// frame has arrived.
    fn capture_dimensions(&self, window: &MirrorWindow) -> Option<(u32, u32)> {
        if let Some(session) = self.android() {
            if let Ok(guard) = session.lock() {
                if let Some((w, h)) = guard.capture_size() {
                    if w > 0 && h > 0 {
                        return Some((w, h));
                    }
                }
            }
        }
        let cw = window.get_capture_width();
        let ch = window.get_capture_height();
        (cw > 0 && ch > 0).then_some((cw as u32, ch as u32))
    }

    /// Returns keyboard focus to this mirror's video stage (e.g. after clicking
    /// a button on the floating control rail).
    fn focus_stage(&self) {
        match &self.source {
            MirrorSource::Android(session) => {
                if let Ok(s) = session.lock() {
                    s.focus();
                }
            }
            MirrorSource::Ios { view, .. } => {
                if let Ok(guard) = view.lock() {
                    if let Some(v) = guard.as_ref() {
                        v.focus();
                    }
                }
            }
        }
    }
}

/// All live mirrors: one per device, any mix of platforms.
static MIRRORS: Mutex<Vec<ActiveMirror>> = Mutex::new(Vec::new());

/// The launcher, hidden while a mirror window is open and shown again when
/// the last one closes.
static LAUNCHER: Mutex<Option<Weak<AppWindow>>> = Mutex::new(None);

/// The devices seen by the last list refresh (currently displayed / filtered).
static DEVICES: Mutex<Vec<AdbDevice>> = Mutex::new(Vec::new());
/// Unfiltered Android devices from the last refresh, for instant search filtering.
static ALL_DEVICES: Mutex<Vec<AdbDevice>> = Mutex::new(Vec::new());

/// The iOS devices from the last refresh (currently displayed / filtered).
static IOS_DEVICES: Mutex<Vec<pantul_ios::IosDevice>> = Mutex::new(Vec::new());
/// Unfiltered iOS devices from the last refresh.
static ALL_IOS_DEVICES: Mutex<Vec<pantul_ios::IosDevice>> = Mutex::new(Vec::new());

/// The UDID of the running iPhone session, if any.
///
/// The session itself lives in `MIRRORS` like an Android one, so several
/// devices can mirror at once. This only answers "is there an iPhone, and which
/// one" for the paths that still need it (clipboard, screenshots).
static IOS_SESSION: Mutex<Option<String>> = Mutex::new(None);

/// Set while the AirPlay receiver runs (one receiver per process).
static AIRPLAY_RUNNING: AtomicBool = AtomicBool::new(false);

/// The receiver's stop flag, so closing its window ends it.
static AIRPLAY_STOP: Mutex<Option<Arc<AtomicBool>>> = Mutex::new(None);

/// The AirPlay mirror window, so its rail can reach it.
static AIRPLAY_WINDOW: Mutex<Option<Weak<MirrorWindow>>> = Mutex::new(None);
/// The AirPlay control rail, so live theme/compact/label updates reach it too.
static AIRPLAY_PANEL: Mutex<Option<Weak<ControlPanel>>> = Mutex::new(None);

/// Cached Android device hardware/OS properties queried asynchronously by serial.
static DEVICE_SPECS: Mutex<Option<HashMap<String, DeviceSpecs>>> = Mutex::new(None);
/// Serials currently being queried on a background thread.
static SPECS_IN_FLIGHT: Mutex<Option<HashSet<String>>> = Mutex::new(None);

/// Cached iOS Lockdown metadata (`describe`) queried asynchronously by UDID so
/// periodic launcher refreshes never block the UI thread on lockdown sockets.
static IOS_SPECS: Mutex<Option<HashMap<String, pantul_ios::IosDevice>>> = Mutex::new(None);
/// iOS UDIDs currently being queried or Wi-Fi-armed on a background thread.
static IOS_IN_FLIGHT: Mutex<Option<HashSet<String>>> = Mutex::new(None);
/// iOS UDIDs whose USB → Wi-Fi (`EnableWifiConnections`) auto-arm already ran
/// during the current physical USB attachment.
static IOS_WIFI_ARMED: Mutex<Option<HashSet<String>>> = Mutex::new(None);

/// Persistent hint banners for newly auto-paired Wi-Fi transports (Android / iOS)
/// so the 2-second refresh loop preserves the confirmation message.
static LAST_ANDROID_WIFI_NOTICE: Mutex<Option<String>> = Mutex::new(None);
static LAST_IOS_WIFI_NOTICE: Mutex<Option<String>> = Mutex::new(None);

/// Last observed device counts for platform tab badges.
static LAST_ANDROID_COUNT: AtomicUsize = AtomicUsize::new(0);
static LAST_IOS_COUNT: AtomicUsize = AtomicUsize::new(0);

/// Cached environment diagnostics so periodic inspector updates never touch disk/sockets.
static CACHED_DDI_TAG: Mutex<Option<String>> = Mutex::new(None);
static CACHED_HOST_IP: Mutex<Option<String>> = Mutex::new(None);

/// Last installed menu bar signature `(lang, has_folder, show_airplay)` to avoid
/// needless native menu bar rebuilds on periodic refreshes.
static MENUBAR_STATE: Mutex<Option<(Lang, bool, bool)>> = Mutex::new(None);

/// Applies language, theme, summary chips, menu bar, and open mirror settings
/// live without requiring an app restart.
pub fn apply_live_settings(ui: &AppWindow, settings: &Settings) {
    let lang = Lang::from_tag(&settings.lang);
    set_language(lang);
    let theme_idx = settings.theme_index();

    let adv = settings.is_advanced_mode();
    ui.global::<Theme>().set_mode(theme_idx);
    ui.set_advanced_mode(adv);
    if !adv {
        ui.set_show_quick_options(false);
        ui.set_show_diagnostics(false);
        ui.set_show_nickname_editor(false);
    }
    ui.set_label_mode_simple(tr(Key::ModeSimple).into());
    ui.set_label_mode_advanced(tr(Key::ModeAdvanced).into());
    ui.set_label_tagline(tr(Key::SubtitleTagline).into());
    ui.set_label_android(tr(Key::Android).into());
    ui.set_label_ios(tr(Key::Ios).into());
    ui.set_label_connect(tr(Key::Connect).into());
    ui.set_label_preferences(tr(Key::Preferences).into());
    ui.set_label_open_folder(tr(Key::OpenFolder).into());
    ui.set_label_refresh(tr(Key::Refresh).into());
    ui.set_label_airplay(tr(Key::Airplay).into());
    ui.set_label_wifi_toggle(tr(Key::WifiDirectToggle).into());
    ui.set_label_wifi_placeholder(tr(Key::WifiDirectPlaceholder).into());
    ui.set_label_wifi_connect(tr(Key::WifiDirectConnect).into());
    ui.set_label_pair(tr(Key::StartMirroring).into());

    ui.set_label_quick_options(tr(Key::QuickOptionsToggle).into());
    ui.set_label_preset_eco(tr(Key::QuickPresetEco).into());
    ui.set_label_preset_balanced(tr(Key::QuickPresetBalanced).into());
    ui.set_label_preset_sharp(tr(Key::QuickPresetSharp).into());
    ui.set_label_preset_native(tr(Key::QuickPresetNative).into());
    ui.set_label_preset_custom(tr(Key::QuickPresetCustom).into());
    ui.set_label_quick_audio(tr(Key::QuickAudio).into());
    ui.set_label_quick_screen_off(tr(Key::QuickScreenOff).into());
    ui.set_label_quick_stay_awake(tr(Key::QuickStayAwake).into());
    ui.set_label_quick_touches(tr(Key::QuickShowTouches).into());
    ui.set_label_quick_read_only(tr(Key::QuickReadOnly).into());
    ui.set_label_wifi_mode_connect(tr(Key::WifiModeConnect).into());
    ui.set_label_wifi_mode_pair(tr(Key::WifiModePair).into());
    ui.set_label_wifi_pair_placeholder(tr(Key::WifiPairPlaceholder).into());
    ui.set_label_wifi_pin_placeholder(tr(Key::WifiPinPlaceholder).into());
    ui.set_label_search_placeholder(tr(Key::SearchPlaceholder).into());
    ui.set_label_live_badge(tr(Key::BadgeLive).into());
    ui.set_label_focus_window(tr(Key::ActionFocusWindow).into());
    ui.set_label_stop_session(tr(Key::ActionStopSession).into());
    ui.set_label_connect_all(tr(Key::ActionConnectAll).into());
    ui.set_label_stop_all(tr(Key::ActionStopAll).into());
    ui.set_label_usb_to_wifi(tr(Key::ActionUsbToWifi).into());
    ui.set_label_quick_shot(tr(Key::ActionQuickShot).into());
    ui.set_label_copy_id(tr(Key::ActionCopyId).into());
    ui.set_label_copy_ip(tr(Key::ActionCopyIp).into());
    ui.set_label_rename_device(tr(Key::ActionRenameDevice).into());
    ui.set_label_nickname_placeholder(tr(Key::NicknamePlaceholder).into());
    ui.set_label_apply(tr(Key::PrefApply).into());
    ui.set_label_diagnostics_title(tr(Key::DiagnosticsTitle).into());
    ui.set_label_diag_adb(tr(Key::DiagAdbLabel).into());
    ui.set_label_diag_host_ip(tr(Key::DiagHostIpLabel).into());
    ui.set_label_diag_ios(tr(Key::DiagIosStackLabel).into());
    ui.set_label_diag_updates(tr(Key::DiagUpdatesLabel).into());
    ui.set_label_check_updates(tr(Key::DiagCheckUpdates).into());

    ui.set_label_inspector_title(tr(Key::InspectorTitle).into());
    ui.set_label_inspector_serial(tr(Key::InspectorSerial).into());
    ui.set_label_inspector_hardware(tr(Key::InspectorHardware).into());
    ui.set_label_inspector_system(tr(Key::InspectorSystem).into());
    ui.set_label_inspector_display(tr(Key::InspectorDisplay).into());
    ui.set_label_inspector_transport(tr(Key::InspectorTransport).into());
    ui.set_label_inspector_caps(tr(Key::InspectorCapabilities).into());

    sync_launcher_summary(ui, settings);
    sync_menubar_if_needed(ui, settings);

    // Push live visual & rail updates to all active mirrors.
    let mirrors: Vec<ActiveMirror> = MIRRORS.lock().unwrap().clone();
    for m in &mirrors {
        if let Some(w) = m.window.upgrade() {
            w.set_pin_on_top(settings.mirror_always_on_top);
        }
        if let Some(p) = m.panel.upgrade() {
            p.global::<Theme>().set_mode(theme_idx);
            p.set_show_info(settings.show_rail_info);
            p.set_compact(settings.compact_rail);
            p.set_output_dir_set(settings.has_output_dir());
            set_rail_labels(&p);
        }
    }
    if let Some(ap_panel) = AIRPLAY_PANEL
        .lock()
        .unwrap()
        .as_ref()
        .and_then(|w| w.upgrade())
    {
        ap_panel.global::<Theme>().set_mode(theme_idx);
        ap_panel.set_show_info(settings.show_rail_info);
        ap_panel.set_compact(settings.compact_rail);
        ap_panel.set_output_dir_set(settings.has_output_dir());
        set_rail_labels(&ap_panel);
    }
    if let Some(ap_win) = AIRPLAY_WINDOW
        .lock()
        .unwrap()
        .as_ref()
        .and_then(|w| w.upgrade())
    {
        ap_win.set_pin_on_top(settings.mirror_always_on_top);
        if let Some(ap_panel) = AIRPLAY_PANEL
            .lock()
            .unwrap()
            .as_ref()
            .and_then(|w| w.upgrade())
        {
            place_panel(&ap_win, &ap_panel);
        }
    }
    arrange_live_mirrors();
    refresh_launcher(ui);
}

/// Updates the top environment/preset summary chips and remembered Wi-Fi pills.
fn sync_launcher_summary(ui: &AppWindow, settings: &Settings) {
    let audio_tag = if !settings.audio_enabled {
        "No Audio"
    } else if settings.start_muted {
        "Muted"
    } else {
        "Audio"
    };
    let mut summary_tags = vec![settings.stream_summary(), audio_tag.to_string()];
    if settings.read_only {
        summary_tags.push(tr(Key::QuickReadOnly).to_string());
    } else if settings.turn_screen_off {
        summary_tags.push(tr(Key::QuickScreenOff).to_string());
    }
    ui.set_stream_title(tr(Key::StreamPreset).into());
    ui.set_stream_value(summary_tags.join(" · ").into());

    ui.set_active_preset(settings.active_stream_preset().into());
    ui.set_quick_audio(settings.audio_enabled);
    ui.set_quick_screen_off(settings.turn_screen_off);
    ui.set_quick_stay_awake(settings.stay_awake);
    ui.set_quick_show_touches(settings.show_touches);
    ui.set_quick_read_only(settings.read_only);

    ui.set_folder_title(tr(Key::CaptureFolderSet).into());
    let has_dir = settings.has_output_dir();
    ui.set_output_dir_set(has_dir);
    if let Some(path) = settings.output_path() {
        let short = path
            .file_name()
            .map(|f| format!("…/{}", f.to_string_lossy()))
            .unwrap_or_else(|| path.display().to_string());
        ui.set_folder_value(short.into());
    } else {
        ui.set_folder_value(tr(Key::CaptureFolderUnset).into());
    }

    if let Some(dir) = pantul_core::settings::data_dir() {
        let rem = pantul_android::remember::load(&dir);
        let addrs: Vec<slint::SharedString> = rem
            .endpoints
            .iter()
            .map(|e| slint::SharedString::from(e.address()))
            .collect();
        ui.set_remembered_endpoints(slint::ModelRc::new(slint::VecModel::from(addrs)));
    }

    let airplay_on = AIRPLAY_RUNNING.load(Relaxed);
    let mirror_count = MIRRORS.lock().map(|m| m.len()).unwrap_or(0) + usize::from(airplay_on);
    ui.set_airplay_active(airplay_on);
    ui.set_has_active_sessions(mirror_count > 0);
    if mirror_count > 0 {
        ui.set_session_badge_text(format!("{mirror_count} {}", tr(Key::ActiveSessions)).into());
    } else {
        ui.set_session_badge_text(tr(Key::NoActiveSessions).into());
    }
}

/// Rebuilds and installs the native menu bar only when its labels or item
/// availability changed.
pub fn sync_menubar_if_needed(ui: &AppWindow, settings: &Settings) {
    let lang = Lang::from_tag(&settings.lang);
    let has_folder = settings.has_output_dir();
    let show_airplay = ui.get_platform() == 1;
    let sig = (lang, has_folder, show_airplay);
    {
        let mut prev = MENUBAR_STATE.lock().unwrap();
        if *prev == Some(sig) {
            return;
        }
        *prev = Some(sig);
    }
    install_menubar_now(lang, has_folder, show_airplay);
}

/// Unconditionally installs the native menu bar (used by post-startup hook).
pub fn force_install_menubar(ui: &AppWindow, settings: &Settings) {
    let lang = Lang::from_tag(&settings.lang);
    let has_folder = settings.has_output_dir();
    let show_airplay = ui.get_platform() == 1;
    *MENUBAR_STATE.lock().unwrap() = Some((lang, has_folder, show_airplay));
    install_menubar_now(lang, has_folder, show_airplay);
}

fn install_menubar_now(lang: Lang, has_folder: bool, show_airplay: bool) {
    let labels = crate::menubar::Labels {
        preferences: t(lang, Key::Preferences).to_string(),
        open_folder: t(lang, Key::OpenFolder).to_string(),
        refresh: t(lang, Key::Refresh).to_string(),
        airplay: t(lang, Key::Airplay).to_string(),
        quit: t(lang, Key::Quit).to_string(),
        device: t(lang, Key::DeviceMenu).to_string(),
    };
    crate::menubar::install(crate::menubar::build(&labels, has_folder, show_airplay));
}

/// Connects directly to a user-typed wireless `IP` or `IP:Port` on a worker
/// thread so a slow host never freezes the UI.
pub fn connect_wifi_direct(ui: &AppWindow, raw: &str) {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        ui.set_status_is_hint(false);
        ui.set_status_text(tr(Key::WifiInvalidAddress).into());
        return;
    }
    let normalized = if trimmed.contains(':') {
        trimmed.to_string()
    } else {
        format!("{trimmed}:{}", pantul_android::wireless::TCPIP_PORT)
    };
    let Some((host, port)) = pantul_android::wireless::parse_endpoint(&normalized) else {
        ui.set_status_is_hint(false);
        ui.set_status_text(tr(Key::WifiInvalidAddress).into());
        return;
    };
    ui.set_status_is_hint(false);
    ui.set_status_text(format!("{}{host}:{port}…", tr(Key::WifiConnectingTo)).into());

    let ui_weak = ui.as_weak();
    std::thread::Builder::new()
        .name("wifi-direct".into())
        .spawn(move || {
            let client = AdbClient::default();
            if let Some(dir) = pantul_core::settings::data_dir() {
                if let Ok(adb_bin) = pantul_android::adb::ensure_adb(&dir) {
                    if matches!(
                        pantul_android::client::check_server(
                            &client,
                            pantul_android::client::SERVER_VERSION
                        ),
                        pantul_android::client::ServerStatus::NotRunning
                    ) {
                        let _ = pantul_android::client::start_server(&adb_bin, client.addr.port());
                    }
                }
            }
            let outcome = client.connect_device(&host, port);
            let _ = slint::invoke_from_event_loop(move || {
                let Some(u) = ui_weak.upgrade() else { return };
                match outcome {
                    Ok(pantul_android::wireless::Reply::Ok(_)) => {
                        if let Some(dir) = pantul_core::settings::data_dir() {
                            let mut rem = pantul_android::remember::load(&dir);
                            rem.upsert(pantul_android::Endpoint::new(host.clone(), port, None));
                            pantul_android::remember::save(&dir, &rem);
                        }
                        u.set_wifi_address("".into());
                        u.set_show_wifi_bar(false);
                        refresh_launcher(&u);
                        u.set_status_is_hint(false);
                        u.set_status_text(
                            format!("{}{host}:{port}", tr(Key::WifiConnectedTo)).into(),
                        );
                    }
                    Ok(pantul_android::wireless::Reply::Failed(reason)) => {
                        u.set_status_is_hint(false);
                        u.set_status_text(reason.into());
                    }
                    Err(e) => {
                        u.set_status_is_hint(false);
                        u.set_status_text(e.to_string().into());
                    }
                }
            });
        })
        .ok();
}

/// Requests hardware/OS specs on a background thread for authorized Android
/// devices not yet in `DEVICE_SPECS`.
fn request_specs_in_background(serials: Vec<String>) {
    let mut to_fetch = Vec::new();
    {
        let cached = DEVICE_SPECS.lock().unwrap();
        let mut inflight_guard = SPECS_IN_FLIGHT.lock().unwrap();
        let inflight = inflight_guard.get_or_insert_with(HashSet::new);
        for s in serials {
            let already = cached.as_ref().is_some_and(|m| m.contains_key(&s));
            if !already && !inflight.contains(&s) {
                inflight.insert(s.clone());
                to_fetch.push(s);
            }
        }
    }
    if to_fetch.is_empty() {
        return;
    }
    std::thread::Builder::new()
        .name("adb-specs".into())
        .spawn(move || {
            let client = AdbClient::default();
            let mut any_new = false;
            for serial in to_fetch {
                if let Some(specs) = pantul_android::devices::query_specs(&client, &serial) {
                    DEVICE_SPECS
                        .lock()
                        .unwrap()
                        .get_or_insert_with(HashMap::new)
                        .insert(serial.clone(), specs);
                    any_new = true;
                }
                if let Some(inflight) = SPECS_IN_FLIGHT.lock().unwrap().as_mut() {
                    inflight.remove(&serial);
                }
            }
            if any_new {
                let _ = slint::invoke_from_event_loop(|| {
                    if let Some(ui) = launcher_window() {
                        refresh_launcher(&ui);
                    }
                });
            }
        })
        .ok();
}

fn cached_specs(serial: &str) -> Option<DeviceSpecs> {
    DEVICE_SPECS
        .lock()
        .unwrap()
        .as_ref()
        .and_then(|m| m.get(serial).cloned())
}

fn is_device_live(id: &str) -> bool {
    MIRRORS
        .lock()
        .map(|list| {
            list.iter()
                .any(|m| m.device_serial().as_deref() == Some(id))
        })
        .unwrap_or(false)
}

fn format_android_base_name(d: &AdbDevice, specs: Option<&DeviceSpecs>) -> String {
    let raw_model = d
        .model
        .as_deref()
        .map(|m| m.replace('_', " "))
        .unwrap_or_else(|| d.serial.chars().take(16).collect());
    if let Some(mfg) = specs.and_then(|s| s.manufacturer.as_deref()) {
        let mfg_clean = mfg.trim();
        if !mfg_clean.is_empty()
            && !raw_model
                .to_ascii_lowercase()
                .starts_with(&mfg_clean.to_ascii_lowercase())
        {
            return format!("{mfg_clean} {raw_model}");
        }
    }
    raw_model
}

fn format_android_display_name(
    d: &AdbDevice,
    specs: Option<&DeviceSpecs>,
    settings: &Settings,
) -> String {
    let base = format_android_base_name(d, specs);
    if let Some(nick) = settings.nickname_for(&d.serial) {
        if !nick.eq_ignore_ascii_case(&base) {
            return format!("{nick} ({base})");
        }
    }
    base
}

fn format_ios_display_name(d: &pantul_ios::IosDevice, settings: &Settings) -> String {
    let base = d
        .name
        .clone()
        .unwrap_or_else(|| d.udid.chars().take(14).collect::<String>());
    if let Some(nick) = settings.nickname_for(&d.udid) {
        if !nick.eq_ignore_ascii_case(&base) {
            return format!("{nick} ({base})");
        }
    }
    base
}

fn pretty_resolution(raw: &str) -> String {
    if let Some((w, h)) = raw.split_once('x') {
        if !w.is_empty()
            && !h.is_empty()
            && w.chars().all(|c| c.is_ascii_digit())
            && h.chars().all(|c| c.is_ascii_digit())
        {
            return format!("{w}×{h}");
        }
    }
    raw.to_string()
}

fn format_android_subtitle(d: &AdbDevice, specs: Option<&DeviceSpecs>, advanced: bool) -> String {
    let mut parts = Vec::new();
    if let Some(sp) = specs {
        if let Some(rel) = &sp.android_version {
            if advanced {
                match &sp.sdk_int {
                    Some(sdk) => parts.push(format!("Android {rel} (SDK {sdk})")),
                    None => parts.push(format!("Android {rel}")),
                }
            } else {
                parts.push(format!("Android {rel}"));
            }
        }
        if advanced {
            if let Some(res) = &sp.screen_size {
                parts.push(pretty_resolution(res));
            }
        }
        if let Some(bat) = sp.battery_percent {
            if sp.battery_charging == Some(true) {
                parts.push(format!("Batt {bat}% · Charging"));
            } else {
                parts.push(format!("Batt {bat}%"));
            }
        }
        if !d.connection.is_wireless() {
            if let Some(ip) = &sp.wifi_ip {
                if advanced {
                    parts.push(format!("Wi-Fi {ip}"));
                } else {
                    parts.push("Wi-Fi Ready".to_string());
                }
            }
        } else if !advanced {
            parts.push("Wireless".to_string());
        }
    }
    if parts.is_empty() {
        if advanced {
            if let Some(prod) = &d.product {
                parts.push(prod.clone());
            }
            if let Some(code) = &d.device_code {
                parts.push(code.clone());
            }
            parts.push(d.serial.clone());
        } else {
            parts.push(state_label(&d.state).to_string());
        }
    }
    parts.join(" · ")
}

fn android_matches_filter(
    d: &AdbDevice,
    specs: Option<&DeviceSpecs>,
    settings: &Settings,
    q: &str,
) -> bool {
    if q.is_empty() {
        return true;
    }
    let contains = |opt: Option<&str>| opt.is_some_and(|s| s.to_ascii_lowercase().contains(q));
    d.serial.to_ascii_lowercase().contains(q)
        || d.connection.badge().to_ascii_lowercase().contains(q)
        || contains(d.model.as_deref())
        || contains(d.product.as_deref())
        || contains(d.device_code.as_deref())
        || contains(settings.nickname_for(&d.serial))
        || contains(specs.and_then(|s| s.manufacturer.as_deref()))
        || contains(specs.and_then(|s| s.wifi_ip.as_deref()))
        || contains(specs.and_then(|s| s.android_version.as_deref()))
}

fn ios_matches_filter(d: &pantul_ios::IosDevice, settings: &Settings, q: &str) -> bool {
    if q.is_empty() {
        return true;
    }
    let contains = |opt: Option<&str>| opt.is_some_and(|s| s.to_ascii_lowercase().contains(q));
    let transport = d.transport_badge().to_ascii_lowercase();
    d.udid.to_ascii_lowercase().contains(q)
        || transport.contains(q)
        || contains(d.name.as_deref())
        || contains(d.model.as_deref())
        || contains(d.ios.as_deref())
        || contains(d.network_ip.as_deref())
        || contains(settings.nickname_for(&d.udid))
}

/// True when a USB-attached Android phone is *also* currently authorized over
/// Wi-Fi (`WifiTcp` matching its `wlan0` IP or `WifiTls` matching its serial).
fn is_usb_android_linked_on_wifi(
    d: &AdbDevice,
    all: &[AdbDevice],
    specs: Option<&DeviceSpecs>,
) -> bool {
    if !matches!(d.connection, pantul_android::devices::Connection::Usb) {
        return false;
    }
    let tls_match = all.iter().any(|w| {
        w.state.is_authorized()
            && matches!(
                &w.connection,
                pantul_android::devices::Connection::WifiTls { serialno: Some(sn) } if sn == &d.serial
            )
    });
    if tls_match {
        return true;
    }
    if let Some(ip) = specs.and_then(|s| s.wifi_ip.as_deref()) {
        return all.iter().any(|w| {
            w.state.is_authorized()
                && matches!(
                    &w.connection,
                    pantul_android::devices::Connection::WifiTcp { host, .. } if host == ip
                )
        });
    }
    false
}

/// Updates the Selected Device Inspector card from the currently selected row.
pub fn sync_selected_inspector(ui: &AppWindow) {
    let selected = ui.get_selected();
    let settings = pantul_core::settings::load();
    if selected < 0 {
        ui.set_inspector_visible(false);
        ui.set_inspector_raw_id("".into());
        ui.set_inspector_ready(false);
        ui.set_inspector_is_live(false);
        ui.set_inspector_can_usb_to_wifi(false);
        ui.set_inspector_ip("".into());
        return;
    }
    let idx = selected as usize;
    if ui.get_platform() == 0 {
        let devices = DEVICES.lock().unwrap();
        let Some(d) = devices.get(idx) else {
            ui.set_inspector_visible(false);
            ui.set_inspector_raw_id("".into());
            ui.set_inspector_ready(false);
            ui.set_inspector_is_live(false);
            ui.set_inspector_can_usb_to_wifi(false);
            ui.set_inspector_ip("".into());
            return;
        };
        let raw_id = d.serial.clone();
        let id_changed = ui.get_inspector_raw_id().as_str() != raw_id;
        ui.set_inspector_raw_id(raw_id.clone().into());
        if id_changed || !ui.get_show_nickname_editor() {
            ui.set_inspector_nickname(settings.nickname_for(&raw_id).unwrap_or("").into());
            if id_changed {
                ui.set_show_nickname_editor(false);
            }
        }

        let specs = cached_specs(&d.serial);
        let all_devs = ALL_DEVICES.lock().unwrap().clone();
        let wifi_linked = is_usb_android_linked_on_wifi(d, &all_devs, specs.as_ref());
        let authorized = d.state.is_authorized();
        let live = is_device_live(&raw_id);
        let resolved_ip = match &d.connection {
            pantul_android::devices::Connection::WifiTcp { host, .. } => Some(host.clone()),
            _ => specs.as_ref().and_then(|s| s.wifi_ip.clone()),
        };

        ui.set_inspector_visible(true);
        ui.set_inspector_serial(raw_id.into());
        ui.set_inspector_ready(authorized);
        ui.set_inspector_is_live(live);
        ui.set_inspector_can_usb_to_wifi(
            authorized
                && matches!(d.connection, pantul_android::devices::Connection::Usb)
                && !wifi_linked,
        );
        ui.set_inspector_ip(resolved_ip.clone().unwrap_or_default().into());

        let hw = {
            let mut v = Vec::new();
            if let Some(mfg) = specs.as_ref().and_then(|s| s.manufacturer.as_ref()) {
                v.push(mfg.clone());
            }
            if let Some(m) = &d.model {
                v.push(m.replace('_', " "));
            }
            if let Some(code) = &d.device_code {
                v.push(format!("({code})"));
            }
            let base = if v.is_empty() {
                "—".to_string()
            } else {
                v.join(" ")
            };
            if let Some(abi) = specs.as_ref().and_then(|s| s.abi.as_ref()) {
                format!("{base} · {abi}")
            } else {
                base
            }
        };
        ui.set_inspector_hardware(hw.into());

        let sys = match &specs {
            Some(sp) => {
                let mut v = Vec::new();
                if let Some(rel) = &sp.android_version {
                    match &sp.sdk_int {
                        Some(sdk) => v.push(format!("Android {rel} (SDK {sdk})")),
                        None => v.push(format!("Android {rel}")),
                    }
                }
                if let Some(bat) = sp.battery_percent {
                    if sp.battery_charging == Some(true) {
                        v.push(format!("Batt {bat}% (Charging)"));
                    } else {
                        v.push(format!("Batt {bat}%"));
                    }
                }
                if v.is_empty() {
                    state_label(&d.state).to_string()
                } else {
                    v.join(" · ")
                }
            }
            None => d
                .product
                .clone()
                .unwrap_or_else(|| state_label(&d.state).to_string()),
        };
        ui.set_inspector_system(sys.into());

        let disp = match &specs {
            Some(sp) => match (&sp.screen_size, sp.density_dpi) {
                (Some(res), Some(dpi)) => format!("{} · {dpi} dpi", pretty_resolution(res)),
                (Some(res), None) => pretty_resolution(res),
                (None, Some(dpi)) => format!("{dpi} dpi"),
                (None, None) => "—".to_string(),
            },
            None => "—".to_string(),
        };
        ui.set_inspector_display(disp.into());

        let mut transport = match (d.transport_id, wifi_linked) {
            (Some(tid), true) => format!("USB + Wi-Fi (#{tid})"),
            (None, true) => "USB + Wi-Fi".to_string(),
            (Some(tid), false) => format!("{} (#{tid})", d.connection.badge()),
            (None, false) => d.connection.badge(),
        };
        if !d.connection.is_wireless() {
            if let Some(ip) = &resolved_ip {
                transport.push_str(&format!(" · Wi-Fi {ip}"));
            }
        }
        ui.set_inspector_transport(transport.into());

        ui.set_cap_video(authorized);
        ui.set_cap_audio(authorized && settings.audio_enabled);
        ui.set_cap_control(authorized && !settings.read_only);
        ui.set_cap_record(authorized && settings.video_codec != "h265");
        ui.set_cap_clipboard(authorized && !settings.read_only);
        ui.set_cap_autoshot(authorized);
    } else {
        let devices = IOS_DEVICES.lock().unwrap();
        let Some(d) = devices.get(idx) else {
            ui.set_inspector_visible(false);
            ui.set_inspector_raw_id("".into());
            ui.set_inspector_ready(false);
            ui.set_inspector_is_live(false);
            ui.set_inspector_can_usb_to_wifi(false);
            ui.set_inspector_ip("".into());
            return;
        };
        let raw_id = d.udid.clone();
        let id_changed = ui.get_inspector_raw_id().as_str() != raw_id;
        ui.set_inspector_raw_id(raw_id.clone().into());
        if id_changed || !ui.get_show_nickname_editor() {
            ui.set_inspector_nickname(settings.nickname_for(&raw_id).unwrap_or("").into());
            if id_changed {
                ui.set_show_nickname_editor(false);
            }
        }

        let live = is_device_live(&raw_id);
        let ios_ready = d.paired || d.wireless;
        ui.set_inspector_visible(true);
        ui.set_inspector_serial(raw_id.into());
        ui.set_inspector_ready(ios_ready);
        ui.set_inspector_is_live(live);
        ui.set_inspector_can_usb_to_wifi(d.usb && d.paired && !d.wireless);
        ui.set_inspector_ip(d.network_ip.clone().unwrap_or_default().into());
        ui.set_inspector_hardware(
            d.model
                .clone()
                .or_else(|| d.name.clone())
                .unwrap_or_else(|| "iPhone / iPad".into())
                .into(),
        );

        let ddi_tag = CACHED_DDI_TAG.lock().unwrap().clone();
        let base_sys = if !ios_ready {
            tr(Key::StatusIosTrustFirst).to_string()
        } else {
            d.ios
                .as_ref()
                .map(|v| format!("iOS {v} · CoreDevice"))
                .unwrap_or_else(|| "CoreDevice".into())
        };
        let full_sys = match ddi_tag {
            Some(tag) if !tag.is_empty() && ios_ready => format!("{base_sys} · DDI {tag}"),
            _ => base_sys,
        };
        ui.set_inspector_system(full_sys.into());

        let receiver = settings.effective_airplay_name();
        ui.set_inspector_display(format!("HEVC Stream · AirPlay \"{receiver}\"").into());

        let mux_transport = format!("{} (usbmuxd)", d.transport_badge());
        let full_transport = match (&d.network_ip, CACHED_HOST_IP.lock().unwrap().clone()) {
            (Some(dev_ip), _) => format!("{mux_transport} · {dev_ip}"),
            (None, Some(host_ip)) => format!("{mux_transport} · Host {host_ip}"),
            (None, None) => mux_transport,
        };
        ui.set_inspector_transport(full_transport.into());

        ui.set_cap_video(ios_ready);
        ui.set_cap_audio(false);
        ui.set_cap_control(ios_ready);
        ui.set_cap_record(false);
        ui.set_cap_clipboard(ios_ready);
        ui.set_cap_autoshot(ios_ready);
    }
}

/// The AirPlay stage's frame tap, for screenshots.
///
/// AirPlay is receive-only when it comes to *input*, but the frames still pass
/// through the same stage as Android's, so capture works the same way.
static AIRPLAY_TAP: Mutex<Option<Arc<pantul_video::FrameTap>>> = Mutex::new(None);

/// The AirPlay auto-screenshot worker, one at a time (one receiver per process).
static AIRPLAY_AUTO_SHOT: Mutex<Option<AutoShotTask>> = Mutex::new(None);

/// Remembers the launcher window (to hide/show it around mirrors).
pub fn set_launcher(ui: &AppWindow) {
    *LAUNCHER.lock().unwrap() = Some(ui.as_weak());
}

/// The launcher window, with the `LAUNCHER` lock already released.
///
/// Never write `if let Some(ui) = LAUNCHER.lock()...upgrade()`: the guard lives
/// for the whole `if let` body, so anything inside that reaches `LAUNCHER`
/// again (e.g. `refresh_launcher` → `list_devices`) deadlocks the UI thread.
fn launcher_window() -> Option<AppWindow> {
    let weak = LAUNCHER.lock().ok().and_then(|g| g.clone());
    weak.and_then(|w| w.upgrade())
}

/// True while at least one Android, iOS, or AirPlay mirror session is active.
pub fn has_live_sessions() -> bool {
    let mirrors = MIRRORS.lock().map(|m| !m.is_empty()).unwrap_or(false);
    launcher_close_hides_only(mirrors, AIRPLAY_RUNNING.load(Relaxed))
}

fn launcher_close_hides_only(has_mirrors: bool, airplay_running: bool) -> bool {
    has_mirrors || airplay_running
}

fn show_launcher() {
    let weak = LAUNCHER.lock().ok().and_then(|g| g.clone());
    if let Some(ui) = weak.and_then(|w| w.upgrade()) {
        ui.show().ok();
        ui.window().with_winit_window(|w| {
            w.set_minimized(false);
            w.focus_window();
        });
        refresh_launcher(&ui);
    }
}

/// Serials whose `tcpip` switch already ran this session, so a refresh does
/// not restart the phone's adbd every two seconds.
static ARMED: Mutex<Vec<String>> = Mutex::new(Vec::new());

/// The guidance to show when no device is ready, already translated.
static GUIDE: Mutex<Option<String>> = Mutex::new(None);

/// The pairing service the phone announced, waiting for the user's code.
static PAIR_TARGET: Mutex<Option<(String, u16)>> = Mutex::new(None);

/// Set while a background auto-connect runs, so a two-second refresh does not
/// queue more work behind one slow network.
static CONNECTING: AtomicBool = AtomicBool::new(false);

/// The last auto-connect result, applied on the UI thread.
static LAST_OUTCOME: Mutex<Option<pantul_android::Outcome>> = Mutex::new(None);

/// Lists the devices adb sees right now, reconnecting automatically when a
/// previous address is known.
fn list_devices(data_dir: &std::path::Path) -> Result<Vec<AdbDevice>, String> {
    let adb_bin = pantul_android::adb::ensure_adb(data_dir)?;
    let client = AdbClient::default();
    match pantul_android::client::check_server(&client, pantul_android::client::SERVER_VERSION) {
        pantul_android::client::ServerStatus::NotRunning => {
            pantul_android::client::start_server(&adb_bin, client.addr.port())
                .map_err(|e| format!("adb start: {e}"))?;
        }
        pantul_android::client::ServerStatus::Compatible(_) => {}
        pantul_android::client::ServerStatus::Mismatch { found, expected } => {
            return Err(format!(
                "another program runs an adb server with protocol {found}, this app needs {expected}; \
                 close that program (or set ANDROID_ADB_SERVER_PORT) and try again"
            ));
        }
        pantul_android::client::ServerStatus::Foreign(e) => {
            return Err(format!(
                "port {} is not an adb server: {e}",
                client.addr.port()
            ));
        }
    }
    // Reconnecting is slow when a remembered address is dead (a TCP connect
    // to nothing takes seconds). It runs on a worker thread so the launcher
    // never freezes; this function only reports what is known right now.
    if pantul_core::settings::load().auto_reconnect_wifi {
        start_background_connect(data_dir.to_path_buf());
    }

    let outcome = LAST_OUTCOME.lock().unwrap().clone();

    // The code input appears only while a phone is actually waiting for one.
    let waiting = match &outcome {
        Some(pantul_android::Outcome::NeedsPairingCode { .. }) => true,
        _ => {
            *PAIR_TARGET.lock().unwrap() = None;
            false
        }
    };
    if let Some(launcher) = launcher_window() {
        if launcher.get_needs_pair_code() != waiting {
            launcher.set_needs_pair_code(waiting);
        }
    }

    let guide = match outcome {
        Some(pantul_android::Outcome::Connected(_)) => None,
        Some(pantul_android::Outcome::NeedsAuthorization(_)) => {
            Some(tr(Key::StatusAuthorizePhone).to_string())
        }
        Some(pantul_android::Outcome::NeedsPairingCode { host, port }) => {
            *PAIR_TARGET.lock().unwrap() = Some((host, port));
            Some(tr(Key::StatusPairCodeHint).to_string())
        }
        Some(pantul_android::Outcome::NeedsHelp(help)) => Some(
            match help {
                // Nothing at all on the first run: guide, do not explain an
                // ADB state the user has never heard of.
                pantul_android::Help::NothingFound => tr(Key::StatusNoAndroidGuide),
                pantul_android::Help::BadState => tr(Key::StatusNoAndroid),
            }
            .to_string(),
        ),
        // Nothing has been decided yet (the first refresh before the worker
        // finishes): stay quiet rather than flash a wrong instruction.
        None => None,
    };
    *GUIDE.lock().unwrap() = guide;

    let text = client
        .devices_l()
        .map_err(|e| format!("adb devices: {e}"))?;
    Ok(pantul_android::devices::parse_list(&text))
}

/// Fills the launcher's device list and keeps the selection valid.
pub fn refresh_launcher(ui: &AppWindow) {
    if !ui.window().is_visible() {
        return;
    }
    let settings = pantul_core::settings::load();
    sync_launcher_summary(ui, &settings);

    if ui.get_platform() != 0 {
        refresh_ios_launcher(ui);
        return;
    }
    let Some(data_dir) = pantul_core::settings::data_dir() else {
        ui.set_status_is_hint(false);
        ui.set_status_text("could not resolve the app data directory".into());
        return;
    };
    let adb_port = AdbClient::default().addr.port();
    match list_devices(&data_dir) {
        Ok(devices) => {
            LAST_ANDROID_COUNT.store(devices.len(), Relaxed);
            ui.set_android_count_badge(devices.len().to_string().into());
            ui.set_ios_count_badge(LAST_IOS_COUNT.load(Relaxed).to_string().into());
            ui.set_daemon_title(format!("ADB :{adb_port}").into());
            let rem_count = pantul_android::remember::load(&data_dir).endpoints.len();
            if rem_count > 0 {
                ui.set_daemon_value(format!("{} · {rem_count} Wi-Fi", tr(Key::DaemonReady)).into());
            } else {
                ui.set_daemon_value(tr(Key::DaemonReady).into());
            }
            ui.set_daemon_ok(true);

            // Trigger non-blocking specs query for newly authorized devices.
            let auth_serials: Vec<String> = devices
                .iter()
                .filter(|d| d.state.is_authorized())
                .map(|d| d.serial.clone())
                .collect();
            request_specs_in_background(auth_serials);

            if devices.is_empty() {
                *LAST_ANDROID_WIFI_NOTICE.lock().unwrap() = None;
            }
            let auto_notice = LAST_ANDROID_WIFI_NOTICE.lock().unwrap().clone();
            let guide = GUIDE.lock().unwrap().clone();
            let shown = match (&guide, &auto_notice) {
                (Some(guide), _) => guide.clone(),
                (None, _) if devices.is_empty() => tr(Key::StatusNoAndroidGuide).to_string(),
                (None, Some(notice)) => notice.clone(),
                (None, None) => tr(Key::StatusPickDevice).to_string(),
            };
            let is_hint = guide.is_none() && !devices.is_empty();
            log::debug!("android: launcher status (hint={is_hint}): {shown}");
            ui.set_status_is_hint(is_hint);
            ui.set_status_text(shown.into());

            *ALL_DEVICES.lock().unwrap() = devices;
            render_android_devices(ui, &settings);
        }
        Err(e) => {
            log::warn!("android: device list failed: {e}");
            ui.set_daemon_title(format!("ADB :{adb_port}").into());
            ui.set_daemon_value(tr(Key::DaemonOffline).into());
            ui.set_daemon_ok(false);
            ui.set_total_unfiltered_devices(0);
            ui.set_ready_unmirrored_count(0);
            ui.set_devices(slint::ModelRc::new(slint::VecModel::from(
                Vec::<DeviceEntry>::new(),
            )));
            ui.set_device_names(slint::ModelRc::new(slint::VecModel::from(Vec::<
                slint::SharedString,
            >::new(
            ))));
            ui.set_status_is_hint(false);
            ui.set_status_text(e.into());
            ALL_DEVICES.lock().unwrap().clear();
            DEVICES.lock().unwrap().clear();
            ui.set_selected(-1);
            sync_selected_inspector(ui);
        }
    }
}

fn render_android_devices(ui: &AppWindow, settings: &Settings) {
    let all = ALL_DEVICES.lock().unwrap().clone();
    ui.set_total_unfiltered_devices(all.len() as i32);

    let prev_serial = {
        let prev = DEVICES.lock().unwrap();
        let sel = ui.get_selected();
        if sel >= 0 {
            prev.get(sel as usize).map(|d| d.serial.clone())
        } else {
            None
        }
    };

    let query = ui.get_device_filter().trim().to_ascii_lowercase();
    let all_snapshot = all.clone();
    let filtered: Vec<AdbDevice> = all
        .into_iter()
        .filter(|d| {
            let sp = cached_specs(&d.serial);
            android_matches_filter(d, sp.as_ref(), settings, &query)
        })
        .collect();

    let entries: Vec<DeviceEntry> = filtered
        .iter()
        .map(|d| {
            let sp = cached_specs(&d.serial);
            let live = is_device_live(&d.serial);
            let wifi_linked = is_usb_android_linked_on_wifi(d, &all_snapshot, sp.as_ref());
            let transport_badge = if wifi_linked {
                "USB + Wi-Fi".to_string()
            } else {
                d.connection.badge()
            };
            let transport_kind = if wifi_linked {
                "wifi"
            } else {
                d.connection.kind_tag()
            };
            DeviceEntry {
                name: format_android_display_name(d, sp.as_ref(), settings).into(),
                subtitle: format_android_subtitle(d, sp.as_ref(), settings.is_advanced_mode())
                    .into(),
                transport: transport_badge.into(),
                transport_kind: transport_kind.into(),
                status: state_label(&d.state).into(),
                serial: d.serial.clone().into(),
                ready: d.state.is_authorized(),
                live,
                alias: settings.nickname_for(&d.serial).unwrap_or("").into(),
            }
        })
        .collect();

    let ready_unmirrored = entries.iter().filter(|e| e.ready && !e.live).count() as i32;
    ui.set_ready_unmirrored_count(ready_unmirrored);

    let names: Vec<slint::SharedString> = entries.iter().map(|e| e.name.clone()).collect();
    let statuses: Vec<slint::SharedString> = entries.iter().map(|e| e.status.clone()).collect();
    let ready: Vec<bool> = entries.iter().map(|e| e.ready).collect();

    ui.set_devices(slint::ModelRc::new(slint::VecModel::from(entries)));
    ui.set_device_names(slint::ModelRc::new(slint::VecModel::from(names)));
    ui.set_device_statuses(slint::ModelRc::new(slint::VecModel::from(statuses)));
    ui.set_device_ready(slint::ModelRc::new(slint::VecModel::from(ready)));

    // Prefer wireless over USB for default initial selection so unplugging the
    // USB cable mid-mirror does not interrupt the stream.
    let next_sel = prev_serial
        .and_then(|s| filtered.iter().position(|d| d.serial == s))
        .or_else(|| {
            let cur = ui.get_selected();
            (cur >= 0 && (cur as usize) < filtered.len()).then_some(cur as usize)
        })
        .or_else(|| {
            filtered
                .iter()
                .position(|d| d.state.is_authorized() && d.connection.is_wireless())
        })
        .or_else(|| filtered.iter().position(|d| d.state.is_authorized()))
        .or_else(|| (!filtered.is_empty()).then_some(0))
        .map(|i| i as i32)
        .unwrap_or(-1);

    *DEVICES.lock().unwrap() = filtered;
    ui.set_selected(next_sel);
    sync_selected_inspector(ui);
}

/// Fills the launcher with the iOS devices usbmuxd reports.
fn refresh_ios_launcher(ui: &AppWindow) {
    let settings = pantul_core::settings::load();
    let mux_up = pantul_ios::daemon_available();
    ui.set_daemon_title("usbmuxd".into());
    ui.set_daemon_ok(mux_up);
    ui.set_daemon_value(
        if AIRPLAY_RUNNING.load(Relaxed) {
            "AirPlay Active".to_string()
        } else if mux_up {
            format!("{} · AirPlay", tr(Key::DaemonReady))
        } else {
            tr(Key::DaemonOffline).to_string()
        }
        .into(),
    );

    match pantul_ios::list_devices() {
        Ok(mut devices) => {
            // Prune USB auto-arm flags for cables that have been unplugged so
            // re-plugging over USB re-verifies wireless sync cleanly.
            if let Some(armed) = IOS_WIFI_ARMED.lock().unwrap().as_mut() {
                armed.retain(|u| devices.iter().any(|d| &d.udid == u && d.usb));
            }
            if devices.is_empty() {
                *LAST_IOS_WIFI_NOTICE.lock().unwrap() = None;
            }

            // Merge cached Lockdown metadata immediately without blocking UI;
            // newly seen or newly trusted devices are queried & auto-armed in
            // the background worker below.
            {
                let cache = IOS_SPECS.lock().unwrap();
                for d in &mut devices {
                    if let Some(cached) = cache.as_ref().and_then(|m| m.get(&d.udid)) {
                        d.name = cached.name.clone();
                        d.model = cached.model.clone();
                        d.ios = cached.ios.clone();
                        d.wifi_enabled |= cached.wifi_enabled || d.wireless;
                    }
                }
            }
            request_ios_background_sync(devices.clone(), settings.auto_reconnect_wifi);

            LAST_IOS_COUNT.store(devices.len(), Relaxed);
            ui.set_ios_count_badge(devices.len().to_string().into());
            ui.set_android_count_badge(LAST_ANDROID_COUNT.load(Relaxed).to_string().into());

            let any_untrusted = devices.iter().any(|d| !d.paired && !d.wireless);
            let ios_notice = LAST_IOS_WIFI_NOTICE.lock().unwrap().clone();
            let (is_hint, msg) = if devices.is_empty() {
                (false, tr(Key::StatusNoIosGuide).to_string())
            } else if any_untrusted {
                (false, tr(Key::StatusIosTrustFirst).to_string())
            } else if let Some(notice) = ios_notice {
                (true, notice)
            } else {
                (true, tr(Key::StatusPickDevice).to_string())
            };
            ui.set_status_is_hint(is_hint);
            ui.set_status_text(msg.into());

            *ALL_IOS_DEVICES.lock().unwrap() = devices;
            render_ios_devices(ui, &settings);
        }
        Err(e) => {
            ui.set_total_unfiltered_devices(0);
            ui.set_ready_unmirrored_count(0);
            ui.set_devices(slint::ModelRc::new(slint::VecModel::from(
                Vec::<DeviceEntry>::new(),
            )));
            ui.set_device_names(slint::ModelRc::new(slint::VecModel::from(Vec::<
                slint::SharedString,
            >::new(
            ))));
            ui.set_status_is_hint(false);
            ui.set_status_text(e.into());
            ALL_IOS_DEVICES.lock().unwrap().clear();
            IOS_DEVICES.lock().unwrap().clear();
            ui.set_selected(-1);
            sync_selected_inspector(ui);
        }
    }
}

fn render_ios_devices(ui: &AppWindow, settings: &Settings) {
    let all = ALL_IOS_DEVICES.lock().unwrap().clone();
    ui.set_total_unfiltered_devices(all.len() as i32);

    let prev_udid = {
        let prev = IOS_DEVICES.lock().unwrap();
        let sel = ui.get_selected();
        if sel >= 0 {
            prev.get(sel as usize).map(|d| d.udid.clone())
        } else {
            None
        }
    };

    let query = ui.get_device_filter().trim().to_ascii_lowercase();
    let filtered: Vec<pantul_ios::IosDevice> = all
        .into_iter()
        .filter(|d| ios_matches_filter(d, settings, &query))
        .collect();

    let entries: Vec<DeviceEntry> = filtered
        .iter()
        .map(|d| {
            let name = format_ios_display_name(d, settings);
            let ready = d.paired || d.wireless;
            let status = if !ready {
                tr(Key::StatusIosTrustFirst).to_string()
            } else {
                d.ios
                    .as_ref()
                    .map(|v| format!("iOS {v}"))
                    .unwrap_or_else(|| tr(Key::DaemonReady).to_string())
            };
            let mut sub = Vec::new();
            if settings.is_advanced_mode() {
                if let Some(m) = &d.model {
                    sub.push(m.clone());
                }
                if let Some(ip) = &d.network_ip {
                    sub.push(format!("Wi-Fi {ip}"));
                }
                sub.push(format!("UDID {}", d.udid));
            } else {
                if let Some(v) = &d.ios {
                    sub.push(format!("iOS {v}"));
                }
                if d.wireless || d.wifi_enabled {
                    sub.push("Wireless Ready".into());
                } else {
                    sub.push("USB Connected".into());
                }
            }
            let live = is_device_live(&d.udid);
            DeviceEntry {
                name: name.into(),
                subtitle: sub.join(" · ").into(),
                transport: d.transport_badge().into(),
                transport_kind: if d.wireless || d.wifi_enabled {
                    "wifi"
                } else {
                    "usb"
                }
                .into(),
                status: status.into(),
                serial: d.udid.clone().into(),
                ready,
                live,
                alias: settings.nickname_for(&d.udid).unwrap_or("").into(),
            }
        })
        .collect();

    let ready_unmirrored = entries.iter().filter(|e| e.ready && !e.live).count() as i32;
    ui.set_ready_unmirrored_count(ready_unmirrored);

    let names: Vec<slint::SharedString> = entries.iter().map(|e| e.name.clone()).collect();
    let statuses: Vec<slint::SharedString> = entries.iter().map(|e| e.status.clone()).collect();
    let ready: Vec<bool> = entries.iter().map(|e| e.ready).collect();

    ui.set_devices(slint::ModelRc::new(slint::VecModel::from(entries)));
    ui.set_device_names(slint::ModelRc::new(slint::VecModel::from(names)));
    ui.set_device_statuses(slint::ModelRc::new(slint::VecModel::from(statuses)));
    ui.set_device_ready(slint::ModelRc::new(slint::VecModel::from(ready)));

    let next_sel = prev_udid
        .and_then(|u| filtered.iter().position(|d| d.udid == u))
        .or_else(|| {
            let cur = ui.get_selected();
            (cur >= 0 && (cur as usize) < filtered.len()).then_some(cur as usize)
        })
        .or_else(|| filtered.iter().position(|d| d.paired || d.wireless))
        .or_else(|| (!filtered.is_empty()).then_some(0))
        .map(|i| i as i32)
        .unwrap_or(-1);

    *IOS_DEVICES.lock().unwrap() = filtered;
    ui.set_selected(next_sel);
    sync_selected_inspector(ui);
}

/// Queries iOS Lockdown metadata (`describe`) and proactively enables wireless
/// `usbmuxd` sync (`EnableWifiConnections`) for trusted USB-attached iPhones/iPads
/// on a background worker thread so the UI thread never blocks.
fn request_ios_background_sync(devices: Vec<pantul_ios::IosDevice>, auto_arm_wifi: bool) {
    let mut work = Vec::new();
    {
        let cache = IOS_SPECS.lock().unwrap();
        let mut inflight_guard = IOS_IN_FLIGHT.lock().unwrap();
        let inflight = inflight_guard.get_or_insert_with(HashSet::new);
        let armed = IOS_WIFI_ARMED.lock().unwrap();

        for d in devices {
            if !d.paired && !d.wireless {
                continue;
            }
            if inflight.contains(&d.udid) {
                continue;
            }
            let needs_describe = cache
                .as_ref()
                .and_then(|m| m.get(&d.udid))
                .is_none_or(|c| c.name.is_none());
            let needs_arm = auto_arm_wifi
                && d.usb
                && d.paired
                && !d.wireless
                && !is_device_live(&d.udid)
                && !armed.as_ref().is_some_and(|s| s.contains(&d.udid));
            if needs_describe || needs_arm {
                inflight.insert(d.udid.clone());
                work.push((d, needs_arm));
            }
        }
    }
    if work.is_empty() {
        return;
    }

    std::thread::Builder::new()
        .name("ios-wifi-sync".into())
        .spawn(move || {
            let mut changed = false;
            let mut newly_enabled_wifi = false;
            for (dev, should_arm) in work {
                if should_arm {
                    IOS_WIFI_ARMED
                        .lock()
                        .unwrap()
                        .get_or_insert_with(HashSet::new)
                        .insert(dev.udid.clone());
                    match pantul_ios::enable_wifi_connections(&dev.udid) {
                        Ok(newly_on) => {
                            log::info!(
                                "ios: wireless sync armed for {} (newly_enabled={newly_on})",
                                dev.udid
                            );
                            if newly_on {
                                newly_enabled_wifi = true;
                            }
                        }
                        Err(e) => log::debug!("ios: auto-arm Wi-Fi skipped for {}: {e}", dev.udid),
                    }
                }
                let mut described = pantul_ios::describe(&dev);
                if should_arm {
                    described.wifi_enabled = true;
                }
                IOS_SPECS
                    .lock()
                    .unwrap()
                    .get_or_insert_with(HashMap::new)
                    .insert(dev.udid.clone(), described);
                changed = true;

                if let Some(inflight) = IOS_IN_FLIGHT.lock().unwrap().as_mut() {
                    inflight.remove(&dev.udid);
                }
            }
            if newly_enabled_wifi {
                *LAST_IOS_WIFI_NOTICE.lock().unwrap() =
                    Some(tr(Key::StatusIosAutoWifi).to_string());
            }
            if changed {
                let _ = slint::invoke_from_event_loop(|| {
                    if let Some(ui) = launcher_window() {
                        refresh_launcher(&ui);
                    }
                });
            }
        })
        .ok();
}

/// Ends one iPhone capture worker, e.g. when its window closes.
fn stop_ios_auto_shot(id: u64) {
    let mut guard = IOS_AUTO_SHOT.lock().unwrap();
    if let Some(at) = guard.iter().position(|(k, _)| *k == id) {
        let (_, task) = guard.remove(at);
        task.stop.store(true, Relaxed);
    }
}

/// Ends every iPhone capture worker (shutdown path).
fn stop_all_ios_auto_shot() {
    for (_, task) in IOS_AUTO_SHOT.lock().unwrap().drain(..) {
        task.stop.store(true, Relaxed);
    }
}

/// Runs auto-connect on a worker thread, at most one at a time.
///
/// The result is stored for the next refresh to render; nothing here touches a
/// Slint property, because Slint objects must not be used off the UI thread.
fn start_background_connect(data_dir: PathBuf) {
    if CONNECTING.swap(true, Relaxed) {
        return; // a previous attempt is still working
    }
    let busy_serials: Vec<String> = MIRRORS
        .lock()
        .map(|list| list.iter().filter_map(|m| m.device_serial()).collect())
        .unwrap_or_default();
    let spawned = std::thread::Builder::new()
        .name("auto-connect".into())
        .spawn(move || {
            let client = AdbClient::default();
            let mut armed = ARMED.lock().unwrap().clone();
            let (outcome, newly_armed) = pantul_android::auto_connect_with_busy(
                &client,
                &data_dir,
                &mut armed,
                &busy_serials,
                3,
            );
            *ARMED.lock().unwrap() = armed;
            log::info!("android: auto-connect {outcome:?} (newly_armed={newly_armed:?})");
            *LAST_OUTCOME.lock().unwrap() = Some(outcome);
            if let Some(addr) = newly_armed {
                let notice = format!("{}{addr}", tr(Key::StatusAndroidAutoWifi));
                *LAST_ANDROID_WIFI_NOTICE.lock().unwrap() = Some(notice);
                let _ = slint::invoke_from_event_loop(move || {
                    if let Some(ui) = launcher_window() {
                        refresh_launcher(&ui);
                        // Auto-select the new Wi-Fi row if no session is live yet so
                        // pressing Connect streams over Wi-Fi immediately.
                        if !has_live_sessions() && ui.get_platform() == 0 {
                            let pos = DEVICES
                                .lock()
                                .unwrap()
                                .iter()
                                .position(|d| d.serial == addr);
                            if let Some(i) = pos {
                                ui.set_selected(i as i32);
                                sync_selected_inspector(&ui);
                            }
                        }
                        crate::prefs::refresh_if_open(&pantul_core::settings::load());
                    }
                });
            }
            CONNECTING.store(false, Relaxed);
        });
    if spawned.is_err() {
        // No worker means no retry; the next refresh may try again.
        CONNECTING.store(false, Relaxed);
    }
}

/// Sends the six-digit pairing code the user typed to the waiting phone.
pub fn submit_pair_code(ui: &AppWindow) -> Result<(), String> {
    let target = PAIR_TARGET.lock().unwrap().clone();
    let Some((host, port)) = target else {
        return Err("No phone is waiting for a pairing code.".into());
    };
    let code = ui.get_pair_code().to_string();
    let trimmed = code.trim().to_string();
    if !pantul_android::wireless::valid_pair_code(&trimmed) {
        return Err("The pairing code is six digits.".into());
    }
    let data_dir: PathBuf =
        pantul_core::settings::data_dir().ok_or("could not resolve the app data directory")?;
    let client = AdbClient::default();
    pantul_android::autoconnect::pair_with_code(&client, &data_dir, &host, port, &trimmed)?;
    ui.set_pair_code("".into());
    ui.set_needs_pair_code(false);
    *PAIR_TARGET.lock().unwrap() = None;
    log::info!("android: paired with {host}:{port}");
    ui.set_status_text(tr(Key::StatusWirelessReady).into());
    // The next refresh picks the phone up; do it now so the list fills in.
    refresh_launcher(ui);
    Ok(())
}

fn state_label(state: &DeviceState) -> &str {
    match state {
        DeviceState::Device => "Ready",
        DeviceState::Unauthorized => "Authorize on Phone",
        DeviceState::Offline => "Offline",
        DeviceState::Connecting => "Connecting",
        DeviceState::NoPermissions => "No Permission",
        DeviceState::NotAndroidSystem(_) => "Recovery / Bootloader",
        DeviceState::Other(s) => s.as_str(),
    }
}

/// A Slint window's NSView/HWND pointer as an opaque stage parent.
fn native_window(ui: &impl ComponentHandle) -> Result<NativeWindow, String> {
    let window = ui.window();
    let mut ptr: Option<usize> = None;
    window.with_winit_window(|w| {
        use raw_window_handle::{HasWindowHandle, RawWindowHandle};
        let Ok(handle) = w.window_handle() else {
            return;
        };
        match handle.as_raw() {
            #[cfg(target_os = "macos")]
            RawWindowHandle::AppKit(h) => ptr = Some(h.ns_view.as_ptr() as usize),
            #[cfg(target_os = "windows")]
            RawWindowHandle::Win32(h) => ptr = Some(h.hwnd.get() as usize),
            _ => {}
        }
    });
    ptr.map(NativeWindow)
        .ok_or_else(|| "could not get the window handle for the video stage".into())
}

/// Connects to the device the launcher has selected, in its own mirror
/// window. With `PANTUL_FIXTURE=<path-to-.scrcpy>` set, plays the recorded
/// stream instead (the launcher is bypassed).
pub fn connect(ui: &AppWindow) -> Result<(), String> {
    set_launcher(ui);
    if let Ok(fixture) = std::env::var("PANTUL_FIXTURE") {
        // The launcher hides itself once a window is up, not before: several
        // fixtures may start one after another.
        let result = start_fixture(Path::new(&fixture));
        ui.hide().ok();
        return result;
    }
    if ui.get_platform() != 0 {
        return connect_ios(ui);
    }

    let selected = ui.get_selected();
    let device = {
        let devices = DEVICES.lock().unwrap();
        if selected < 0 || (selected as usize) >= devices.len() {
            return Err(tr(Key::StatusPickDeviceFirst).into());
        }
        devices[selected as usize].clone()
    };
    connect_android_device(ui, device)
}

fn connect_android_device(ui: &AppWindow, device: AdbDevice) -> Result<(), String> {
    if is_device_live(&device.serial) {
        focus_session_by_id(&device.serial);
        return Ok(());
    }
    if !device.state.is_authorized() {
        return Err(format!(
            "{} is not ready ({}) — refresh and try again.",
            device.model.as_deref().unwrap_or("The device"),
            state_label(&device.state)
        ));
    }

    let settings = pantul_core::settings::load();
    let data_dir: PathBuf =
        pantul_core::settings::data_dir().ok_or("could not resolve the app data directory")?;
    let serial = device.serial.clone();
    let specs = cached_specs(&serial);
    let label = format_android_display_name(&device, specs.as_ref(), &settings);
    log::info!("android: connecting to {serial}");

    let mut caps = Capabilities::android();
    caps.record = settings.video_codec != "h265";
    caps.device_control = !settings.read_only;
    caps.clipboard = !settings.read_only;
    let mirror_id = next_mirror_id();
    let (mirror, panel) = open_mirror_window_bound(mirror_id, &label, caps)?;
    panel.set_info_device(label.clone().into());
    panel.set_info_stream(if settings.video_codec == "h265" {
        "H.265".into()
    } else {
        "H.264".into()
    });
    mirror.set_status_text(tr(Key::StatusStartingSession).into());
    if settings.hide_launcher_on_connect {
        ui.hide().ok();
    }

    let opts = pantul_android::mirror::Options {
        max_size: settings.video_max_size,
        bit_rate: settings.video_bit_rate,
        max_fps: settings.video_max_fps,
        codec: if settings.video_codec == "h265" {
            "h265"
        } else {
            "h264"
        },
        audio: settings.audio_enabled,
        control: !settings.read_only,
        stay_awake: settings.stay_awake,
        turn_screen_off: settings.turn_screen_off,
        show_touches: settings.show_touches,
        power_off_on_close: settings.power_off_on_close,
    };
    let start_muted = settings.start_muted;

    let ui_weak = ui.as_weak();
    let mirror_weak = mirror.as_weak();
    let serial = serial.clone();
    let data_dir = data_dir.clone();
    let timer = Box::leak(Box::new(Timer::default()));
    timer.start(
        TimerMode::SingleShot,
        Duration::from_millis(100),
        move || {
            let Some(mirror) = mirror_weak.upgrade() else {
                return;
            };
            let Ok(window) = native_window(&mirror) else {
                log::warn!("android: no window handle for the stage");
                close_mirror_window(&mirror, &panel);
                show_launcher();
                return;
            };
            match AndroidSession::start_with_options(&serial, window, &data_dir, &opts, start_muted)
            {
                Ok(session) => {
                    panel.set_has_audio(session.has_audio());
                    panel.set_muted(session.is_muted());
                    let session = Arc::new(Mutex::new(session));
                    register_mirror(
                        mirror_id,
                        session.clone(),
                        mirror.as_weak(),
                        panel.as_weak(),
                    );
                    let initial_size = session.lock().unwrap().capture_size();
                    if let Some((w, h)) = initial_size {
                        mirror.set_capture_width(w as i32);
                        mirror.set_capture_height(h as i32);
                        size_mirror_to_capture(mirror_id, &mirror, &panel, w, h);
                    }
                    if let Some(u) = ui_weak.upgrade() {
                        refresh_launcher(&u);
                    }
                }
                Err(e) => {
                    log::warn!("android: {e}");
                    close_mirror_window(&mirror, &panel);
                    show_launcher();
                    if let Some(u) = ui_weak.upgrade() {
                        u.set_status_is_hint(false);
                        u.set_status_text(e.into());
                    }
                }
            }
        },
    );
    Ok(())
}

/// Starts an iOS session. The display stream needs the CoreDevice tunnel,
/// which requires a trusted (paired, unlocked) device.
fn connect_ios(ui: &AppWindow) -> Result<(), String> {
    let selected = ui.get_selected();
    let device = {
        let devices = IOS_DEVICES.lock().unwrap();
        if selected < 0 || (selected as usize) >= devices.len() {
            return Err(tr(Key::StatusPickIosFirst).into());
        }
        devices[selected as usize].clone()
    };
    connect_ios_device(ui, device)
}

fn connect_ios_device(ui: &AppWindow, device: pantul_ios::IosDevice) -> Result<(), String> {
    if is_device_live(&device.udid) {
        focus_session_by_id(&device.udid);
        return Ok(());
    }
    log::info!("ios: connecting to {}", device.udid);
    let settings = pantul_core::settings::load();
    let label = format_ios_display_name(&device, &settings);
    // The tunnel handshake takes seconds and must never block the UI thread,
    // or the window freezes while it runs.
    let (tx, rx) = std::sync::mpsc::channel();
    {
        let udid = device.udid.clone();
        std::thread::Builder::new()
            .name("ios-connect".into())
            .spawn(move || {
                let _ = tx.send(pantul_ios::start_session(&udid));
            })
            .map_err(|e| format!("could not start the iOS connect thread: {e}"))?;
    }
    let ui_weak = ui.as_weak();
    let done = Arc::new(AtomicBool::new(false));
    let timer = Box::leak(Box::new(Timer::default()));
    timer.start(TimerMode::Repeated, Duration::from_millis(150), move || {
        if done.load(Relaxed) {
            return;
        }
        let Some(u) = ui_weak.upgrade() else { return };
        match rx.try_recv() {
            Ok(result) => {
                done.store(true, Relaxed);
                if let Err(e) = finish_ios_connect(&u, result, &label) {
                    u.set_status_text(e.into());
                }
            }
            Err(std::sync::mpsc::TryRecvError::Empty) => {}
            Err(std::sync::mpsc::TryRecvError::Disconnected) => {
                done.store(true, Relaxed);
                u.set_status_text(tr(Key::StatusConnectThreadStopped).into());
            }
        }
    });
    ui.set_status_text(tr(Key::StatusConnectingIos).into());
    Ok(())
}

/// Completes an iOS connection on the UI thread once the worker answers.
fn finish_ios_connect(
    ui: &AppWindow,
    result: Result<pantul_ios::session::SessionHandle, pantul_ios::StartError>,
    label: &str,
) -> Result<(), String> {
    match result {
        Ok(mut session) => {
            let Some(datagrams) = session.take_datagrams() else {
                return Err(tr(Key::StatusStreamNotStarted).into());
            };
            let mirror_id = next_mirror_id();
            let in_fullscreen = Arc::new(AtomicBool::new(false));
            // Taken before the session moves into the mirror registry: both the
            // stage and the rail share this handle, and `take_hid` only ever
            // hands it out once.
            let hid = session.take_hid().map(|hid| {
                Arc::new(IosInput {
                    hid,
                    escape_override: Some(Box::new(exit_fullscreen_hook(
                        mirror_id,
                        in_fullscreen.clone(),
                    ))),
                })
            });
            let mut caps = Capabilities::ios_core_device();
            caps.device_control = hid.is_some();

            let (mirror, panel) = open_mirror_window_bound(mirror_id, label, caps)?;
            panel.set_has_audio(false);
            panel.set_info_device(label.into());
            panel.set_info_stream("HEVC · iOS".into());
            *IOS_LABEL.lock().unwrap() = Some(label.to_string());
            mirror.set_status_text(tr(Key::StatusStartingSession).into());
            if pantul_core::settings::load().hide_launcher_on_connect {
                ui.hide().ok();
            }
            let stop = session.stop_flag();
            *IOS_SESSION.lock().unwrap() = Some(session.udid.clone());
            let view_slot: Arc<Mutex<Option<Box<dyn pantul_video::VideoView>>>> =
                Arc::new(Mutex::new(None));
            // Register it like any other mirror, so an Android session can run
            // at the same time and each rail reaches only its own session.
            register_source_with_fullscreen(
                mirror_id,
                MirrorSource::Ios {
                    session: Arc::new(Mutex::new(session)),
                    label: label.to_string(),
                    hid: hid.clone(),
                    view: view_slot.clone(),
                },
                mirror.as_weak(),
                panel.as_weak(),
                in_fullscreen,
            );
            // Keep the launcher visible and clear the "Connecting..." banner so
            // another device can be connected alongside this iPhone.
            refresh_launcher(ui);
            // The stage needs the window's native handle, which appears one
            // event-loop pass after show().
            let mirror_weak = mirror.as_weak();
            let panel_weak = panel.as_weak();
            // A single-shot timer is FnMut: the stream pieces move into this
            // holder and are taken exactly once.
            let pending = Arc::new(Mutex::new(Some((datagrams, stop, hid))));
            let timer = Box::leak(Box::new(Timer::default()));
            timer.start(
                TimerMode::SingleShot,
                Duration::from_millis(150),
                move || {
                    let Some(mirror) = mirror_weak.upgrade() else {
                        return;
                    };
                    let Some((datagrams, stop, hid)) = pending.lock().unwrap().take() else {
                        return;
                    };
                    let tap = match attach_ios_stage(&mirror, &stop, datagrams, hid) {
                        Ok((view, tap)) => {
                            view.focus();
                            *view_slot.lock().unwrap() = Some(view);
                            Some(tap)
                        }
                        Err(e) => {
                            log::warn!("ios: stage: {e}");
                            mirror.set_status_text(e.into());
                            None
                        }
                    };
                    if let (Some(w), Some(p)) = (mirror_weak.upgrade(), panel_weak.upgrade()) {
                        // Without a stage the tap is inert; the loop still
                        // watches the session, so the window closes normally.
                        let tap = tap.unwrap_or_else(pantul_video::FrameTap::new);
                        spawn_ios_liveness(mirror_id, w.as_weak(), p.as_weak(), stop, tap);
                    }
                },
            );
            Ok(())
        }
        Err(e) => {
            log::warn!("ios: {e}");
            Err(format!(
                "{}{e}. {}",
                tr(Key::FailedIosSession),
                tr(Key::FailedIosHint)
            ))
        }
    }
}

/// Turns stage events into CoreDevice HID commands.
///
/// The stage reports pointer positions as fractions of the picture, which is
/// exactly the input the device wants once scaled — no pixel math, and no
/// dependence on the window size or the video's resolution.
struct IosInput {
    hid: pantul_ios::hid::HidController,
    escape_override: Option<Box<dyn Fn() -> bool + Send + Sync>>,
}

impl IosInput {
    fn send(&self, input: pantul_ios::hid::Input) {
        self.hid.send(input);
    }

    /// The controller itself, for the rail's buttons.
    fn controller(&self) -> &pantul_ios::hid::HidController {
        &self.hid
    }

    fn on_pointer(&self, ev: PointerEvent) {
        use pantul_ios::hid::Input;
        match ev {
            PointerEvent::Down(u, v) => self.send(Input::Touch {
                contact: true,
                u,
                v,
            }),
            PointerEvent::Move(u, v) => self.send(Input::Touch {
                contact: true,
                u,
                v,
            }),
            PointerEvent::Up(u, v) => self.send(Input::Touch {
                contact: false,
                u,
                v,
            }),
            // Right-click navigates back, matching Android and Escape.
            PointerEvent::Secondary => self.send(Input::Gesture {
                gesture: pantul_ios::hid::Gesture::Back,
            }),
            PointerEvent::Wheel(_, _) | PointerEvent::Pinch(_, _) => {
                // Two-finger gestures need a multi-contact report; a wheel is
                // one finger's scroll, which the device derives from a drag.
                log::debug!("ios: scroll/pinch needs a two-finger report; ignored");
            }
        }
    }

    fn on_key(&self, ev: KeyEvent) {
        use pantul_ios::hid::{Gesture, Input, KEY_LEFT_ALT, KEY_LEFT_GUI, KEY_LEFT_SHIFT};
        if !ev.down {
            // Key taps and gestures fire on press (including OS key-repeat),
            // so focus changes can never leave a key or modifier stuck down.
            return;
        }
        // Unmodified arrow / page keys scroll via a coalesced touch swipe.
        if let Some((from, to)) = pantul_video::scroll_swipe_for_key(ev) {
            self.send(Input::Swipe { from, to });
            return;
        }
        // Esc exits fullscreen first if the mirror window is fullscreen;
        // otherwise it navigates Back on the iPhone.
        if ev.key == pantul_video::Key::Escape && !ev.mods.any() {
            if let Some(hook) = &self.escape_override {
                if hook() {
                    return;
                }
            }
            self.send(Input::Gesture {
                gesture: Gesture::Back,
            });
            return;
        }
        // Copy / paste / cut / select-all / undo: Cmd on macOS, Ctrl on PC.
        if (ev.mods.meta || ev.mods.ctrl) && !ev.mods.alt {
            if let pantul_video::Key::Char(c) = ev.key {
                let usage = match c.to_ascii_lowercase() {
                    'c' => Some(0x06),
                    'v' => Some(0x19),
                    'x' => Some(0x1b),
                    'a' => Some(0x04),
                    'z' => Some(0x1d),
                    _ => None,
                };
                if let Some(usage) = usage {
                    self.send(Input::Chord {
                        modifier: KEY_LEFT_GUI,
                        usage,
                    });
                    return;
                }
            }
        }
        let Some(usage) = pantul_ios::hid::named_key_usage(ev.key) else {
            log::debug!("ios: no HID usage for {:?}", ev.key);
            return;
        };
        // Modified non-character keys (e.g. Shift+Arrow / Option+Arrow while
        // editing text) forward their modifier as a chord.
        if !matches!(ev.key, pantul_video::Key::Char(_)) && ev.mods.any() {
            let modifier = if ev.mods.meta || ev.mods.ctrl {
                KEY_LEFT_GUI
            } else if ev.mods.alt {
                KEY_LEFT_ALT
            } else {
                KEY_LEFT_SHIFT
            };
            self.send(Input::Chord { modifier, usage });
            return;
        }
        let shift = pantul_ios::hid::needs_shift(ev.key);
        self.send(Input::KeyTap { usage, shift });
    }
}

/// Hands the iOS RTP stream to the video stage (HEVC decode, same stage as
/// Android), wiring input when the device supports it.
fn attach_ios_stage(
    mirror: &MirrorWindow,
    stop: &Arc<AtomicBool>,
    datagrams: std::sync::mpsc::Receiver<Vec<u8>>,
    hid: Option<Arc<IosInput>>,
) -> Result<
    (
        Box<dyn pantul_video::VideoView>,
        Arc<pantul_video::FrameTap>,
    ),
    String,
> {
    let window = native_window(mirror)?;
    let source = pantul_ios::live::frame_source(datagrams, stop.clone());
    let mut view = pantul_video::create_view(window, pantul_video::StageInsets::default())?;
    // The stage owns the decode loop, so it is the only place that knows the
    // real picture size. A tap publishes the frame it presents, which is what
    // lets the window take the right shape and drop the "waiting" overlay.
    let tap = pantul_video::FrameTap::new();
    tap.set_enabled(true);
    view.set_frame_tap(tap.clone());

    // Control is attached only when the device gave us the HID service. On
    // iOS 17–26 there is no `dtuhidd`, so the stage stays read-only rather
    // than swallowing taps silently.
    if let Some(input) = hid {
        {
            let input = input.clone();
            view.on_pointer(Box::new(move |ev| input.on_pointer(ev)));
        }
        view.on_key(Box::new(move |ev| input.on_key(ev)));
    }

    view.start(Box::new(source));
    mirror.set_status_text(tr(Key::StatusWaitingFirstFrame).into());
    Ok((view, tap))
}

/// Watches an iOS mirror: sizes the window from the first decoded frame, and
/// tears the tunnel down when its window goes away.
fn spawn_ios_liveness(
    id: u64,
    window: Weak<MirrorWindow>,
    panel: Weak<ControlPanel>,
    stop: Arc<AtomicBool>,
    tap: Arc<pantul_video::FrameTap>,
) {
    let mut finished = false;
    let timer = Box::leak(Box::new(Timer::default()));
    timer.start(TimerMode::Repeated, Duration::from_millis(500), move || {
        if finished {
            return;
        }
        // The stage publishes the size of the picture it is presenting. Until
        // it does, the mirror shows "waiting for the first frame"; without
        // this the overlay would stay up over a perfectly good stream, because
        // `capture-width` is what hides it.
        if let Some(w) = window.upgrade() {
            if let Some((cw, ch)) = tap.latest_size() {
                if w.get_capture_width() != cw as i32 || w.get_capture_height() != ch as i32 {
                    w.set_capture_width(cw as i32);
                    w.set_capture_height(ch as i32);
                    if let Some(p) = panel.upgrade() {
                        p.set_info_stream(format!("{cw}×{ch}").into());
                        size_mirror_to_capture(id, &w, &p, cw, ch);
                    }
                }
            }
        }
        if !stop.load(Relaxed) {
            return;
        }
        finished = true;
        // Only this mirror goes away; another device may still be streaming.
        if let Ok(mut guards) = MIRRORS.lock() {
            guards.retain(|m| m.id != id);
        }
        if IOS_SESSION.lock().map(|s| s.is_some()).unwrap_or(false) {
            *IOS_SESSION.lock().unwrap() = None;
            *IOS_LABEL.lock().unwrap() = None;
            stop_all_ios_auto_shot();
        }
        show_launcher_if_idle();
        if let Some(w) = window.upgrade() {
            w.hide().ok();
        }
        if let Some(p) = panel.upgrade() {
            p.hide().ok();
        }
    });
}

/// Starts the AirPlay receiver: a mirror window that appears in the iPhone's
/// Screen Mirroring menu under the configured receiver name.
pub fn start_airplay(ui: &AppWindow) -> Result<(), String> {
    if AIRPLAY_RUNNING.swap(true, std::sync::atomic::Ordering::Relaxed) {
        return Err(tr(Key::StatusAirplayRunning).into());
    }
    let settings = pantul_core::settings::load();
    let receiver_name = settings.effective_airplay_name();
    let (mirror, panel) = open_mirror_window_with(&receiver_name, Capabilities::receive_only())?;
    panel.set_has_audio(false);
    panel.set_info_device(receiver_name.clone().into());
    panel.set_info_stream("AirPlay".into());
    *AIRPLAY_PANEL.lock().unwrap() = Some(panel.as_weak());
    let airplay_rail_shown = Arc::new(AtomicBool::new(true));
    let airplay_fullscreen = Arc::new(AtomicBool::new(false));
    watch_window_rail(
        mirror.as_weak(),
        panel.as_weak(),
        airplay_rail_shown.clone(),
        airplay_fullscreen,
    );
    let airplay_panel_weak = panel.as_weak();
    panel.on_toolbar_action(move |name| {
        airplay_action(&name, &airplay_panel_weak, &airplay_rail_shown)
    });
    mirror.set_status_text(tr(Key::StatusWaitingAirplay).into());
    if settings.hide_launcher_on_connect {
        ui.hide().ok();
    } else {
        refresh_launcher(ui);
    }

    *AIRPLAY_WINDOW.lock().unwrap() = Some(mirror.as_weak());
    let bridge = std::sync::Arc::new(pantul_airplay::FrameBridge::default());
    let stop = std::sync::Arc::new(AtomicBool::new(false));
    *AIRPLAY_STOP.lock().unwrap() = Some(stop.clone());

    {
        let bridge = bridge.clone();
        let stop = stop.clone();
        let receiver_name = receiver_name.clone();
        std::thread::Builder::new()
            .name("airplay".into())
            .spawn(move || {
                log::info!("airplay: advertising as {receiver_name}");
                match pantul_airplay::run_receiver(&receiver_name, bridge, stop) {
                    Ok(()) => log::info!("airplay: receiver stopped"),
                    Err(e) => log::warn!("airplay: {e}"),
                }
                AIRPLAY_RUNNING.store(false, std::sync::atomic::Ordering::Relaxed);
            })
            .map_err(|e| format!("airplay thread: {e}"))?;
    }

    // The stage needs the window's native handle, one pass after show().
    let mirror_weak = mirror.as_weak();
    let panel_weak = panel.as_weak();
    // FnMut closure: take the bridge out exactly once.
    let pending = Arc::new(Mutex::new(Some(bridge)));
    let timer = Box::leak(Box::new(Timer::default()));
    timer.start(
        TimerMode::SingleShot,
        Duration::from_millis(150),
        move || {
            let Some(mirror) = mirror_weak.upgrade() else {
                return;
            };
            let Some(bridge) = pending.lock().unwrap().take() else {
                return;
            };
            let source = pantul_airplay::AirPlaySource::new(bridge.clone());
            let bridge_for_watch = bridge;
            let window = match native_window(&mirror) {
                Ok(w) => w,
                Err(e) => {
                    mirror.set_status_text(e.into());
                    return;
                }
            };
            match pantul_video::create_view(window, pantul_video::StageInsets::default()) {
                Ok(mut view) => {
                    // Same hand-off as Android: the stage publishes each frame
                    // it presents, so a screenshot costs a copy, not a decode.
                    let tap = pantul_video::FrameTap::new();
                    view.set_frame_tap(tap.clone());
                    *AIRPLAY_TAP.lock().unwrap() = Some(tap);
                    view.start(Box::new(source));
                }
                Err(e) => {
                    mirror.set_status_text(e.into());
                    return;
                }
            }
            mirror.set_status_text(tr(Key::StatusWaitingFirstFrame).into());
            if let Some(p) = panel_weak.upgrade() {
                spawn_airplay_liveness(mirror.as_weak(), p.as_weak(), bridge_for_watch);
            }
        },
    );
    Ok(())
}

/// The running auto-screenshot worker plus its off switch.
struct AutoShotTask {
    stop: Arc<AtomicBool>,
    tap: Arc<pantul_video::FrameTap>,
}

/// One worker per live session, keyed by the session's pointer.
static AUTO_SHOT: Mutex<Vec<(u64, AutoShotTask)>> = Mutex::new(Vec::new());

/// The iPhone's display name, used for the capture folder.
static IOS_LABEL: Mutex<Option<String>> = Mutex::new(None);

/// The iPhone auto-screenshot workers, one per mirror.
///
/// Separate from `AUTO_SHOT` because the source is periodic screen captures,
/// not a frame tap — but keyed the same way, so two iPhones do not overwrite
/// each other.
static IOS_AUTO_SHOT: Mutex<Vec<(u64, IosAutoShotTask)>> = Mutex::new(Vec::new());

struct IosAutoShotTask {
    stop: Arc<AtomicBool>,
}

/// Starts or stops auto-screenshots for `active`.
///
/// The worker polls the stage's frame tap (which only copies while enabled),
/// downsamples it, and writes a PNG when the picture actually changed. Encoding
/// runs on the worker thread, never on the decode or UI thread.
fn toggle_auto_shot(active: &ActiveMirror) {
    // An iPhone has no frame tap: its screens are captured over CoreDevice
    // instead, so it gets its own worker.
    if let Some(udid) = active.ios_udid() {
        toggle_ios_auto_shot(active, &udid);
        return;
    }
    let Some(session) = active.android().cloned() else {
        return;
    };
    let key = active.id;
    let mut guard = AUTO_SHOT.lock().unwrap();

    if let Some(at) = guard.iter().position(|(k, _)| *k == key) {
        let (_, task) = guard.remove(at);
        task.stop.store(true, Relaxed);
        task.tap.set_enabled(false);
        drop(guard);
        announce(active, tr(Key::StatusAutoShotStopped));
        set_auto_shot_flag(active, false);
        return;
    }

    // A folder must be chosen first: that is the user's explicit condition.
    let Some(root) = media_dir() else {
        log::info!("auto-shot: refused, no output folder chosen");
        announce(active, tr(Key::StatusNeedOutputDir));
        return;
    };

    let tap = session.lock().unwrap().frame_tap();
    tap.set_enabled(true);

    let dir = pantul_rec::session_dir(&root, &active.label(), chrono::Local::now());
    if let Err(e) = std::fs::create_dir_all(&dir) {
        tap.set_enabled(false);
        announce(active, &format!("{}{e}", tr(Key::StatusAutoShotFailed)));
        return;
    }
    let config = autoshot_config_from_settings(&pantul_core::settings::load());
    let stop = Arc::new(AtomicBool::new(false));
    {
        let worker_stop = stop.clone();
        let worker_tap = tap.clone();
        let worker_dir = dir.clone();
        std::thread::Builder::new()
            .name("auto-shot".into())
            .spawn(move || {
                let written =
                    pantul_rec::autoshot::run(worker_tap, worker_stop, worker_dir, config);
                log::info!("auto-shot: stopped after {written} file(s)");
            })
            .ok();
    }
    log::info!("auto-shot: capturing screen changes into {}", dir.display());
    guard.push((key, AutoShotTask { stop, tap }));
    drop(guard);
    announce(
        active,
        &format!("{}{}", tr(Key::StatusAutoShotOn), dir.display()),
    );
    set_auto_shot_flag(active, true);
}

/// AirPlay's rail: the source is receive-only, so only the window controls
/// remain — close, and fullscreen.
fn airplay_action(name: &str, panel: &Weak<ControlPanel>, rail_shown: &Arc<AtomicBool>) {
    let Some(mirror) = AIRPLAY_WINDOW.lock().unwrap().clone() else {
        return;
    };
    let Some(window) = mirror.upgrade() else {
        return;
    };
    match name {
        "full" => {
            if toggle_fullscreen_plain(&window) {
                rail_shown.store(false, Relaxed);
                if let Some(p) = panel.upgrade() {
                    p.hide().ok();
                }
            }
        }
        "autosize" => {
            window.window().with_winit_window(|w| {
                w.set_fullscreen(None);
                w.set_maximized(false);
            });
            if let Some(p) = panel.upgrade() {
                let dims = AIRPLAY_TAP
                    .lock()
                    .unwrap()
                    .as_ref()
                    .and_then(|tap| tap.latest_size());
                if let Some((cw, ch)) = dims {
                    window.set_capture_width(cw as i32);
                    window.set_capture_height(ch as i32);
                    size_window_to_capture_in_slot(&window, &p, cw, ch, 0, 1);
                }
            }
        }
        "close" => {
            stop_airplay_auto_shot();
            if let Some(stop) = AIRPLAY_STOP.lock().unwrap().take() {
                stop.store(true, std::sync::atomic::Ordering::Relaxed);
            }
            AIRPLAY_RUNNING.store(false, Relaxed);
            show_launcher_if_idle();
            window.hide().ok();
            if let Some(p) = panel.upgrade() {
                p.hide().ok();
            }
        }
        "shot" | "auto-shot" if !pantul_core::settings::load().has_output_dir() => {
            window.set_status_text(tr(Key::StatusNeedOutputDir).into());
            if let Some(launcher) = launcher_window() {
                crate::prefs::show(&launcher);
                let _ = launcher.show();
            }
        }
        "shot" => take_airplay_screenshot(&window),
        "auto-shot" => toggle_airplay_auto_shot(&window),
        other => log::info!("airplay: {other} does not apply to a receive-only source"),
    }
}

/// Saves the frame the AirPlay stage is showing right now.
fn take_airplay_screenshot(window: &MirrorWindow) {
    let Some(dir) = media_dir() else {
        return;
    };
    let Some(frame) = AIRPLAY_TAP
        .lock()
        .unwrap()
        .as_ref()
        .and_then(|tap| tap.latest())
        .map(|(frame, _)| frame)
    else {
        window.set_status_text(tr(Key::StatusScreenshotFailed).into());
        return;
    };
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_millis())
        .unwrap_or(0);
    let path = pantul_rec::default_png_name(&dir, now);
    match pantul_rec::save_png(&frame.bgra, frame.width, frame.height, &path) {
        Ok(()) => {
            log::info!("airplay screenshot: saved {}", path.display());
            window.set_status_text(
                format!("{}{}", tr(Key::StatusScreenshotSaved), file_label(&path)).into(),
            );
        }
        Err(e) => window.set_status_text(format!("{}{e}", tr(Key::StatusScreenshotFailed)).into()),
    }
}

/// Starts or stops screen-change capture for the AirPlay mirror.
///
/// Same worker as Android: the frames come from our own stage, so the cheap
/// path is reused instead of a second capture mechanism.
fn toggle_airplay_auto_shot(window: &MirrorWindow) {
    if let Some(task) = AIRPLAY_AUTO_SHOT.lock().unwrap().take() {
        task.stop.store(true, Relaxed);
        task.tap.set_enabled(false);
        window.set_status_text(tr(Key::StatusAutoShotStopped).into());
        return;
    }
    let Some(root) = media_dir() else {
        window.set_status_text(tr(Key::StatusNeedOutputDir).into());
        return;
    };
    let Some(tap) = AIRPLAY_TAP.lock().unwrap().clone() else {
        window.set_status_text(tr(Key::StatusAutoShotFailed).into());
        return;
    };
    let dir = pantul_rec::session_dir(&root, "AirPlay", chrono::Local::now());
    if let Err(e) = std::fs::create_dir_all(&dir) {
        window.set_status_text(format!("{}{e}", tr(Key::StatusAutoShotFailed)).into());
        return;
    }
    let config = autoshot_config_from_settings(&pantul_core::settings::load());
    tap.set_enabled(true);
    let stop = Arc::new(AtomicBool::new(false));
    {
        let stop = stop.clone();
        let worker_tap = tap.clone();
        let worker_dir = dir.clone();
        std::thread::Builder::new()
            .name("airplay-auto-shot".into())
            .spawn(move || {
                let written = pantul_rec::autoshot::run(worker_tap, stop, worker_dir, config);
                log::info!("airplay auto-shot: stopped after {written} file(s)");
            })
            .ok();
    }
    *AIRPLAY_AUTO_SHOT.lock().unwrap() = Some(AutoShotTask { stop, tap });
    log::info!(
        "airplay auto-shot: watching screen changes into {}",
        dir.display()
    );
    window.set_status_text(format!("{}{}", tr(Key::StatusAutoShotOn), dir.display()).into());
}

/// Ends the AirPlay capture worker, e.g. when the cast stops.
fn stop_airplay_auto_shot() {
    if let Some(task) = AIRPLAY_AUTO_SHOT.lock().unwrap().take() {
        task.stop.store(true, Relaxed);
        task.tap.set_enabled(false);
    }
}

/// Fullscreen toggle for a window that has no ActiveMirror (AirPlay); returns
/// `true` when entering fullscreen.
fn toggle_fullscreen_plain(window: &MirrorWindow) -> bool {
    let mut entering = false;
    window.window().with_winit_window(|w| {
        use slint::winit_030::winit::window::Fullscreen;
        let full = w.fullscreen().is_some();
        entering = !full;
        w.set_fullscreen(if full {
            None
        } else {
            Some(Fullscreen::Borderless(None))
        });
    });
    if entering {
        lock_aspect_ratio(window, 0.0, 0.0);
    }
    entering
}

/// Stops the receiver when its window closes.
fn spawn_airplay_liveness(
    window: Weak<MirrorWindow>,
    panel: Weak<ControlPanel>,
    bridge: std::sync::Arc<pantul_airplay::FrameBridge>,
) {
    let mut finished = false;
    let timer = Box::leak(Box::new(Timer::default()));
    timer.start(TimerMode::Repeated, Duration::from_millis(250), move || {
        if finished {
            return;
        }
        let Some(w) = window.upgrade() else { return };
        let visible = w.window().is_visible();
        let ended = bridge.is_closed();
        match airplay_window_action(visible, ended) {
            AirplayAction::Nothing => return,
            AirplayAction::EndCast => {
                // The phone stopped casting. The crate has already called
                // `close()`, so the picture on screen is a frozen last frame:
                // hide the window instead of leaving it stuck forever.
                log::info!("airplay: cast ended by the device");
                stop_airplay_auto_shot();
            }
            AirplayAction::WindowClosed => {
                stop_airplay_auto_shot();
            }
        }
        finished = true;
        // The tap belongs to a stage that is going away.
        *AIRPLAY_TAP.lock().unwrap() = None;
        if let Some(stop) = AIRPLAY_STOP.lock().unwrap().take() {
            stop.store(true, std::sync::atomic::Ordering::Relaxed);
        }
        AIRPLAY_RUNNING.store(false, Relaxed);
        show_launcher_if_idle();
        w.hide().ok();
        if let Some(p) = panel.upgrade() {
            p.hide().ok();
        }
    });
}

/// What the AirPlay window should do on each liveness tick.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum AirplayAction {
    /// The window is open and the cast is still running.
    Nothing,
    /// The phone stopped casting: hide the frozen picture.
    EndCast,
    /// The user closed the window themselves.
    WindowClosed,
}

pub(crate) fn airplay_window_action(visible: bool, cast_ended: bool) -> AirplayAction {
    match (visible, cast_ended) {
        (false, _) => AirplayAction::WindowClosed,
        (true, true) => AirplayAction::EndCast,
        (true, false) => AirplayAction::Nothing,
    }
}

/// Plays a recorded wire file through the real decode + render + sound path.
/// Starts one fixture window without touching the launcher's visibility, so
/// several can be started in one run.
pub fn start_fixture_at(_ui: &AppWindow, path: &Path) -> Result<(), String> {
    start_fixture(path)
}

fn start_fixture(path: &Path) -> Result<(), String> {
    let mirror_id = next_mirror_id();
    let (mirror, panel) = open_mirror_window_bound(mirror_id, "Fixture", Capabilities::android())?;
    let audio_path = path.with_extension("pcm");

    // Same deferred start as the device path (window registration).
    let mirror_weak = mirror.as_weak();
    let path = path.to_path_buf();
    let timer = Box::leak(Box::new(Timer::default()));
    timer.start(
        TimerMode::SingleShot,
        Duration::from_millis(100),
        move || {
            let Some(mirror) = mirror_weak.upgrade() else {
                return;
            };
            let Ok(window) = native_window(&mirror) else {
                log::warn!("fixture: no window handle for the stage");
                close_mirror_window(&mirror, &panel);
                return;
            };
            let Ok(source) = pantul_android::fixture::FixtureSource::load(&path) else {
                close_mirror_window(&mirror, &panel);
                return;
            };
            match AndroidSession::start_fixture(Box::new(source), window, &audio_path) {
                Ok(session) => {
                    let session = Arc::new(Mutex::new(session));
                    register_mirror(mirror_id, session, mirror.as_weak(), panel.as_weak());
                }
                Err(e) => {
                    log::warn!("fixture: {e}");
                    close_mirror_window(&mirror, &panel);
                }
            }
        },
    );
    Ok(())
}

/// Fits the mirror window to the device's aspect ratio (the video area is
/// the window minus the control column and the navigation row).
/// The monitor's logical size (None when the window has no monitor yet).
fn screen_size(mirror: &MirrorWindow) -> Option<(f32, f32)> {
    let mut screen = None;
    mirror.window().with_winit_window(|w| {
        if let Some(monitor) = w.current_monitor() {
            let size = monitor.size();
            let scale = monitor.scale_factor() as f32;
            screen = Some((size.width as f32 / scale, size.height as f32 / scale));
        }
    });
    screen
}

/// Builds `AutoShotConfig` from the user's saved Capture preferences.
fn autoshot_config_from_settings(s: &Settings) -> pantul_rec::AutoShotConfig {
    let base = pantul_rec::AutoShotConfig::default();
    pantul_rec::AutoShotConfig {
        threshold: s.autoshot_luma_threshold(),
        cooldown: Duration::from_millis(s.autoshot_cooldown_ms.max(200)),
        settle: Duration::from_millis(s.autoshot_settle_ms.max(100)),
        ..base
    }
}

/// Builds iOS `PollConfig` from the user's saved Capture preferences.
fn ios_poll_config_from_settings(s: &Settings) -> pantul_ios::autoshot::PollConfig {
    let base = pantul_ios::autoshot::PollConfig::default();
    pantul_ios::autoshot::PollConfig {
        change_ratio: s.autoshot_ios_ratio(),
        cooldown: Duration::from_millis(s.autoshot_cooldown_ms.max(300)),
        settle: Duration::from_millis(s.autoshot_settle_ms.max(150)),
        ..base
    }
}

/// Computes the logical `(width, height)` that fits a `w x h` device stream
/// without letterboxing inside `1 / slot_count` of `screen` using default
/// 720 px scale and full rail width.
#[cfg(test)]
fn compute_capture_window_size(
    w: u32,
    h: u32,
    screen: Option<(f32, f32)>,
    slot_count: usize,
) -> Option<(f32, f32)> {
    compute_capture_window_size_with(w, h, screen, slot_count, 720, false)
}

fn compute_capture_window_size_with(
    w: u32,
    h: u32,
    screen: Option<(f32, f32)>,
    slot_count: usize,
    max_dim: u32,
    compact_rail: bool,
) -> Option<(f32, f32)> {
    use crate::chrome::{panel_width, PANEL_GAP};
    if w == 0 || h == 0 {
        return None;
    }
    let rail_w = panel_width(compact_rail);
    let mut scale = if max_dim == 0 {
        1.0
    } else {
        max_dim as f32 / w.max(h) as f32
    };
    if let Some((screen_w, screen_h)) = screen {
        let slots = slot_count.max(1) as f32;
        let slot_w = screen_w / slots;
        let room_h = (screen_h - 80.0).max(240.0);
        let room_w = (slot_w - PANEL_GAP - rail_w - 48.0).max(160.0);
        if max_dim == 0 {
            scale = (room_h / h as f32).min(room_w / w as f32);
        } else {
            if h as f32 * scale > room_h {
                scale = room_h / h as f32;
            }
            if w as f32 * scale > room_w {
                scale = room_w / w as f32;
            }
        }
    }
    Some((
        (w as f32 * scale).round().max(1.0),
        (h as f32 * scale).round().max(1.0),
    ))
}

/// Computes the logical `(x, y)` origin for a mirror window in `slot_index` of
/// `slot_count` equal horizontal divisions of `screen`.
#[cfg(test)]
fn slot_pair_origin(
    slot_index: usize,
    slot_count: usize,
    video_w: f32,
    video_h: f32,
    screen: (f32, f32),
) -> (f32, f32) {
    slot_pair_origin_with(slot_index, slot_count, video_w, video_h, screen, false)
}

fn slot_pair_origin_with(
    slot_index: usize,
    slot_count: usize,
    video_w: f32,
    video_h: f32,
    screen: (f32, f32),
    compact_rail: bool,
) -> (f32, f32) {
    use crate::chrome::{panel_width, PANEL_GAP};
    let (screen_w, screen_h) = screen;
    let count = slot_count.max(1);
    let index = slot_index.min(count - 1);
    let total_w = video_w + PANEL_GAP + panel_width(compact_rail);
    let center_x = screen_w * (index as f32 + 0.5) / count as f32;
    let max_x = (screen_w - total_w - 12.0).max(0.0);
    let x = (center_x - total_w / 2.0).clamp(12.0_f32.min(max_x), max_x);
    let y = ((screen_h - video_h) / 2.0).max(0.0);
    (x.round(), y.round())
}

/// Returns `(slot_index, slot_count)` for `id` within the live mirror list.
fn mirror_slot(ids: &[u64], id: u64) -> (usize, usize) {
    let count = ids.len().max(1);
    let index = ids.iter().position(|&x| x == id).unwrap_or(0);
    (index, count)
}

fn current_mirror_slot(id: u64) -> (usize, usize) {
    let ids: Vec<u64> = MIRRORS.lock().unwrap().iter().map(|m| m.id).collect();
    mirror_slot(&ids, id)
}

fn size_mirror_to_capture(id: u64, mirror: &MirrorWindow, panel: &ControlPanel, w: u32, h: u32) {
    let (slot_index, slot_count) = current_mirror_slot(id);
    size_window_to_capture_in_slot(mirror, panel, w, h, slot_index, slot_count);
}

fn size_window_to_capture_in_slot(
    mirror: &MirrorWindow,
    panel: &ControlPanel,
    w: u32,
    h: u32,
    slot_index: usize,
    slot_count: usize,
) {
    let settings = pantul_core::settings::load();
    let Some((video_w, video_h)) = compute_capture_window_size_with(
        w,
        h,
        screen_size(mirror),
        slot_count,
        settings.window_max_dim,
        settings.compact_rail,
    ) else {
        return;
    };
    lock_aspect_ratio(mirror, 0.0, 0.0);
    mirror
        .window()
        .set_size(slint::LogicalSize::new(video_w, video_h));
    lock_aspect_ratio(mirror, video_w, video_h);
    layout_pair_in_slot(mirror, panel, video_w, video_h, slot_index, slot_count);
}

/// Places the mirror and its rail inside `slot_index` of `slot_count` using the
/// target dimensions directly (the window manager may not have applied a fresh
/// `set_size` yet).
fn layout_pair_in_slot(
    mirror: &MirrorWindow,
    panel: &ControlPanel,
    video_w: f32,
    video_h: f32,
    slot_index: usize,
    slot_count: usize,
) {
    use crate::chrome::PANEL_GAP;
    let Some(screen) = screen_size(mirror) else {
        return;
    };
    let compact = panel.get_compact();
    let (x, y) = slot_pair_origin_with(slot_index, slot_count, video_w, video_h, screen, compact);
    mirror
        .window()
        .set_position(slint::LogicalPosition::new(x, y));
    let panel_h = panel.window().size().height as f32 / mirror.window().scale_factor();
    panel.window().set_position(slint::LogicalPosition::new(
        x + video_w + PANEL_GAP,
        y + ((video_h - panel_h) / 2.0).max(0.0),
    ));
}

/// Repositions all open mirrors into balanced side-by-side slots (e.g. 25% and
/// 75% when an Android phone and an iPhone are both open).
fn arrange_live_mirrors() {
    let mirrors: Vec<ActiveMirror> = MIRRORS.lock().unwrap().clone();
    let count = mirrors.len();
    if count == 0 {
        return;
    }
    for (slot_index, m) in mirrors.iter().enumerate() {
        let (Some(w), Some(p)) = (m.window.upgrade(), m.panel.upgrade()) else {
            continue;
        };
        let mut skip = false;
        w.window().with_winit_window(|win| {
            skip = win.fullscreen().is_some() || win.is_minimized().unwrap_or(false);
        });
        if skip {
            continue;
        }
        if let Some((cw, ch)) = m.capture_dimensions(&w) {
            size_window_to_capture_in_slot(&w, &p, cw, ch, slot_index, count);
        } else {
            let scale = w.window().scale_factor();
            let size = w.window().size();
            let vw = (size.width as f32 / scale).max(320.0);
            let vh = (size.height as f32 / scale).max(480.0);
            layout_pair_in_slot(&w, &p, vw, vh, slot_index, count);
        }
    }
}

/// Resets `active` back to its device's native screen proportions and slot.
fn autosize_mirror(active: &ActiveMirror) {
    let (Some(window), Some(panel)) = (active.window.upgrade(), active.panel.upgrade()) else {
        return;
    };
    window.window().with_winit_window(|w| {
        w.set_fullscreen(None);
        w.set_maximized(false);
    });
    active.in_fullscreen.store(false, Relaxed);
    if let Some((cw, ch)) = active.capture_dimensions(&window) {
        window.set_capture_width(cw as i32);
        window.set_capture_height(ch as i32);
        size_mirror_to_capture(active.id, &window, &panel, cw, ch);
    }
    active.rail_shown.store(true, Relaxed);
    panel.show().ok();
    crate::attach::attach(&panel, &window);
    place_panel(&window, &panel);
}

/// Parks the floating control panel beside the mirror window (right side,
/// vertically centred), clamped to the monitor so maximizing or animating out
/// of fullscreen never strands the buttons off-screen.
fn place_panel(mirror: &MirrorWindow, panel: &ControlPanel) {
    let size = mirror.window().size();
    let pos = mirror.window().position();
    if size.width == 0 || size.height == 0 || pos.x <= -10_000 || pos.y <= -10_000 {
        return;
    }
    let scale = mirror.window().scale_factor();
    let gap = (crate::chrome::PANEL_GAP * scale).round() as i32;
    let fallback_w = (crate::chrome::panel_width(panel.get_compact()) * scale).round() as u32;
    let panel_size = panel.window().size();
    let panel_w = panel_size.width.max(fallback_w) as i32;
    let panel_h = panel_size.height as i32;

    let mut monitor_rect: Option<(i32, i32, u32, u32)> = None;
    mirror.window().with_winit_window(|w| {
        if let Some(m) = w.current_monitor() {
            let mp = m.position();
            let ms = m.size();
            monitor_rect = Some((mp.x, mp.y, ms.width, ms.height));
        }
    });

    let (x, y) = park_panel_position(
        (pos.x, pos.y, size.width, size.height),
        (panel_w, panel_h),
        gap,
        monitor_rect,
    );
    panel
        .window()
        .set_position(slint::PhysicalPosition::new(x, y));
}

/// Computes the physical `(x, y)` for the control rail next to `mirror_rect`.
///
/// Prefers the right side; falls back to the left side when the mirror sits
/// against the right edge of the display, and clamps inside `monitor` when the
/// window spans the full width (maximized or mid-transition out of fullscreen).
fn park_panel_position(
    mirror_rect: (i32, i32, u32, u32),
    panel_size: (i32, i32),
    gap: i32,
    monitor: Option<(i32, i32, u32, u32)>,
) -> (i32, i32) {
    let (mx, my, mw, mh) = mirror_rect;
    let (pw, ph) = panel_size;
    let mut x = mx + mw as i32 + gap;
    let mut y = my + (mh as i32 - ph) / 2;

    if let Some((mon_x, mon_y, mon_w, mon_h)) = monitor {
        let mon_right = mon_x + mon_w as i32;
        let mon_bottom = mon_y + mon_h as i32;
        if x + pw > mon_right {
            let left_x = mx - gap - pw;
            if left_x >= mon_x {
                x = left_x;
            } else {
                x = (mon_right - pw - gap).max(mon_x);
            }
        }
        x = x.max(mon_x);
        y = y.clamp(mon_y, (mon_bottom - ph).max(mon_y));
    }
    (x, y)
}

/// Keeps the window's aspect at the picture's aspect (macOS): the user can
/// still resize, but not distort — no black bands ever appear.
#[cfg(target_os = "macos")]
fn lock_aspect_ratio(ui: &MirrorWindow, w: f32, h: f32) {
    ui.window().with_winit_window(|win| {
        use objc2::msg_send;
        use objc2::runtime::AnyObject;
        use raw_window_handle::{HasWindowHandle, RawWindowHandle};
        let Ok(handle) = win.window_handle() else {
            return;
        };
        let RawWindowHandle::AppKit(h_) = handle.as_raw() else {
            return;
        };
        // SAFETY: the NSView comes from winit's live handle on the main
        // thread; its window is queried through the standard accessor, and
        // contentAspectRatio is a plain setter on the NSWindow.
        unsafe {
            let ns_view = h_.ns_view.as_ptr() as *mut AnyObject;
            if ns_view.is_null() {
                return;
            }
            let ns_window: *mut AnyObject = msg_send![ns_view, window];
            if ns_window.is_null() {
                return;
            }
            // A zero size clears the lock (AppKit treats it as "no constraint").
            let size = objc2_core_foundation::CGSize::new(w as f64, h as f64);
            let _: () = msg_send![ns_window, setContentAspectRatio: size];
        }
    });
}

#[cfg(not(target_os = "macos"))]
fn lock_aspect_ratio(_ui: &MirrorWindow, _w: f32, _h: f32) {
    // Windows: the stage follows the parent per frame; aspect locking lands
    // with the WM_SIZING hook in the platform crate.
}

/// Creates and shows a mirror window with its toolbar wired.
/// What a particular source can do, so the rail only offers working buttons.
#[derive(Clone, Copy)]
struct Capabilities {
    /// The device accepts touch/key/navigation input.
    device_control: bool,
    /// The controlled device is an iPhone/iPad, whose navigation is gestures
    /// rather than a three-button bar.
    ios: bool,
    /// A frame can be grabbed for screenshots.
    capture: bool,
    /// The device's bitstream can be remuxed into MP4 (Android only).
    record: bool,
    /// Text can be pushed to the device clipboard.
    clipboard: bool,
}

impl Capabilities {
    /// Android: scrcpy carries input, and recording works off its bitstream.
    fn android() -> Self {
        Self {
            device_control: true,
            ios: false,
            capture: true,
            record: true,
            clipboard: true,
        }
    }

    /// iOS 27+ over CoreDevice: mirror, screenshots, clipboard, and HID input.
    fn ios_core_device() -> Self {
        Self {
            // CoreDevice HID carries touch, keys and hardware buttons. The
            // device only accepts those while the display stream runs, which
            // is exactly when this capability applies.
            device_control: true,
            ios: true,
            capture: true,
            // iOS has no scrcpy session to remux.
            record: false,
            clipboard: true,
        }
    }

    /// AirPlay: input cannot be sent back, but the mirrored frames pass
    /// through our own stage, so screenshots work.
    fn receive_only() -> Self {
        Self {
            device_control: false,
            ios: false,
            capture: true,
            // No device bitstream here: the frames are decoded by our own stage.
            record: false,
            clipboard: false,
        }
    }
}

fn open_mirror_window_with(
    label: &str,
    capabilities: Capabilities,
) -> Result<(MirrorWindow, ControlPanel), String> {
    let id = next_mirror_id();
    open_mirror_window_bound(id, label, capabilities)
}

/// Fills the rail's visible labels from the saved language.
///
/// Each button carries its action in words beside the icon, so similar glyphs
/// (three circle-shaped buttons, three speaker-shaped ones) are told apart by
/// reading rather than by guessing. The same text is the accessible name.
fn set_rail_labels(panel: &ControlPanel) {
    panel.set_label_close(tr(Key::RailClose).into());
    panel.set_label_rotate(tr(Key::RailRotate).into());
    panel.set_label_full(tr(Key::RailFullscreen).into());
    panel.set_label_autosize(tr(Key::RailAutosize).into());
    panel.set_label_record(tr(Key::RailRecord).into());
    panel.set_label_shot(tr(Key::RailShot).into());
    panel.set_label_auto_shot(tr(Key::RailAutoShot).into());
    panel.set_label_clip(tr(Key::RailClipboard).into());
    panel.set_label_sound(tr(Key::RailSound).into());
    panel.set_label_muted(tr(Key::RailMuted).into());
    panel.set_label_notify(tr(Key::RailNotify).into());
    panel.set_label_vol_up(tr(Key::RailVolumeUp).into());
    panel.set_label_vol_down(tr(Key::RailVolumeDown).into());
    panel.set_label_power(tr(Key::RailPower).into());
    panel.set_label_back(tr(Key::RailBack).into());
    panel.set_label_home(tr(Key::RailHome).into());
    panel.set_label_recents(tr(Key::RailRecents).into());
}

/// Creates the mirror + rail pair whose buttons act on `id` only.
fn open_mirror_window_bound(
    id: u64,
    label: &str,
    capabilities: Capabilities,
) -> Result<(MirrorWindow, ControlPanel), String> {
    let settings = pantul_core::settings::load();
    let mirror = MirrorWindow::new().map_err(|e| format!("mirror window: {e}"))?;
    let panel = ControlPanel::new().map_err(|e| format!("control panel: {e}"))?;
    mirror.set_pin_on_top(settings.mirror_always_on_top);
    panel.global::<Theme>().set_mode(settings.theme_index());
    panel.set_device_control(capabilities.device_control);
    panel.set_ios(capabilities.ios);
    panel.set_capture(capabilities.capture);
    panel.set_record(capabilities.record);
    panel.set_clipboard(capabilities.clipboard);
    panel.set_output_dir_set(settings.has_output_dir());
    panel.set_show_info(settings.show_rail_info);
    panel.set_compact(settings.compact_rail);
    panel.set_info_device(label.into());
    set_rail_labels(&panel);
    panel.on_toolbar_action(move |name| mirror_action(id, &name));
    panel
        .show()
        .map_err(|e| format!("control panel show: {e}"))?;
    mirror.set_device_label(label.into());
    mirror.window().with_winit_window(|w| {
        w.set_title(&format!("Pantul — {label}"));
    });
    // The window's ✕ (title bar) stops the session like the panel's ✕ button.
    mirror.window().on_close_requested(move || {
        close_last(id);
        // close_last already hid the window; keep it hidden.
        slint::CloseRequestResponse::HideWindow
    });
    mirror.show().map_err(|e| format!("mirror show: {e}"))?;
    place_panel(&mirror, &panel);
    // Bind the column to the mirror at the OS level: it then follows moves
    // and miniaturizes with the mirror, with no polling and no lag. The
    // native windows only exist after one event-loop pass.
    let panel_weak = panel.as_weak();
    let mirror_weak = mirror.as_weak();
    let timer = Box::leak(Box::new(Timer::default()));
    timer.start(
        TimerMode::SingleShot,
        Duration::from_millis(150),
        move || {
            if let (Some(panel), Some(mirror)) = (panel_weak.upgrade(), mirror_weak.upgrade()) {
                crate::attach::attach(&panel, &mirror);

                place_panel(&mirror, &panel);
            }
            if let Some(active) = mirror_by_id(id).and_then(mirror_snapshot) {
                active.focus_stage();
            }
        },
    );
    Ok((mirror, panel))
}

/// Adds a mirror to the registry and starts watching it.
///
/// Several may be live at once — an Android phone and an iPhone side by side —
/// so nothing here assumes it is the only one.
fn register_source(
    id: u64,
    source: MirrorSource,
    window: Weak<MirrorWindow>,
    panel: Weak<ControlPanel>,
) {
    register_source_with_fullscreen(id, source, window, panel, Arc::new(AtomicBool::new(false)));
}

fn register_source_with_fullscreen(
    id: u64,
    source: MirrorSource,
    window: Weak<MirrorWindow>,
    panel: Weak<ControlPanel>,
    in_fullscreen: Arc<AtomicBool>,
) {
    let rail_shown = Arc::new(AtomicBool::new(true));
    if let MirrorSource::Android(session) = &source {
        let hook = exit_fullscreen_hook(id, in_fullscreen.clone());
        session.lock().unwrap().set_escape_override(hook);
    }
    let active = ActiveMirror {
        id,
        source,
        window: window.clone(),
        panel: panel.clone(),
        rail_shown: rail_shown.clone(),
        in_fullscreen: in_fullscreen.clone(),
    };
    MIRRORS.lock().unwrap().push(active.clone());
    arrange_live_mirrors();
    watch_window_rail(window, panel, rail_shown, in_fullscreen);
    // Verification hook (`PANTUL_AUTO_SHOT=1`) or user preference
    // (`auto_shot_on_connect`) arms screen-change capture on start.
    let settings = pantul_core::settings::load();
    if std::env::var("PANTUL_AUTO_SHOT").is_ok()
        || (settings.auto_shot_on_connect && settings.has_output_dir())
    {
        toggle_auto_shot(&active);
    }
}

/// Exits fullscreen when `Escape` is pressed while `in_fullscreen` is set.
fn exit_fullscreen_hook(
    id: u64,
    in_fullscreen: Arc<AtomicBool>,
) -> impl Fn() -> bool + Send + Sync + 'static {
    move || {
        if !in_fullscreen.swap(false, Relaxed) {
            return false;
        }
        let _ = slint::invoke_from_event_loop(move || {
            if let Some(active) = mirror_by_id(id).and_then(mirror_snapshot) {
                if let Some(w) = active.window.upgrade() {
                    w.window().with_winit_window(|win| {
                        win.set_fullscreen(None);
                    });
                }
            }
        });
        true
    }
}

/// Registers an Android mirror and starts its liveness watcher.
fn register_mirror(
    id: u64,
    session: Arc<Mutex<AndroidSession>>,
    window: Weak<MirrorWindow>,
    panel: Weak<ControlPanel>,
) {
    register_source(
        id,
        MirrorSource::Android(session.clone()),
        window.clone(),
        panel.clone(),
    );
    spawn_liveness_loop(id, session, window, panel);
}

/// Per-window toolbar actions.
fn mirror_action(id: u64, name: &str) {
    let Some(active) = mirror_by_id(id).and_then(mirror_snapshot) else {
        return;
    };
    if name == "close" {
        close_active(active);
        return;
    }
    let keep_mirror_focus = dispatch_mirror_action(&active, name);
    if keep_mirror_focus {
        active.focus_stage();
    }
}

/// Runs a non-close toolbar action; returns `true` when keyboard focus should
/// return to the mirror stage afterwards (every case except opening the
/// Preferences dialog).
fn dispatch_mirror_action(active: &ActiveMirror, name: &str) -> bool {
    if name == "full" {
        toggle_fullscreen(active);
        return true;
    }
    if name == "autosize" {
        autosize_mirror(active);
        return true;
    }
    if let Some(session) = active.android() {
        // Navigation + device keys go straight to the control socket.
        let keycode = match name {
            "back" => Some(pantul_android::control::keycode::BACK),
            "home" => Some(pantul_android::control::keycode::HOME),
            "recents" => Some(pantul_android::control::keycode::APP_SWITCH),
            "vol-up" => Some(pantul_android::control::keycode::VOLUME_UP),
            "vol-down" => Some(pantul_android::control::keycode::VOLUME_DOWN),
            "power" => Some(pantul_android::control::keycode::POWER),
            _ => None,
        };
        if let Some(kc) = keycode {
            session.lock().unwrap().press_keycode(kc);
            return true;
        }
        if name == "rotate" {
            session.lock().unwrap().rotate();
            return true;
        }
        if name == "notify" {
            session.lock().unwrap().expand_notifications();
            return true;
        }
    }
    // iOS navigation maps the three rail buttons onto CoreDevice HID gestures
    // and hardware button events (left-edge swipe for Back, Consumer Menu once
    // for Home, Consumer Menu twice for the app switcher).
    if active.ios().is_some() {
        use pantul_ios::hid::{button, Input};
        if let Some(input) = active.ios_hid() {
            let hid = input.controller();
            if let Some(gesture) = ios_nav_gesture(name) {
                hid.send(Input::Gesture { gesture });
                return true;
            }
            match name {
                // The side button: lock or wake, not a navigation key.
                "power" => {
                    hid.send(Input::Lock { down: true });
                    hid.send(Input::Lock { down: false });
                    return true;
                }
                "vol-up" | "vol-down" => {
                    let (page, code) = if name == "vol-up" {
                        button::VOLUME_UP
                    } else {
                        button::VOLUME_DOWN
                    };
                    hid.send(Input::Button {
                        page,
                        code,
                        down: true,
                    });
                    hid.send(Input::Button {
                        page,
                        code,
                        down: false,
                    });
                    return true;
                }
                // Rotation is a scrcpy command; iOS has none.
                "rotate" => {
                    log::info!("ios: rotate has no CoreDevice equivalent");
                    return true;
                }
                _ => {}
            }
        } else if matches!(
            name,
            "back" | "home" | "recents" | "power" | "vol-up" | "vol-down" | "rotate"
        ) {
            log::info!("ios: HID control is unavailable for action {name}");
            return true;
        }
    }
    if matches!(name, "record" | "shot" | "auto-shot")
        && !pantul_core::settings::load().has_output_dir()
    {
        // Refusing silently would look broken; take the user to the one
        // place that fixes it.
        announce(active, tr(Key::StatusNeedOutputDir));
        if let Some(launcher) = launcher_window() {
            crate::prefs::show(&launcher);
            let _ = launcher.show();
        }
        return false;
    }
    match name {
        "record" => toggle_recording(active),
        "shot" => take_screenshot(active),
        "auto-shot" => toggle_auto_shot(active),
        "clip" => push_clipboard(active),
        "sound" => toggle_sound(active),
        other => log::info!("mirror: unknown action {other}"),
    }
    true
}

fn toggle_sound(active: &ActiveMirror) {
    let Some(android) = active.android() else {
        return;
    };
    let next = android.lock().unwrap().toggle_muted();
    if let (Some(muted), Some(panel)) = (next, active.panel.upgrade()) {
        panel.set_muted(muted);
    }
}

/// Maps a rail navigation button name to its iOS HID navigation action.
fn ios_nav_gesture(name: &str) -> Option<pantul_ios::hid::Gesture> {
    use pantul_ios::hid::Gesture;
    match name {
        "back" => Some(Gesture::Back),
        "home" => Some(Gesture::Home),
        "recents" => Some(Gesture::AppSwitcher),
        _ => None,
    }
}

/// Copies the registry entry out so the lock is not held while acting on it.
fn mirror_snapshot(id: u64) -> Option<ActiveMirror> {
    let guards = MIRRORS.lock().unwrap();
    guards.iter().find(|m| m.id == id).cloned()
}

/// Saves recordings and screenshots where the user expects them.
/// The folder captures go into: the one the user chose in Preferences.
///
/// There is no fallback on purpose. Writing into the app's data dir instead
/// hid files where nobody would look, and this returns `None` so the caller
/// can tell the user to choose a folder rather than guess.
fn media_dir() -> Option<std::path::PathBuf> {
    pantul_core::settings::load().output_path()
}

fn toggle_recording(active: &ActiveMirror) {
    let Some(android) = active.android() else {
        // Remuxing the device bitstream needs a scrcpy session.
        log::info!("record: not available for this source");
        return;
    };
    let session = android.lock().unwrap();
    let Some(dir) = media_dir() else {
        log::info!("record: refused, no output folder chosen");
        announce(active, tr(Key::StatusNeedOutputDir));
        return;
    };
    if session.is_recording() {
        match session.stop_recording() {
            Ok(Some(path)) => {
                log::info!("record: saved {}", path.display());
                announce(
                    active,
                    &format!("{}{}", tr(Key::StatusRecordingSaved), file_label(&path)),
                );
            }
            Ok(None) => announce(active, tr(Key::StatusRecordingNothing)),
            Err(e) => announce(active, &format!("{}{e}", tr(Key::StatusRecordingFailed))),
        }
        set_recording_flag(active, false);
    } else if let Err(e) = session.start_recording(&dir) {
        announce(active, &format!("{}{e}", tr(Key::StatusRecordingFailed)));
    } else {
        announce(active, tr(Key::StatusRecordingStarted));
        set_recording_flag(active, true);
    }
}

/// The file name alone is enough in the UI; the full path goes to the log.
fn file_label(path: &std::path::Path) -> String {
    path.file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_else(|| path.display().to_string())
}

fn announce(active: &ActiveMirror, text: &str) {
    if let Some(w) = active.window.upgrade() {
        w.set_status_text(text.into());
    }
}

fn set_recording_flag(active: &ActiveMirror, on: bool) {
    if let Some(p) = active.panel.upgrade() {
        p.set_recording(on);
    }
}

fn set_auto_shot_flag(active: &ActiveMirror, on: bool) {
    if let Some(p) = active.panel.upgrade() {
        p.set_auto_shot(on);
    }
}

fn take_screenshot(active: &ActiveMirror) {
    let Some(dir) = media_dir() else {
        log::info!("screenshot: refused, no output folder chosen");
        announce(active, tr(Key::StatusNeedOutputDir));
        return;
    };
    // An iPhone captures over CoreDevice, not from a decoded frame. Use this
    // mirror's own UDID: a global would send the picture to whichever phone
    // connected last.
    if let Some(udid) = active.ios_udid() {
        match pantul_ios::pasteboard::screenshot_png(&udid) {
            Ok(png) => {
                let now = std::time::SystemTime::now()
                    .duration_since(std::time::UNIX_EPOCH)
                    .map(|d| d.as_millis())
                    .unwrap_or(0);
                let path = pantul_rec::default_png_name(&dir, now);
                match std::fs::write(&path, png) {
                    Ok(()) => {
                        log::info!("screenshot: saved {}", path.display());
                        announce(
                            active,
                            &format!("{}{}", tr(Key::StatusScreenshotSaved), file_label(&path)),
                        );
                    }
                    Err(e) => announce(active, &format!("{}{e}", tr(Key::StatusScreenshotFailed))),
                }
            }
            Err(e) => announce(active, &format!("{}{e}", tr(Key::StatusScreenshotFailed))),
        }
        return;
    }
    let Some(session) = active.android() else {
        return;
    };
    match session.lock().unwrap().screenshot(&dir) {
        Ok(path) => {
            log::info!("screenshot: saved {}", path.display());
            announce(
                active,
                &format!("{}{}", tr(Key::StatusScreenshotSaved), file_label(&path)),
            );
        }
        Err(e) => {
            log::warn!("screenshot: {e}");
            announce(active, &format!("{}{e}", tr(Key::StatusScreenshotFailed)));
        }
    }
}

/// Desktop → device clipboard (pasted on the device when the user pastes).
fn push_clipboard(active: &ActiveMirror) {
    let text = match pantul_clip::desktop_get_text() {
        Ok(t) => t,
        Err(e) => {
            log::warn!("clipboard: read failed: {e}");
            return;
        }
    };
    if text.is_empty() {
        return;
    }
    log::info!("clipboard: {} chars to device", text.chars().count());
    let paste = pantul_core::settings::load().paste_on_push;
    match &active.source {
        MirrorSource::Android(session) => {
            session.lock().unwrap().set_clipboard(&text, paste);
            announce(active, tr(Key::StatusClipboardCopied));
        }
        MirrorSource::Ios { session, .. } => {
            let udid = session.lock().unwrap().udid.clone();
            match pantul_ios::pasteboard::write_text(&udid, &text) {
                Ok(()) => announce(active, tr(Key::StatusClipboardCopied)),
                Err(e) => announce(active, &format!("{}{e}", tr(Key::StatusClipboardFailed))),
            }
        }
    }
}

fn close_active(active: ActiveMirror) {
    remove_mirror(&active);
    // Bring the launcher up *before* hiding the mirror windows so the user
    // lands directly back on the launcher and no window-count race occurs.
    show_launcher_if_idle();
    let _ = active.window.upgrade().map(|w| w.hide());
    let _ = active.panel.upgrade().map(|p| p.hide());
}

/// Which mirror a button belongs to.
///
/// Pure so the routing can be tested without a device: an id that is no longer
/// registered matches nothing, which is what stops a closed window's button from
/// reaching a live session.
fn route_mirror(live: &[u64], wanted: u64) -> Option<u64> {
    live.contains(&wanted).then_some(wanted)
}

/// True when the launcher should come back: nothing is mirroring any more.
fn launcher_should_show(live_mirrors: usize) -> bool {
    live_mirrors == 0
}

/// The mirror with this id, so a button acts on its own window only.
fn mirror_by_id(id: u64) -> Option<u64> {
    let ids: Vec<u64> = MIRRORS.lock().unwrap().iter().map(|m| m.id).collect();
    route_mirror(&ids, id)
}

fn remove_mirror(active: &ActiveMirror) {
    use pantul_core::Session;
    // Stop this mirror only: another device may still be streaming.
    match &active.source {
        MirrorSource::Android(session) => session.lock().unwrap().stop(),
        MirrorSource::Ios { session, view, .. } => {
            session.lock().unwrap().stop_flag().store(true, Relaxed);
            if let Ok(mut guard) = view.lock() {
                if let Some(mut v) = guard.take() {
                    v.stop();
                }
            }
        }
    }
    stop_auto_shot(active.id);
    stop_ios_auto_shot(active.id);
    if let Ok(mut guards) = MIRRORS.lock() {
        guards.retain(|m| m.id != active.id);
    }
}

/// Toggles borderless fullscreen on the mirror window.
fn toggle_fullscreen(active: &ActiveMirror) {
    let Some(window) = active.window.upgrade() else {
        return;
    };
    let rail = active.panel.upgrade();
    let mut entering = false;
    window.window().with_winit_window(|w| {
        use slint::winit_030::winit::window::Fullscreen;
        let full = w.fullscreen().is_some();
        entering = !full;
        if entering {
            // Clear the content-aspect lock before going fullscreen so AppKit
            // does not constrain the fullscreen frame; `watch_window_rail`
            // restores it when returning to windowed mode.
            w.set_fullscreen(Some(Fullscreen::Borderless(None)));
        } else {
            w.set_fullscreen(None);
        }
    });
    active.in_fullscreen.store(entering, Relaxed);
    if entering {
        lock_aspect_ratio(&window, 0.0, 0.0);
        active.rail_shown.store(false, Relaxed);
        if let Some(rail) = &rail {
            rail.hide().ok();
        }
    }
}

/// What the rail should do on each window-state tick.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum RailAction {
    Hide,
    ShowAndPark,
    Repark,
    Nothing,
}

/// Pure transition for the floating rail across fullscreen, minimize/restore,
/// and post-fullscreen / post-maximize geometry changes.
///
/// The rail should be visible iff the mirror is neither fullscreen nor
/// minimized. Leaving fullscreen via minimize keeps the rail hidden while in
/// the Dock/taskbar (avoiding Windows's `-32000, -32000` minimized coordinates)
/// and shows + re-attaches + parks it once restored; subsequent geometry steps
/// during macOS's exit-fullscreen animation trigger `Repark` so the buttons
/// settle next to the restored window instead of staying stranded off-screen.
pub(crate) fn rail_state_action(
    was_shown: bool,
    is_full: bool,
    is_minimized: bool,
    rect_changed: bool,
) -> RailAction {
    let want_shown = !is_full && !is_minimized;
    match (was_shown, want_shown) {
        (true, false) => RailAction::Hide,
        (false, true) => RailAction::ShowAndPark,
        (true, true) if rect_changed => RailAction::Repark,
        _ => RailAction::Nothing,
    }
}

/// Keeps the rail's visibility, child-window attachment, and position in sync
/// with fullscreen, minimize/restore, and resize transitions.
fn watch_window_rail(
    window: Weak<MirrorWindow>,
    rail: Weak<ControlPanel>,
    rail_shown: Arc<AtomicBool>,
    in_fullscreen: Arc<AtomicBool>,
) {
    let mut last_rect: Option<(i32, i32, u32, u32)> = None;
    let timer = Box::leak(Box::new(Timer::default()));
    timer.start(TimerMode::Repeated, Duration::from_millis(150), move || {
        let Some(w) = window.upgrade() else { return };
        let Some(rail) = rail.upgrade() else { return };
        let mut is_full = false;
        let mut is_minimized = false;
        w.window().with_winit_window(|win| {
            is_full = win.fullscreen().is_some();
            is_minimized = win.is_minimized().unwrap_or(false);
        });
        in_fullscreen.store(is_full, Relaxed);

        let pos = w.window().position();
        let size = w.window().size();
        let valid_rect = !is_full
            && !is_minimized
            && size.width > 0
            && size.height > 0
            && pos.x > -10_000
            && pos.y > -10_000;
        let current = valid_rect.then_some((pos.x, pos.y, size.width, size.height));
        let rect_changed = current.is_some() && current != last_rect;

        let was_shown = rail_shown.load(Relaxed);
        match rail_state_action(was_shown, is_full, is_minimized, rect_changed) {
            RailAction::Hide => {
                rail_shown.store(false, Relaxed);
                last_rect = None;
                rail.hide().ok();
            }
            RailAction::ShowAndPark => {
                rail_shown.store(true, Relaxed);
                last_rect = current;
                let cw = w.get_capture_width();
                let ch = w.get_capture_height();
                if cw > 0 && ch > 0 {
                    lock_aspect_ratio(&w, cw as f32, ch as f32);
                }
                rail.show().ok();
                // `rail.hide()` (`orderOut:` on macOS) detaches a child window
                // from its parent; re-attach so moves and miniaturize stay bound.
                crate::attach::attach(&rail, &w);
                place_panel(&w, &rail);
            }
            RailAction::Repark => {
                last_rect = current;
                crate::attach::attach(&rail, &w);
                place_panel(&w, &rail);
            }
            RailAction::Nothing => {}
        }
    });
}

/// Hides a mirror window without stopping anything (start-failure path).
fn close_mirror_window(mirror: &MirrorWindow, panel: &ControlPanel) {
    mirror.hide().ok();
    panel.hide().ok();
}

/// Watches a session; when the device goes away, closes its window and
/// shows the launcher again.
fn spawn_liveness_loop(
    id: u64,
    session: Arc<Mutex<AndroidSession>>,
    window: Weak<MirrorWindow>,
    panel: Weak<ControlPanel>,
) {
    let _ = id;
    let stopped = Arc::new(AtomicBool::new(false));
    let timer = Box::leak(Box::new(Timer::default()));
    let stopped2 = stopped.clone();
    timer.start(TimerMode::Repeated, Duration::from_millis(500), move || {
        if stopped2.load(Relaxed) {
            return;
        }
        let (live, capture, codec) = {
            let guard = session.lock().unwrap();
            (guard.is_live(), guard.capture_size(), guard.video_codec())
        };
        let Some(w) = window.upgrade() else { return };
        // Device → desktop clipboard: synced when enabled in Preferences.
        if let Some(text) = session.lock().unwrap().take_clipboard() {
            if !text.is_empty()
                && pantul_core::settings::load().clipboard_autosync
                && pantul_clip::desktop_set_text(&text).is_ok()
            {
                log::info!("clipboard: {} chars from device", text.chars().count());
            }
        }
        if !live {
            stopped2.store(true, Relaxed);
            stop_auto_shot(id);
            remove_mirror_by_session(&session);
            show_launcher_if_idle();
            w.hide().ok();
            if let Some(p) = panel.upgrade() {
                p.hide().ok();
            }
        } else if let Some((cw, ch)) = capture {
            if let Some(p) = panel.upgrade() {
                if w.get_capture_width() != cw as i32 || w.get_capture_height() != ch as i32 {
                    w.set_capture_width(cw as i32);
                    w.set_capture_height(ch as i32);
                    let codec_str = match codec {
                        pantul_video::Codec::H265 => "H.265",
                        pantul_video::Codec::H264 => "H.264",
                    };
                    p.set_info_stream(format!("{cw}×{ch} · {codec_str}").into());
                    size_mirror_to_capture(id, &w, &p, cw, ch);
                }
            }
        }
    });
}

/// Starts or stops screen-change capture for an iPhone.
///
/// The device refuses to stream video (see `docs/IOS.md`), but its screenshot
/// service still works, so changes are found by comparing small JPEG captures
/// and only the kept frames are written, at full quality.
fn toggle_ios_auto_shot(active: &ActiveMirror, udid: &str) {
    toggle_ios_auto_shot_inner(None, Some(active), udid)
}

fn toggle_ios_auto_shot_inner(
    window: Option<&MirrorWindow>,
    active: Option<&ActiveMirror>,
    udid: &str,
) {
    let announce_to = |text: &str| match (window, active) {
        (Some(w), _) => w.set_status_text(text.into()),
        (None, Some(a)) => announce(a, text),
        _ => {}
    };
    let set_flag = |on: bool| {
        if let Some(a) = active {
            set_auto_shot_flag(a, on);
        }
    };
    let label = match active {
        Some(a) => a.label(),
        None => IOS_LABEL
            .lock()
            .unwrap()
            .clone()
            .unwrap_or_else(|| "iPhone".into()),
    };
    // One worker per mirror, so a second iPhone does not stop the first.
    let key = active.map(|a| a.id).unwrap_or(0);

    let mut guard = IOS_AUTO_SHOT.lock().unwrap();
    if let Some(at) = guard.iter().position(|(k, _)| *k == key) {
        let (_, task) = guard.remove(at);
        task.stop.store(true, Relaxed);
        drop(guard);
        announce_to(tr(Key::StatusAutoShotStopped));
        set_flag(false);
        return;
    }
    drop(guard);

    let Some(root) = media_dir() else {
        log::info!("ios auto-shot: refused, no output folder chosen");
        announce_to(tr(Key::StatusNeedOutputDir));
        return;
    };
    let dir = pantul_rec::session_dir(&root, &label, chrono::Local::now());
    if let Err(e) = std::fs::create_dir_all(&dir) {
        announce_to(&format!("{}{e}", tr(Key::StatusAutoShotFailed)));
        return;
    }

    let poll_cfg = ios_poll_config_from_settings(&pantul_core::settings::load());
    let stop = Arc::new(AtomicBool::new(false));
    {
        let stop = stop.clone();
        let udid = udid.to_string();
        let worker_dir = dir.clone();
        std::thread::Builder::new()
            .name("ios-auto-shot".into())
            .spawn(move || {
                let written = pantul_ios::autoshot::run(
                    udid,
                    stop,
                    worker_dir,
                    poll_cfg,
                    pantul_rec::frame_name,
                );
                log::info!("ios auto-shot: stopped after {written} file(s)");
            })
            .ok();
    }
    IOS_AUTO_SHOT
        .lock()
        .unwrap()
        .push((key, IosAutoShotTask { stop }));
    log::info!(
        "ios auto-shot: watching for screen changes into {}",
        dir.display()
    );
    announce_to(&format!("{}{}", tr(Key::StatusAutoShotOn), dir.display()));
    set_flag(true);
}

/// Stops a session's auto-screenshot worker, if one is running.
fn stop_auto_shot(id: u64) {
    let mut guard = AUTO_SHOT.lock().unwrap();
    if let Some(at) = guard.iter().position(|(k, _)| *k == id) {
        let (_, task) = guard.remove(at);
        task.stop.store(true, Relaxed);
        task.tap.set_enabled(false);
    }
}

fn remove_mirror_by_session(session: &Arc<Mutex<AndroidSession>>) {
    if let Ok(mut guards) = MIRRORS.lock() {
        guards.retain(|m| match &m.source {
            MirrorSource::Android(s) => !Arc::ptr_eq(s, session),
            MirrorSource::Ios { .. } => true,
        });
    }
}

/// Shows the launcher only when no mirror is left, so closing one device does
/// not disturb the other.
fn show_launcher_if_idle() {
    let live = MIRRORS.lock().map(|m| m.len()).unwrap_or(0);
    if launcher_should_show(live) {
        show_launcher();
    } else if let Some(ui) = launcher_window() {
        refresh_launcher(&ui);
    }
}

/// Closes the mirror whose window was closed from the title bar.
fn close_last(id: u64) {
    if let Some(active) = mirror_snapshot(id) {
        close_active(active);
    }
}

// ============================================================================
// Advanced Launcher Actions: Presets, Quick Toggles, Sessions, Wireless,
// Device Quick Actions, Nicknames, and System Diagnostics
// ============================================================================

fn selected_device_id(ui: &AppWindow) -> Option<String> {
    let sel = ui.get_selected();
    if sel < 0 {
        return None;
    }
    let idx = sel as usize;
    if ui.get_platform() == 0 {
        DEVICES.lock().unwrap().get(idx).map(|d| d.serial.clone())
    } else {
        IOS_DEVICES.lock().unwrap().get(idx).map(|d| d.udid.clone())
    }
}

fn focus_mirror_window(active: &ActiveMirror) {
    if let Some(w) = active.window.upgrade() {
        w.show().ok();
        w.window().with_winit_window(|win| {
            win.set_minimized(false);
            win.focus_window();
        });
    }
    if active.rail_shown.load(Relaxed) {
        if let Some(p) = active.panel.upgrade() {
            p.show().ok();
        }
    }
    active.focus_stage();
}

fn focus_session_by_id(id: &str) -> bool {
    let found = MIRRORS
        .lock()
        .unwrap()
        .iter()
        .find(|m| m.device_serial().as_deref() == Some(id))
        .cloned();
    if let Some(active) = found {
        focus_mirror_window(&active);
        true
    } else {
        false
    }
}

/// Switches the Launcher between `"simple"` and `"advanced"` mode live and
/// persists the choice to `settings.json`.
pub fn set_launcher_mode(ui: &AppWindow, mode: &str) {
    let mut settings = pantul_core::settings::load();
    settings.set_launcher_mode(mode);
    if !pantul_core::settings::save(&settings) {
        log::warn!("settings: failed to save launcher_mode");
    }
    apply_live_settings(ui, &settings);
    crate::prefs::refresh_if_open(&settings);
}

/// Applies one of the Quick Stream Presets (`eco`, `balanced`, `sharp`, `native`)
/// immediately and refreshes both the Launcher and Preferences (if open).
pub fn select_stream_preset(ui: &AppWindow, preset: &str) {
    let mut settings = pantul_core::settings::load();
    settings.apply_stream_preset(preset);
    if !pantul_core::settings::save(&settings) {
        log::warn!("settings: failed to save stream preset");
    }
    apply_live_settings(ui, &settings);
    crate::prefs::refresh_if_open(&settings);
}

/// Flips a Quick Options toggle (`audio`, `screen_off`, `stay_awake`,
/// `show_touches`, `read_only`) and persists to `settings.json`.
pub fn set_quick_toggle(ui: &AppWindow, key: &str, val: bool) {
    let mut settings = pantul_core::settings::load();
    if !apply_quick_toggle_key(&mut settings, key, val) {
        return;
    }
    if !pantul_core::settings::save(&settings) {
        log::warn!("settings: failed to save quick toggle {key}");
    }
    apply_live_settings(ui, &settings);
    crate::prefs::refresh_if_open(&settings);
}

fn apply_quick_toggle_key(settings: &mut Settings, key: &str, val: bool) -> bool {
    match key {
        "audio" | "audio-enabled" => settings.audio_enabled = val,
        "screen_off" | "turn-screen-off" => settings.turn_screen_off = val,
        "stay_awake" | "stay-awake" => settings.stay_awake = val,
        "show_touches" | "show-touches" => settings.show_touches = val,
        "read_only" | "read-only" => settings.read_only = val,
        _ => return false,
    }
    true
}

/// Re-renders the cached device list with the user's current search filter
/// without blocking on ADB or `usbmuxd`.
pub fn apply_device_filter(ui: &AppWindow) {
    let settings = pantul_core::settings::load();
    if ui.get_platform() == 0 {
        render_android_devices(ui, &settings);
    } else {
        render_ios_devices(ui, &settings);
    }
}

/// Pairs with an Android 11+ wireless debugging endpoint (`IP:Port` + 6-digit PIN)
/// on a worker thread and attempts immediate connection via mDNS or direct port.
pub fn pair_wifi_manual(ui: &AppWindow, raw_addr: &str, raw_pin: &str) {
    let Some((host, port)) = pantul_android::wireless::parse_endpoint(raw_addr.trim()) else {
        ui.set_status_is_hint(false);
        ui.set_status_text(tr(Key::WifiInvalidAddress).into());
        return;
    };
    let pin = raw_pin.trim().to_string();
    if !pantul_android::wireless::valid_pair_code(&pin) {
        ui.set_status_is_hint(false);
        ui.set_status_text(tr(Key::WifiPairInvalidPin).into());
        return;
    }
    let Some(data_dir) = pantul_core::settings::data_dir() else {
        ui.set_status_is_hint(false);
        ui.set_status_text("could not resolve the app data directory".into());
        return;
    };

    ui.set_status_is_hint(false);
    ui.set_status_text(format!("{}{host}:{port}…", tr(Key::WifiPairingWith)).into());

    let ui_weak = ui.as_weak();
    std::thread::Builder::new()
        .name("wifi-pair".into())
        .spawn(move || {
            let client = AdbClient::default();
            if let Ok(adb_bin) = pantul_android::adb::ensure_adb(&data_dir) {
                if matches!(
                    pantul_android::client::check_server(
                        &client,
                        pantul_android::client::SERVER_VERSION
                    ),
                    pantul_android::client::ServerStatus::NotRunning
                ) {
                    let _ = pantul_android::client::start_server(&adb_bin, client.addr.port());
                }
            }
            let res =
                pantul_android::autoconnect::pair_with_code(&client, &data_dir, &host, port, &pin);
            if res.is_ok() {
                if let Ok(svcs) = client.mdns_services() {
                    if let Some(conn) = pantul_android::wireless::find_connect(&svcs, &host) {
                        if matches!(
                            client.connect_device(&conn.host, conn.port),
                            Ok(pantul_android::wireless::Reply::Ok(_))
                        ) {
                            let mut rem = pantul_android::remember::load(&data_dir);
                            rem.upsert(pantul_android::Endpoint::new(
                                conn.host.clone(),
                                conn.port,
                                None,
                            ));
                            pantul_android::remember::save(&data_dir, &rem);
                        }
                    }
                }
            }
            let _ = slint::invoke_from_event_loop(move || {
                let Some(u) = ui_weak.upgrade() else { return };
                match res {
                    Ok(()) => {
                        u.set_wifi_pair_pin("".into());
                        u.set_wifi_pair_address("".into());
                        u.set_wifi_pair_mode(false);
                        refresh_launcher(&u);
                        crate::prefs::refresh_if_open(&pantul_core::settings::load());
                        u.set_status_is_hint(false);
                        u.set_status_text(format!("{}{host}:{port}", tr(Key::WifiPairedOk)).into());
                    }
                    Err(e) => {
                        u.set_status_is_hint(false);
                        u.set_status_text(e.into());
                    }
                }
            });
        })
        .ok();
}

/// Removes one saved Wi-Fi endpoint from `Remembered` and disconnects it in ADB.
pub fn remove_remembered_endpoint(ui: &AppWindow, addr: &str) {
    if let Some(dir) = pantul_core::settings::data_dir() {
        let mut rem = pantul_android::remember::load(&dir);
        rem.remove(addr);
        pantul_android::remember::save(&dir, &rem);
    }
    let settings = pantul_core::settings::load();
    sync_launcher_summary(ui, &settings);
    crate::prefs::refresh_if_open(&settings);

    if let Some((host, port)) = pantul_android::wireless::parse_endpoint(addr) {
        let ui_weak = ui.as_weak();
        std::thread::Builder::new()
            .name("wifi-disconnect".into())
            .spawn(move || {
                let _ = AdbClient::default().disconnect_device(&host, port);
                let _ = slint::invoke_from_event_loop(move || {
                    if let Some(u) = ui_weak.upgrade() {
                        refresh_launcher(&u);
                    }
                });
            })
            .ok();
    }
}

/// Switches the selected USB-attached device (Android or iOS) to wireless mode
/// on a background worker thread:
/// - **Android**: enables `adb tcpip 5555`, connects to `wlan0` IP, and saves to `Remembered`.
/// - **iOS**: enables `EnableWifiConnections` & `EnableWifiDebugging` over a trusted USB Lockdown TLS session.
pub fn switch_selected_usb_to_wifi(ui: &AppWindow) {
    let Some(id) = selected_device_id(ui) else {
        return;
    };
    if ui.get_platform() != 0 {
        ui.set_status_is_hint(false);
        ui.set_status_text(tr(Key::StatusIosUsbToWifiSwitching).into());
        let ui_weak = ui.as_weak();
        std::thread::Builder::new()
            .name("ios-usb-to-wifi".into())
            .spawn(move || {
                let outcome = pantul_ios::enable_wifi_connections(&id);
                if outcome.is_ok() {
                    IOS_WIFI_ARMED
                        .lock()
                        .unwrap()
                        .get_or_insert_with(HashSet::new)
                        .insert(id.clone());
                    if let Some(entry) = IOS_SPECS
                        .lock()
                        .unwrap()
                        .as_mut()
                        .and_then(|m| m.get_mut(&id))
                    {
                        entry.wifi_enabled = true;
                    }
                }
                let _ = slint::invoke_from_event_loop(move || {
                    let Some(u) = ui_weak.upgrade() else { return };
                    match outcome {
                        Ok(newly_on) => {
                            let msg = if newly_on {
                                tr(Key::StatusIosAutoWifi).to_string()
                            } else {
                                tr(Key::StatusIosWifiAlreadyOn).to_string()
                            };
                            *LAST_IOS_WIFI_NOTICE.lock().unwrap() = Some(msg.clone());
                            refresh_launcher(&u);
                            u.set_status_is_hint(true);
                            u.set_status_text(msg.into());
                        }
                        Err(e) => {
                            u.set_status_is_hint(false);
                            u.set_status_text(
                                format!("{}{e}", tr(Key::StatusUsbToWifiFailed)).into(),
                            );
                        }
                    }
                });
            })
            .ok();
        return;
    }

    let serial = id;
    ui.set_status_is_hint(false);
    ui.set_status_text(tr(Key::StatusUsbToWifiSwitching).into());

    let ui_weak = ui.as_weak();
    std::thread::Builder::new()
        .name("usb-to-wifi".into())
        .spawn(move || {
            let client = AdbClient::default();
            let outcome =
                client.switch_usb_to_wifi(&pantul_android::client::Serial(serial.as_str()));
            if let Ok((ref ip, port)) = outcome {
                if let Some(dir) = pantul_core::settings::data_dir() {
                    let mut rem = pantul_android::remember::load(&dir);
                    rem.upsert(pantul_android::Endpoint::new(
                        ip.clone(),
                        port,
                        Some(serial.clone()),
                    ));
                    pantul_android::remember::save(&dir, &rem);
                }
                let mut armed = ARMED.lock().unwrap();
                if !armed.contains(&serial) {
                    armed.push(serial.clone());
                }
            }
            let _ = slint::invoke_from_event_loop(move || {
                let Some(u) = ui_weak.upgrade() else { return };
                match outcome {
                    Ok((ip, port)) => {
                        let addr = format!("{ip}:{port}");
                        *LAST_ANDROID_WIFI_NOTICE.lock().unwrap() =
                            Some(format!("{}{addr}", tr(Key::StatusUsbToWifiDone)));
                        refresh_launcher(&u);
                        if !has_live_sessions() && u.get_platform() == 0 {
                            let pos = DEVICES
                                .lock()
                                .unwrap()
                                .iter()
                                .position(|d| d.serial == addr);
                            if let Some(i) = pos {
                                u.set_selected(i as i32);
                                sync_selected_inspector(&u);
                            }
                        }
                        crate::prefs::refresh_if_open(&pantul_core::settings::load());
                    }
                    Err(e) => {
                        u.set_status_is_hint(false);
                        u.set_status_text(format!("{}{e}", tr(Key::StatusUsbToWifiFailed)).into());
                    }
                }
            });
        })
        .ok();
}

/// Captures a PNG screenshot directly from the selected device without opening
/// a mirror window, saving it into the user's Capture folder.
pub fn take_quick_screenshot(ui: &AppWindow) {
    let Some(dir) = media_dir() else {
        ui.set_status_is_hint(false);
        ui.set_status_text(tr(Key::StatusNeedOutputDir).into());
        crate::prefs::show_tab(ui, 2);
        return;
    };
    let Some(id) = selected_device_id(ui) else {
        return;
    };
    let is_ios = ui.get_platform() != 0;
    ui.set_status_is_hint(true);
    ui.set_status_text(tr(Key::StatusQuickShotTaking).into());

    let ui_weak = ui.as_weak();
    std::thread::Builder::new()
        .name("quick-shot".into())
        .spawn(move || {
            let outcome: Result<PathBuf, String> = (|| {
                std::fs::create_dir_all(&dir).map_err(|e| e.to_string())?;
                let png = if is_ios {
                    pantul_ios::pasteboard::screenshot_png(&id).map_err(|e| e.to_string())?
                } else {
                    AdbClient::default()
                        .take_screenshot_png(&pantul_android::client::Serial(id.as_str()))
                        .map_err(|e| e.to_string())?
                };
                let now = std::time::SystemTime::now()
                    .duration_since(std::time::UNIX_EPOCH)
                    .map(|d| d.as_millis())
                    .unwrap_or(0);
                let path = pantul_rec::default_png_name(&dir, now);
                std::fs::write(&path, png).map_err(|e| e.to_string())?;
                Ok(path)
            })();
            let _ = slint::invoke_from_event_loop(move || {
                let Some(u) = ui_weak.upgrade() else { return };
                match outcome {
                    Ok(path) => {
                        log::info!("quick-shot: saved {}", path.display());
                        u.set_status_is_hint(false);
                        u.set_status_text(
                            format!("{}{}", tr(Key::StatusScreenshotSaved), file_label(&path))
                                .into(),
                        );
                    }
                    Err(e) => {
                        log::warn!("quick-shot: {e}");
                        u.set_status_is_hint(false);
                        u.set_status_text(format!("{}{e}", tr(Key::StatusScreenshotFailed)).into());
                    }
                }
            });
        })
        .ok();
}

/// Copies the selected device's identifier (`"id"`) or LAN IP (`"ip"`) to the
/// desktop clipboard.
pub fn copy_inspector_field(ui: &AppWindow, kind: &str) {
    let val = match kind {
        "id" => ui.get_inspector_raw_id().to_string(),
        "ip" => ui.get_inspector_ip().to_string(),
        _ => return,
    };
    copy_text_to_desktop(ui, &val);
}

/// Copies arbitrary text (e.g. Host LAN IP from Diagnostics) to the desktop clipboard.
pub fn copy_text_to_desktop(ui: &AppWindow, text: &str) {
    let trimmed = text.trim();
    if trimmed.is_empty() || trimmed == "—" {
        return;
    }
    match pantul_clip::desktop_set_text(trimmed) {
        Ok(()) => {
            ui.set_status_is_hint(true);
            ui.set_status_text(format!("{}{trimmed}", tr(Key::CopiedToDesktop)).into());
        }
        Err(e) => {
            ui.set_status_is_hint(false);
            ui.set_status_text(format!("{}{e}", tr(Key::StatusClipboardFailed)).into());
        }
    }
}

/// Saves or clears a custom nickname for `id` (Android serial or iOS UDID).
pub fn save_device_nickname(ui: &AppWindow, id: &str, alias: &str) {
    if id.trim().is_empty() {
        return;
    }
    let mut settings = pantul_core::settings::load();
    settings.set_nickname(id, alias);
    if !pantul_core::settings::save(&settings) {
        log::warn!("settings: failed to save device nickname");
    }
    apply_device_filter(ui);
    ui.set_status_is_hint(true);
    ui.set_status_text(tr(Key::NicknameSaved).into());
}

/// Brings the selected device's live mirror window to the front, or brings all
/// active mirror/AirPlay windows forward when the selected row is not live.
pub fn focus_selected_session(ui: &AppWindow) {
    if let Some(id) = selected_device_id(ui) {
        if focus_session_by_id(&id) {
            return;
        }
    }
    let mirrors: Vec<ActiveMirror> = MIRRORS.lock().unwrap().clone();
    for m in &mirrors {
        focus_mirror_window(m);
    }
    if AIRPLAY_RUNNING.load(Relaxed) {
        if let Some(ap) = AIRPLAY_WINDOW
            .lock()
            .unwrap()
            .as_ref()
            .and_then(|w| w.upgrade())
        {
            ap.show().ok();
            ap.window().with_winit_window(|win| {
                win.set_minimized(false);
                win.focus_window();
            });
        }
        if let Some(p) = AIRPLAY_PANEL
            .lock()
            .unwrap()
            .as_ref()
            .and_then(|w| w.upgrade())
        {
            p.show().ok();
        }
    }
}

/// Stops the active mirror session belonging to the currently selected device.
pub fn stop_selected_session(ui: &AppWindow) {
    let Some(id) = selected_device_id(ui) else {
        return;
    };
    let found = MIRRORS
        .lock()
        .unwrap()
        .iter()
        .find(|m| m.device_serial().as_deref() == Some(id.as_str()))
        .cloned();
    if let Some(active) = found {
        close_active(active);
        refresh_launcher(ui);
    }
}

/// Starts mirror sessions for every ready, currently unmirrored device visible
/// on the active platform tab.
pub fn connect_all_ready(ui: &AppWindow) {
    set_launcher(ui);
    if ui.get_platform() == 0 {
        let ready: Vec<AdbDevice> = DEVICES
            .lock()
            .unwrap()
            .iter()
            .filter(|d| d.state.is_authorized() && !is_device_live(&d.serial))
            .cloned()
            .collect();
        for d in ready {
            if let Err(e) = connect_android_device(ui, d) {
                log::warn!("android: connect_all failed: {e}");
                ui.set_status_is_hint(false);
                ui.set_status_text(e.into());
            }
        }
    } else {
        let ready: Vec<pantul_ios::IosDevice> = IOS_DEVICES
            .lock()
            .unwrap()
            .iter()
            .filter(|d| !is_device_live(&d.udid))
            .cloned()
            .collect();
        for d in ready {
            if let Err(e) = connect_ios_device(ui, d) {
                log::warn!("ios: connect_all failed: {e}");
                ui.set_status_is_hint(false);
                ui.set_status_text(e.into());
            }
        }
    }
}

/// Stops all active Android, iOS, and AirPlay sessions at once.
pub fn stop_all_sessions(ui: &AppWindow) {
    let all: Vec<ActiveMirror> = MIRRORS.lock().unwrap().clone();
    for m in all {
        close_active(m);
    }
    if AIRPLAY_RUNNING.load(Relaxed) {
        stop_airplay_auto_shot();
        if let Some(stop) = AIRPLAY_STOP.lock().unwrap().take() {
            stop.store(true, Relaxed);
        }
        AIRPLAY_RUNNING.store(false, Relaxed);
        if let Some(w) = AIRPLAY_WINDOW
            .lock()
            .unwrap()
            .as_ref()
            .and_then(|w| w.upgrade())
        {
            w.hide().ok();
        }
        if let Some(p) = AIRPLAY_PANEL
            .lock()
            .unwrap()
            .as_ref()
            .and_then(|w| w.upgrade())
        {
            p.hide().ok();
        }
    }
    refresh_launcher(ui);
}

/// Collects non-blocking ADB, Host LAN IP, and iOS/Xcode Cryptex1 DDI diagnostics
/// on a worker thread and updates the System Diagnostics drawer.
pub fn refresh_diagnostics(ui: &AppWindow) {
    let cur_upd = ui.get_diag_update_status().to_string();
    if cur_upd.is_empty() || cur_upd == "—" {
        ui.set_diag_update_status(format!("v{}", env!("CARGO_PKG_VERSION")).into());
    }
    let ui_weak = ui.as_weak();
    std::thread::Builder::new()
        .name("diagnostics".into())
        .spawn(move || {
            let client = AdbClient::default();
            let port = client.addr.port();
            let bundled = pantul_core::settings::data_dir()
                .map(|d| pantul_android::adb::adb_path(&d))
                .filter(|p| p.is_file());
            let source_tag = if bundled.is_some() {
                "bundled"
            } else if pantul_android::adb::detect_system_adb().is_some() {
                "system"
            } else {
                "missing"
            };
            let adb_status = match pantul_android::client::check_server(
                &client,
                pantul_android::client::SERVER_VERSION,
            ) {
                pantul_android::client::ServerStatus::Compatible(v) => {
                    format!("Ready · :{port} (v{v}, {source_tag})")
                }
                pantul_android::client::ServerStatus::NotRunning => {
                    format!("Idle · :{port} ({source_tag})")
                }
                pantul_android::client::ServerStatus::Mismatch { found, expected } => {
                    format!("Mismatch v{found} != v{expected}")
                }
                pantul_android::client::ServerStatus::Foreign(_) => {
                    format!("Port :{port} busy")
                }
            };

            let host_ip = pantul_android::wireless::host_lan_ip();
            *CACHED_HOST_IP.lock().unwrap() = host_ip.clone();

            let mux_up = pantul_ios::daemon_available();
            let (ddi_short, ddi_display) = match pantul_ios::ddi::find_restore_dir() {
                Some(dir) => {
                    let build = pantul_ios::ddi::local_ddi_build(&dir);
                    if pantul_ios::ddi::has_cryptex_identity(&dir) {
                        let tag = match build {
                            Some(b) => format!("Cryptex1 ({b})"),
                            None => "Cryptex1".into(),
                        };
                        (Some(tag.clone()), tag)
                    } else {
                        (Some("Legacy PDI".into()), "Legacy PDI".into())
                    }
                }
                None => (None, tr(Key::DiagDdiMissing).to_string()),
            };
            *CACHED_DDI_TAG.lock().unwrap() = ddi_short;
            let ios_diag = format!(
                "usbmuxd {} · {}",
                if mux_up { "Ready" } else { "Offline" },
                ddi_display
            );

            let _ = slint::invoke_from_event_loop(move || {
                let Some(u) = ui_weak.upgrade() else { return };
                u.set_diag_adb(adb_status.into());
                u.set_diag_host_ip(
                    host_ip
                        .unwrap_or_else(|| tr(Key::DiagNoLanIp).to_string())
                        .into(),
                );
                u.set_diag_ios_ddi(ios_diag.into());
                sync_selected_inspector(&u);
            });
        })
        .ok();
}

/// Checks the GitHub release feed (or `PANTUL_UPDATE_FEED`) asynchronously and
/// reports the result in the System Diagnostics drawer.
pub fn check_updates_async(ui: &AppWindow) {
    if ui.get_checking_updates() {
        return;
    }
    ui.set_checking_updates(true);
    ui.set_diag_update_status(tr(Key::DiagCheckingUpdates).into());

    let feed = std::env::var("PANTUL_UPDATE_FEED").unwrap_or_else(|_| {
        "https://api.github.com/repos/rsmnarts/pantul/releases/latest".to_string()
    });
    let ui_weak = ui.as_weak();
    std::thread::Builder::new()
        .name("update-check".into())
        .spawn(move || {
            let outcome = pantul_core::update::check(&feed, env!("CARGO_PKG_VERSION"));
            let _ = slint::invoke_from_event_loop(move || {
                let Some(u) = ui_weak.upgrade() else { return };
                u.set_checking_updates(false);
                match outcome {
                    Ok(Some(release)) => {
                        log::info!(
                            "update: {} is available ({}, sha256 {})",
                            release.version,
                            release.asset_url,
                            release.sha256
                        );
                        let msg = format!("{}{}", tr(Key::DiagUpdateAvailable), release.version);
                        u.set_diag_update_status(msg.clone().into());
                        u.set_status_is_hint(true);
                        u.set_status_text(msg.into());
                    }
                    Ok(None) => {
                        log::info!("update: this build is current");
                        u.set_diag_update_status(
                            format!("v{} · {}", env!("CARGO_PKG_VERSION"), tr(Key::DiagUpToDate))
                                .into(),
                        );
                    }
                    Err(e) => {
                        log::warn!("update: {e}");
                        u.set_diag_update_status(
                            format!(
                                "v{} · {}",
                                env!("CARGO_PKG_VERSION"),
                                tr(Key::DiagUpdateFailed)
                            )
                            .into(),
                        );
                    }
                }
            });
        })
        .ok();
}

#[cfg(test)]
mod rail_tests {
    use super::*;

    #[test]
    fn every_mirror_gets_its_own_id() {
        // Two devices mirroring at once must not share an id, or a button in
        // one window would act on the other session.
        let a = next_mirror_id();
        let b = next_mirror_id();
        assert_ne!(a, b);
        assert!(b > a, "ids increase, so a stale id matches nothing new");
    }

    #[test]
    fn a_rail_button_routes_by_id_not_by_order() {
        // The bug: the dispatcher used the *last* mirror, so a button in the
        // first window controlled the second session.
        let (a, b, c) = (next_mirror_id(), next_mirror_id(), next_mirror_id());
        let ids = [a, b];
        assert_eq!(route_mirror(&ids, a), Some(a), "first window, own session");
        assert_eq!(route_mirror(&ids, b), Some(b), "second window, own session");
        assert_eq!(route_mirror(&ids, c), None, "a closed mirror matches none");
    }

    #[test]
    fn closing_one_lets_the_other_keep_mirroring() {
        // The reported need: an Android phone and an iPhone side by side.
        let (a, b) = (next_mirror_id(), next_mirror_id());
        let mut ids = vec![a, b];
        ids.retain(|id| *id != a);
        assert_eq!(route_mirror(&ids, b), Some(b), "the other device survives");
        assert_eq!(route_mirror(&ids, a), None);
        // And the launcher stays hidden while one is still live.
        assert!(!launcher_should_show(ids.len()));
        assert!(launcher_should_show(0));
    }

    #[test]
    fn a_source_only_offers_what_it_can_do() {
        // AirPlay used to hide every capture button because `capture` was one
        // flag meaning both "screenshot" and "record". Screenshots work there
        // (the frames pass through our own stage); remuxing does not.
        let airplay = Capabilities::receive_only();
        assert!(airplay.capture, "a frozen frame can still be saved");
        assert!(!airplay.record, "there is no device bitstream to remux");
        assert!(!airplay.device_control, "receive-only");
        assert!(!airplay.clipboard, "no channel back to the sender");

        // The two platforms that can do more.
        let android = Capabilities::android();
        assert!(android.capture && android.record, "both work on Android");
        let ios = Capabilities::ios_core_device();
        assert!(ios.capture, "screenshots work over CoreDevice");
        assert!(!ios.record, "no scrcpy session to remux on iOS");
    }

    #[test]
    fn entering_fullscreen_hides_the_rail() {
        assert_eq!(
            rail_state_action(true, true, false, false),
            RailAction::Hide
        );
    }

    #[test]
    fn leaving_fullscreen_restores_the_rail_and_follows_shrink_animation() {
        // Leaving fullscreen shows the rail immediately, then re-parks it as
        // the window finishes shrinking back from monitor size to phone size.
        assert_eq!(
            rail_state_action(false, false, false, true),
            RailAction::ShowAndPark
        );
        assert_eq!(
            rail_state_action(true, false, false, true),
            RailAction::Repark
        );
    }

    #[test]
    fn minimizing_from_fullscreen_waits_for_restore_before_showing_rail() {
        // Minimizing ends fullscreen while `is_minimized` is true: the rail
        // must stay hidden in the Dock/taskbar and reappear on restore.
        assert_eq!(
            rail_state_action(false, false, true, false),
            RailAction::Nothing
        );
        assert_eq!(
            rail_state_action(false, false, false, true),
            RailAction::ShowAndPark
        );
    }

    #[test]
    fn minimizing_and_restoring_a_normal_window_preserves_the_rail() {
        assert_eq!(
            rail_state_action(true, false, true, false),
            RailAction::Hide
        );
        assert_eq!(
            rail_state_action(false, false, false, true),
            RailAction::ShowAndPark
        );
    }

    #[test]
    fn panel_stays_inside_monitor_when_window_fills_screen_width() {
        // Normal phone window in the centre: rail sits to the right.
        assert_eq!(
            park_panel_position((700, 100, 340, 720), (46, 360), 6, Some((0, 0, 1920, 1080))),
            (1046, 280)
        );
        // Full-width / mid-unfullscreen window: rail clamps inside the right
        // edge instead of vanishing at x = 1926 off-screen.
        let (x, y) =
            park_panel_position((0, 0, 1920, 1080), (46, 360), 6, Some((0, 0, 1920, 1080)));
        assert!(x + 46 <= 1920, "rail must stay inside the monitor: x={x}");
        assert_eq!(y, 360);
    }

    #[test]
    fn a_stopped_cast_ends_the_airplay_window() {
        // Reported: after stopping the cast from the phone the picture froze
        // and the window stayed. The crate closes the video stream, so the
        // bridge reports closed while the window is still visible.
        assert_eq!(
            airplay_window_action(true, true),
            AirplayAction::EndCast,
            "a closed cast must not leave a frozen frame on screen"
        );
    }

    #[test]
    fn an_open_cast_leaves_the_window_alone() {
        assert_eq!(airplay_window_action(true, false), AirplayAction::Nothing);
    }

    #[test]
    fn a_closed_window_stops_the_receiver() {
        assert_eq!(
            airplay_window_action(false, false),
            AirplayAction::WindowClosed
        );
        assert_eq!(
            airplay_window_action(false, true),
            AirplayAction::WindowClosed
        );
    }

    #[test]
    fn no_change_does_nothing() {
        assert_eq!(
            rail_state_action(true, false, false, false),
            RailAction::Nothing
        );
        assert_eq!(
            rail_state_action(false, true, false, false),
            RailAction::Nothing
        );
    }

    #[test]
    fn ios_rail_maps_all_three_navigation_buttons() {
        use pantul_ios::hid::Gesture;
        assert_eq!(ios_nav_gesture("back"), Some(Gesture::Back));
        assert_eq!(ios_nav_gesture("home"), Some(Gesture::Home));
        assert_eq!(ios_nav_gesture("recents"), Some(Gesture::AppSwitcher));
        assert_eq!(ios_nav_gesture("rotate"), None);
    }

    #[test]
    fn two_devices_centre_at_25_and_75_percent_with_clear_gap() {
        use crate::chrome::{PANEL_GAP, PANEL_WIDTH};
        let screen = (1600.0, 900.0);
        let (vw, vh) = (330.0, 720.0);
        let total_w = vw + PANEL_GAP + PANEL_WIDTH;

        // Single device centres at 50% (800 px).
        let (x_single, _) = slot_pair_origin(0, 1, vw, vh, screen);
        assert!(((x_single + total_w / 2.0) - 800.0).abs() <= 1.0);

        // Two devices centre at 25% (400 px) and 75% (1200 px).
        let (x_left, y_left) = slot_pair_origin(0, 2, vw, vh, screen);
        let (x_right, y_right) = slot_pair_origin(1, 2, vw, vh, screen);
        assert_eq!(y_left, y_right);
        assert!(((x_left + total_w / 2.0) - 400.0).abs() <= 1.0);
        assert!(((x_right + total_w / 2.0) - 1200.0).abs() <= 1.0);
        assert!(
            x_right - (x_left + total_w) > 300.0,
            "left mirror+rail ({}) and right mirror ({x_right}) must stay well separated",
            x_left + total_w
        );
    }

    #[test]
    fn capture_autosize_preserves_native_aspect_ratio() {
        // Portrait iPhone (1296 x 2816) scales longest side to 720.
        let (w, h) =
            compute_capture_window_size(1296, 2816, Some((1600.0, 1000.0)), 2).expect("size");
        assert_eq!(h, 720.0);
        let expected_ratio = 1296.0 / 2816.0;
        assert!(((w / h) - expected_ratio).abs() < 0.01);
        assert_eq!(compute_capture_window_size(0, 2816, None, 1), None);
    }

    #[test]
    fn launcher_close_keeps_process_alive_while_any_mirror_is_open() {
        assert!(launcher_close_hides_only(true, false));
        assert!(launcher_close_hides_only(false, true));
        assert!(!launcher_close_hides_only(false, false));
    }

    #[test]
    fn custom_device_nicknames_format_and_match_search_filter() {
        let mut settings = Settings::default();
        settings.set_nickname("R5CX123", "QA Pixel");
        settings.set_nickname("00008130-ABCD", "Demo iPhone");

        let d = AdbDevice {
            serial: "R5CX123".into(),
            state: DeviceState::Device,
            connection: pantul_android::devices::Connection::Usb,
            model: Some("Pixel_9".into()),
            product: Some("tokay".into()),
            device_code: Some("tokay".into()),
            transport_id: Some(2),
        };
        let specs = DeviceSpecs {
            manufacturer: Some("Google".into()),
            android_version: Some("15".into()),
            sdk_int: Some("35".into()),
            screen_size: Some("1080x2424".into()),
            battery_percent: Some(88),
            battery_charging: Some(true),
            wifi_ip: Some("192.168.1.44".into()),
            abi: Some("arm64-v8a".into()),
            density_dpi: Some(420),
        };

        assert_eq!(
            format_android_display_name(&d, Some(&specs), &settings),
            "QA Pixel (Google Pixel 9)"
        );
        let sub = format_android_subtitle(&d, Some(&specs), true);
        assert!(
            sub.contains("Batt 88% · Charging"),
            "charging tag missing: {sub}"
        );
        assert!(
            sub.contains("1080×2424"),
            "pretty resolution missing: {sub}"
        );
        assert!(
            sub.contains("Wi-Fi 192.168.1.44"),
            "wlan0 IP missing: {sub}"
        );
        let simple_sub = format_android_subtitle(&d, Some(&specs), false);
        assert!(
            !simple_sub.contains("SDK 35") && !simple_sub.contains("1080×2424"),
            "simple subtitle must omit developer jargon: {simple_sub}"
        );
        assert!(
            simple_sub.contains("Android 15") && simple_sub.contains("Wi-Fi Ready"),
            "simple subtitle must stay friendly: {simple_sub}"
        );
        assert!(apply_quick_toggle_key(
            &mut settings,
            "audio-enabled",
            false
        ));
        assert!(!settings.audio_enabled);
        assert!(apply_quick_toggle_key(
            &mut settings,
            "turn-screen-off",
            true
        ));
        assert!(settings.turn_screen_off);
        assert!(android_matches_filter(
            &d,
            Some(&specs),
            &settings,
            "qa pixel"
        ));
        assert!(android_matches_filter(
            &d,
            Some(&specs),
            &settings,
            "192.168.1.44"
        ));
        assert!(!android_matches_filter(
            &d,
            Some(&specs),
            &settings,
            "galaxy"
        ));

        let ios = pantul_ios::IosDevice {
            udid: "00008130-ABCD".into(),
            name: Some("Rudi iPhone".into()),
            model: Some("iPhone16,2".into()),
            ios: Some("18.4".into()),
            usb: true,
            wireless: true,
            network_ip: Some("192.168.1.90".into()),
            paired: true,
            wifi_enabled: true,
        };
        assert_eq!(
            format_ios_display_name(&ios, &settings),
            "Demo iPhone (Rudi iPhone)"
        );
        assert!(ios_matches_filter(&ios, &settings, "demo iphone"));
        assert!(ios_matches_filter(&ios, &settings, "wi-fi"));
        assert!(ios_matches_filter(&ios, &settings, "192.168.1.90"));
        assert!(!ios_matches_filter(&ios, &settings, "ipad"));

        let wifi_peer = AdbDevice {
            serial: "192.168.1.44:5555".into(),
            state: DeviceState::Device,
            connection: pantul_android::devices::Connection::WifiTcp {
                host: "192.168.1.44".into(),
                port: 5555,
            },
            model: Some("Pixel_9".into()),
            product: None,
            device_code: None,
            transport_id: Some(3),
        };
        assert!(is_usb_android_linked_on_wifi(
            &d,
            &[d.clone(), wifi_peer],
            Some(&specs)
        ));
        assert!(!is_usb_android_linked_on_wifi(
            &d,
            std::slice::from_ref(&d),
            Some(&specs)
        ));
    }
}
