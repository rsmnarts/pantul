#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]
//! Pantul desktop: the launcher, mirror windows, the tray, and the wiring
//! between them.

mod android;
mod attach;
mod chrome;
mod menubar;
mod prefs;
mod tray;

use slint::ComponentHandle;

slint::include_modules!();

fn main() -> Result<(), slint::PlatformError> {
    pantul_core::logging::init();
    let settings = pantul_core::settings::load();
    log::info!(
        "starting Pantul v{} (lang={}, theme={})",
        env!("CARGO_PKG_VERSION"),
        settings.lang,
        settings.theme
    );

    let ui = AppWindow::new()?;
    tray::install_app_icon();
    ui.set_version(env!("CARGO_PKG_VERSION").into());
    ui.set_platform(settings.startup_platform());

    let lang = pantul_core::i18n::Lang::from_tag(&settings.lang);
    ui.set_status_text(
        pantul_core::i18n::t(lang, pantul_core::i18n::Key::LookingForDevices).into(),
    );
    android::set_launcher(&ui);
    android::apply_live_settings(&ui, &settings);

    ui.on_connect_requested({
        let ui = ui.as_weak();
        move || {
            let Some(u) = ui.upgrade() else { return };
            match android::connect(&u) {
                Ok(()) => {}
                Err(e) => {
                    log::warn!("android: connect failed: {e}");
                    u.set_status_is_hint(false);
                    u.set_status_text(e.into());
                }
            }
        }
    });

    ui.on_refresh_requested({
        let ui = ui.as_weak();
        move || {
            if let Some(u) = ui.upgrade() {
                android::refresh_launcher(&u);
            }
        }
    });

    ui.on_selection_changed({
        let ui = ui.as_weak();
        move |_idx| {
            if let Some(u) = ui.upgrade() {
                android::sync_selected_inspector(&u);
            }
        }
    });

    ui.on_wifi_connect_requested({
        let ui = ui.as_weak();
        move |addr| {
            if let Some(u) = ui.upgrade() {
                android::connect_wifi_direct(&u, addr.as_str());
            }
        }
    });

    ui.on_pair_code_edited({
        let ui = ui.as_weak();
        move || {
            if let Some(u) = ui.upgrade() {
                let code = u.get_pair_code().to_string();
                u.set_pair_ready(pantul_android::wireless::valid_pair_code(&code));
            }
        }
    });

    ui.on_pair_submitted({
        let ui = ui.as_weak();
        move || {
            let Some(u) = ui.upgrade() else { return };
            if let Err(e) = android::submit_pair_code(&u) {
                log::warn!("android: pairing failed: {e}");
                u.set_status_is_hint(false);
                u.set_status_text(e.into());
            }
        }
    });

    ui.on_airplay_requested({
        let ui = ui.as_weak();
        move || {
            if let Some(u) = ui.upgrade() {
                if let Err(e) = android::start_airplay(&u) {
                    log::warn!("airplay: {e}");
                    u.set_status_is_hint(false);
                    u.set_status_text(e.into());
                }
            }
        }
    });

    ui.on_preferences_requested({
        let ui = ui.as_weak();
        move || {
            if let Some(u) = ui.upgrade() {
                prefs::show(&u);
            }
        }
    });

    ui.on_preferences_tab_requested({
        let ui = ui.as_weak();
        move |tab| {
            if let Some(u) = ui.upgrade() {
                prefs::show_tab(&u, tab);
            }
        }
    });

    ui.on_open_folder_requested({
        let ui = ui.as_weak();
        move || {
            let Some(u) = ui.upgrade() else { return };
            let settings = pantul_core::settings::load();
            match settings.output_path() {
                Some(dir) => {
                    if let Err(e) = prefs::open_folder(&dir) {
                        u.set_status_is_hint(false);
                        u.set_status_text(e.into());
                    }
                }
                None => prefs::show_tab(&u, 2),
            }
        }
    });

    ui.on_platform_changed({
        let ui = ui.as_weak();
        move || {
            if let Some(u) = ui.upgrade() {
                let mut settings = pantul_core::settings::load();
                let next_plat = u.get_platform();
                if settings.last_platform != next_plat {
                    settings.last_platform = next_plat;
                    let _ = pantul_core::settings::save(&settings);
                }
                android::sync_menubar_if_needed(&u, &settings);
                android::refresh_launcher(&u);
            }
        }
    });

    ui.on_connect_all_requested({
        let ui = ui.as_weak();
        move || {
            if let Some(u) = ui.upgrade() {
                android::connect_all_ready(&u);
            }
        }
    });

    ui.on_stop_all_requested({
        let ui = ui.as_weak();
        move || {
            if let Some(u) = ui.upgrade() {
                android::stop_all_sessions(&u);
            }
        }
    });

    ui.on_focus_selected_requested({
        let ui = ui.as_weak();
        move || {
            if let Some(u) = ui.upgrade() {
                android::focus_selected_session(&u);
            }
        }
    });

    ui.on_stop_selected_requested({
        let ui = ui.as_weak();
        move || {
            if let Some(u) = ui.upgrade() {
                android::stop_selected_session(&u);
            }
        }
    });

    ui.on_wifi_manual_pair_requested({
        let ui = ui.as_weak();
        move |addr, pin| {
            if let Some(u) = ui.upgrade() {
                android::pair_wifi_manual(&u, addr.as_str(), pin.as_str());
            }
        }
    });

    ui.on_remembered_endpoint_removed({
        let ui = ui.as_weak();
        move |addr| {
            if let Some(u) = ui.upgrade() {
                android::remove_remembered_endpoint(&u, addr.as_str());
            }
        }
    });

    ui.on_preset_selected({
        let ui = ui.as_weak();
        move |preset| {
            if let Some(u) = ui.upgrade() {
                android::select_stream_preset(&u, preset.as_str());
            }
        }
    });

    ui.on_launcher_mode_selected({
        let ui = ui.as_weak();
        move |mode| {
            if let Some(u) = ui.upgrade() {
                android::set_launcher_mode(&u, mode.as_str());
            }
        }
    });

    ui.on_quick_toggle_changed({
        let ui = ui.as_weak();
        move |key, val| {
            if let Some(u) = ui.upgrade() {
                android::set_quick_toggle(&u, key.as_str(), val);
            }
        }
    });

    ui.on_filter_changed({
        let ui = ui.as_weak();
        move |_query| {
            if let Some(u) = ui.upgrade() {
                android::apply_device_filter(&u);
            }
        }
    });

    ui.on_usb_to_wifi_requested({
        let ui = ui.as_weak();
        move || {
            if let Some(u) = ui.upgrade() {
                android::switch_selected_usb_to_wifi(&u);
            }
        }
    });

    ui.on_quick_shot_requested({
        let ui = ui.as_weak();
        move || {
            if let Some(u) = ui.upgrade() {
                android::take_quick_screenshot(&u);
            }
        }
    });

    ui.on_copy_inspector_requested({
        let ui = ui.as_weak();
        move |kind| {
            if let Some(u) = ui.upgrade() {
                android::copy_inspector_field(&u, kind.as_str());
            }
        }
    });

    ui.on_copy_text_requested({
        let ui = ui.as_weak();
        move |txt| {
            if let Some(u) = ui.upgrade() {
                android::copy_text_to_desktop(&u, txt.as_str());
            }
        }
    });

    ui.on_device_nickname_saved({
        let ui = ui.as_weak();
        move |id, alias| {
            if let Some(u) = ui.upgrade() {
                android::save_device_nickname(&u, id.as_str(), alias.as_str());
            }
        }
    });

    ui.on_diagnostics_requested({
        let ui = ui.as_weak();
        move || {
            if let Some(u) = ui.upgrade() {
                android::refresh_diagnostics(&u);
            }
        }
    });

    ui.on_check_updates_requested({
        let ui = ui.as_weak();
        move || {
            if let Some(u) = ui.upgrade() {
                android::check_updates_async(&u);
            }
        }
    });

    android::refresh_launcher(&ui);
    android::refresh_diagnostics(&ui);
    {
        let ui_weak = ui.as_weak();
        let timer = std::boxed::Box::leak(Box::new(slint::Timer::default()));
        timer.start(
            slint::TimerMode::Repeated,
            std::time::Duration::from_secs(2),
            move || {
                if let Some(u) = ui_weak.upgrade() {
                    android::refresh_launcher(&u);
                }
            },
        );
    }

    if settings.check_updates_on_startup || std::env::var("PANTUL_UPDATE_FEED").is_ok() {
        android::check_updates_async(&ui);
    }

    // Install native menu bar twice: toolkit startup replaces NSApp.mainMenu
    // before the event loop begins, so re-installing at 600ms sticks reliably.
    {
        let ui_weak_reinstall = ui.as_weak();
        let timer = std::boxed::Box::leak(Box::new(slint::Timer::default()));
        timer.start(
            slint::TimerMode::SingleShot,
            std::time::Duration::from_millis(600),
            move || {
                if let Some(u) = ui_weak_reinstall.upgrade() {
                    let s = pantul_core::settings::load();
                    android::force_install_menubar(&u, &s);
                    log::info!("menu bar: re-installed after startup");
                }
            },
        );

        let ui_weak = ui.as_weak();
        menubar::spawn_handler(move |action| {
            let ui_weak = ui_weak.clone();
            let _ = slint::invoke_from_event_loop(move || {
                let Some(u) = ui_weak.upgrade() else { return };
                match action {
                    menubar::Action::Preferences => prefs::show(&u),
                    menubar::Action::OpenFolder => {
                        if let Some(dir) = pantul_core::settings::load().output_path() {
                            if let Err(e) = prefs::open_folder(&dir) {
                                u.set_status_is_hint(false);
                                u.set_status_text(e.into());
                            }
                        }
                    }
                    menubar::Action::Refresh => android::refresh_launcher(&u),
                    menubar::Action::AirPlay => {
                        if let Err(e) = android::start_airplay(&u) {
                            u.set_status_is_hint(false);
                            u.set_status_text(e.into());
                        }
                    }
                    menubar::Action::Quit => {
                        slint::quit_event_loop().ok();
                    }
                }
            });
        });
    }

    let _tray = tray::init();

    if let Ok(paths) = std::env::var("PANTUL_FIXTURE") {
        let ui_weak = ui.as_weak();
        let fixtures: Vec<String> = paths.split(':').map(str::to_string).collect();
        for (index, fixture) in fixtures.into_iter().enumerate() {
            let ui_weak = ui_weak.clone();
            let timer = std::boxed::Box::leak(Box::new(slint::Timer::default()));
            let delay = 300 + 400 * index as u64;
            timer.start(
                slint::TimerMode::SingleShot,
                std::time::Duration::from_millis(delay),
                move || {
                    let Some(ui) = ui_weak.upgrade() else { return };
                    match android::start_fixture_at(&ui, std::path::Path::new(&fixture)) {
                        Ok(()) => log::info!("fixture: playback started: {fixture}"),
                        Err(e) => log::warn!("fixture: {e}"),
                    }
                },
            );
        }
    }

    {
        let timer = std::boxed::Box::leak(Box::new(slint::Timer::default()));
        timer.start(
            slint::TimerMode::SingleShot,
            std::time::Duration::from_millis(1200),
            || log::info!("menu bar: NSApp holds {:?}", menubar::installed_titles()),
        );
    }

    ui.window().on_close_requested(|| {
        if !android::has_live_sessions() {
            let _ = slint::quit_event_loop();
        }
        slint::CloseRequestResponse::HideWindow
    });

    ui.show()?;
    slint::run_event_loop_until_quit()
}
