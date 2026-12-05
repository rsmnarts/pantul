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
    // Labels and default status come from the saved language.
    let lang = pantul_core::i18n::Lang::from_tag(&settings.lang);
    android::set_language(lang);
    ui.set_label_android(pantul_core::i18n::t(lang, pantul_core::i18n::Key::Android).into());
    ui.set_label_ios(pantul_core::i18n::t(lang, pantul_core::i18n::Key::Ios).into());
    ui.set_label_connect(pantul_core::i18n::t(lang, pantul_core::i18n::Key::Connect).into());
    ui.set_status_text(
        pantul_core::i18n::t(lang, pantul_core::i18n::Key::LookingForDevices).into(),
    );
    // Menu labels and the folder state come from the saved settings.
    ui.set_label_preferences(
        pantul_core::i18n::t(lang, pantul_core::i18n::Key::Preferences).into(),
    );
    ui.set_label_open_folder(pantul_core::i18n::t(lang, pantul_core::i18n::Key::OpenFolder).into());
    ui.set_label_refresh(pantul_core::i18n::t(lang, pantul_core::i18n::Key::Refresh).into());
    ui.set_label_airplay(pantul_core::i18n::t(lang, pantul_core::i18n::Key::Airplay).into());
    ui.set_output_dir_set(settings.has_output_dir());

    ui.on_connect_requested({
        let ui = ui.as_weak();
        move || {
            let Some(u) = ui.upgrade() else { return };
            match android::connect(&u) {
                Ok(()) => {}
                Err(e) => {
                    log::warn!("android: connect failed: {e}");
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

    // Switching tabs reloads that platform's devices immediately; the two
    // lists never mix.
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

    ui.on_open_folder_requested({
        let ui = ui.as_weak();
        move || {
            let Some(u) = ui.upgrade() else { return };
            let settings = pantul_core::settings::load();
            match settings.output_path() {
                Some(dir) => {
                    if let Err(e) = prefs::open_folder(&dir) {
                        u.set_status_text(e.into());
                    }
                }
                None => u.set_status_text("Choose a screenshot folder first.".into()),
            }
        }
    });

    ui.on_platform_changed({
        let ui = ui.as_weak();
        move || {
            if let Some(u) = ui.upgrade() {
                android::refresh_launcher(&u);
            }
        }
    });

    // The device list stays live while the launcher is visible.
    android::set_launcher(&ui);
    android::refresh_launcher(&ui);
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

    // An update check is opt-in and never blocks startup: it runs on a worker
    // thread and only logs, because a failed check must not disturb a working
    // session.
    if std::env::var("PANTUL_UPDATE_FEED").is_ok() {
        let feed = std::env::var("PANTUL_UPDATE_FEED").unwrap_or_default();
        std::thread::Builder::new()
            .name("update-check".into())
            .spawn(
                move || match pantul_core::update::check(&feed, env!("CARGO_PKG_VERSION")) {
                    Ok(Some(release)) => log::info!(
                        "update: {} is available ({} bytes verified by sha256 {})",
                        release.version,
                        release.asset_url,
                        release.sha256
                    ),
                    Ok(None) => log::info!("update: this build is current"),
                    Err(e) => log::warn!("update: {e}"),
                },
            )
            .ok();
    }

    // The real menu bar: macOS puts it at the top of the screen, Windows inside
    // the title bar beside the close button. Slint has no menu of its own.
    {
        let settings = pantul_core::settings::load();
        let labels = menubar::Labels {
            preferences: pantul_core::i18n::t(lang, pantul_core::i18n::Key::Preferences)
                .to_string(),
            open_folder: pantul_core::i18n::t(lang, pantul_core::i18n::Key::OpenFolder).to_string(),
            refresh: pantul_core::i18n::t(lang, pantul_core::i18n::Key::Refresh).to_string(),
            airplay: pantul_core::i18n::t(lang, pantul_core::i18n::Key::Airplay).to_string(),
            quit: pantul_core::i18n::t(lang, pantul_core::i18n::Key::Quit).to_string(),
            device: pantul_core::i18n::t(lang, pantul_core::i18n::Key::DeviceMenu).to_string(),
        };
        let has_folder = settings.has_output_dir();
        let show_airplay = ui.get_platform() == 1;
        let menu = move || menubar::build(&labels, has_folder, show_airplay);
        // Installed twice on purpose: the toolkit replaces the main menu while
        // starting up, so the first attempt is lost. Measured on macOS:
        // `NSApp.mainMenu` held a single "App" item until it was re-installed
        // after the loop was running.
        menubar::install(menu());
        {
            let timer = std::boxed::Box::leak(Box::new(slint::Timer::default()));
            timer.start(
                slint::TimerMode::SingleShot,
                std::time::Duration::from_millis(600),
                move || {
                    menubar::install(menu());
                    log::info!("menu bar: re-installed after startup");
                },
            );
        }
        let ui_weak = ui.as_weak();
        // Menu events arrive on their own thread; Slint objects may only be
        // touched on the UI thread, so the work is handed over.
        menubar::spawn_handler(move |action| {
            let ui_weak = ui_weak.clone();
            let _ = slint::invoke_from_event_loop(move || {
                let Some(u) = ui_weak.upgrade() else { return };
                match action {
                    menubar::Action::Preferences => prefs::show(&u),
                    menubar::Action::OpenFolder => {
                        if let Some(dir) = pantul_core::settings::load().output_path() {
                            if let Err(e) = prefs::open_folder(&dir) {
                                u.set_status_text(e.into());
                            }
                        }
                    }
                    menubar::Action::Refresh => android::refresh_launcher(&u),
                    menubar::Action::AirPlay => {
                        if let Err(e) = android::start_airplay(&u) {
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

    // Fixture mode auto-starts once the launcher is up; each path opens its own
    // mirror window. Several paths at once is how multi-device is exercised
    // without hardware: `PANTUL_FIXTURE="a.scrcpy:b.scrcpy"`.
    if let Ok(paths) = std::env::var("PANTUL_FIXTURE") {
        let ui_weak = ui.as_weak();
        let fixtures: Vec<String> = paths.split(':').map(str::to_string).collect();
        // Staggered, because the first window needs an event-loop pass to get
        // its native handle.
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

    // Asks the application what it really holds, not what we asked for.
    {
        let timer = std::boxed::Box::leak(Box::new(slint::Timer::default()));
        timer.start(
            slint::TimerMode::SingleShot,
            std::time::Duration::from_millis(1200),
            || log::info!("menu bar: NSApp holds {:?}", menubar::installed_titles()),
        );
    }

    // Closing the launcher while a mirror is running hides only the launcher
    // (closing the last mirror brings it back). Closing the launcher with no
    // active sessions exits the app cleanly, while `run_event_loop_until_quit`
    // ensures closing a mirror window never terminates the process.
    ui.window().on_close_requested(|| {
        if !android::has_live_sessions() {
            let _ = slint::quit_event_loop();
        }
        slint::CloseRequestResponse::HideWindow
    });

    ui.show()?;
    slint::run_event_loop_until_quit()
}
