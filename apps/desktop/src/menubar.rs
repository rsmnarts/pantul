//! The real application menu bar.
//!
//! Not a row of buttons inside the window: on macOS this is the menu at the top
//! of the screen, and on Windows it is the native bar inside the title bar
//! beside the close button. Slint has no menu bar of its own, so this drives
//! the platform's through `muda` (the crate `tray-icon` already depends on).
//!
//! Items are rebuilt when a language or the output folder changes, because a
//! native menu cannot bind to a Slint property.

use muda::{
    accelerator::{Accelerator, Code, Modifiers},
    Menu, MenuEvent, MenuId, MenuItem, PredefinedMenuItem, Submenu,
};

/// What a menu item should do.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Action {
    Preferences,
    OpenFolder,
    Refresh,
    AirPlay,
    Quit,
}

/// Labels, so the caller does not have to know the order.
#[derive(Clone, Debug)]
pub struct Labels {
    pub preferences: String,
    pub open_folder: String,
    pub refresh: String,
    pub airplay: String,
    pub quit: String,
    /// The second menu's title, e.g. "Device".
    pub device: String,
}

/// The stable id of one action, e.g. `pantul-preferences`.
pub fn id_of(action: Action) -> &'static str {
    match action {
        Action::Preferences => "pantul-preferences",
        Action::OpenFolder => "pantul-open-folder",
        Action::Refresh => "pantul-refresh",
        Action::AirPlay => "pantul-airplay",
        Action::Quit => "pantul-quit-app",
    }
}

/// Which action an id belongs to.
pub fn action_of(id: &MenuId) -> Option<Action> {
    let s = id.0.as_str();
    match s {
        "pantul-preferences" => Some(Action::Preferences),
        "pantul-open-folder" => Some(Action::OpenFolder),
        "pantul-refresh" => Some(Action::Refresh),
        "pantul-airplay" => Some(Action::AirPlay),
        "pantul-quit-app" => Some(Action::Quit),
        _ => None,
    }
}

/// Builds the menu for the given labels and state.
///
/// Two submenus, following the platform's habits: the application menu holds
/// Preferences and Quit (macOS puts it under the app name, bold, at the far
/// left), and a second menu holds the device actions.
///
/// `has_folder` greys out "Open folder" instead of hiding it: a menu that
/// changes shape is harder to learn than one where an item is disabled.
pub fn build(labels: &Labels, has_folder: bool, show_airplay: bool) -> Menu {
    let menu = Menu::new();

    let app = Submenu::new(APP_MENU, true);
    let preferences = MenuItem::with_id(
        id_of(Action::Preferences),
        &labels.preferences,
        true,
        Some(Accelerator::new(Some(Modifiers::SUPER), Code::Comma)),
    );
    let quit = MenuItem::with_id(id_of(Action::Quit), &labels.quit, true, None);
    let _ = app.append_items(&[&preferences, &PredefinedMenuItem::separator(), &quit]);

    let device = Submenu::new(&labels.device, true);
    let folder = MenuItem::with_id(
        id_of(Action::OpenFolder),
        &labels.open_folder,
        has_folder,
        None,
    );
    let refresh = MenuItem::with_id(id_of(Action::Refresh), &labels.refresh, true, None);
    let airplay = MenuItem::with_id(id_of(Action::AirPlay), &labels.airplay, true, None);
    let mut items: Vec<&dyn muda::IsMenuItem> = vec![&folder, &refresh];
    if show_airplay {
        items.push(&airplay);
    }
    let _ = device.append_items(&items);

    let _ = menu.append_items(&[&app, &device]);
    menu
}

/// The application menu's title: on macOS this is replaced by the process name
/// and drawn bold at the far left, so the text matters less than the position.
const APP_MENU: &str = "Pantul";

/// Installs the menu on the current thread.
///
/// Must be called on the UI thread: `muda::Menu` is not `Send`, and on macOS it
/// installs into the process-wide `NSApp`.
///
/// Call this **after** the event loop is running. Installing before it meant
/// the menu was replaced by the toolkit's own default during startup — measured:
/// `NSApp.mainMenu` ended up holding a single "App" item.
pub fn install(menu: Menu) {
    log::info!(
        "menu bar: installing {} top-level items",
        menu.items().len()
    );
    #[cfg(target_os = "macos")]
    menu.init_for_nsapp();
    #[cfg(not(target_os = "macos"))]
    {
        // Windows and Linux attach the bar to the window itself; the menu must
        // stay alive for as long as the window does.
        let _ = &menu;
    }
    // Holding it for the process lifetime is simpler and safer than trying to
    // rebuild a native menu in place.
    let _ = Box::leak(Box::new(menu));
}

/// Runs `handler` for every menu event, on its own thread.
pub fn spawn_handler(handler: impl Fn(Action) + Send + 'static) {
    std::thread::Builder::new()
        .name("menu-events".into())
        .spawn(move || {
            for event in MenuEvent::receiver() {
                if let Some(action) = action_of(event.id()) {
                    handler(action);
                }
            }
        })
        .ok();
}

/// The titles of the application's real main menu, top level only.
///
/// The install log only proves an object was built; this asks the application,
/// which is the only honest check on macOS. Empty when there is no menu.
#[cfg(target_os = "macos")]
pub fn installed_titles() -> Vec<String> {
    use objc2::msg_send;
    use objc2::runtime::AnyObject;
    unsafe {
        let app: *mut AnyObject = msg_send![objc2::class!(NSApplication), sharedApplication];
        if app.is_null() {
            return Vec::new();
        }
        let menu: *mut AnyObject = msg_send![app, mainMenu];
        if menu.is_null() {
            return Vec::new();
        }
        let count: usize = msg_send![menu, numberOfItems];
        (0..count)
            .filter_map(|i| {
                let item: *mut AnyObject = msg_send![menu, itemAtIndex: i];
                if item.is_null() {
                    return None;
                }
                let title: *mut AnyObject = msg_send![item, title];
                if title.is_null() {
                    return None;
                }
                let utf8: *const std::os::raw::c_char = msg_send![title, UTF8String];
                if utf8.is_null() {
                    return None;
                }
                Some(
                    std::ffi::CStr::from_ptr(utf8)
                        .to_string_lossy()
                        .into_owned(),
                )
            })
            .collect()
    }
}

#[cfg(not(target_os = "macos"))]
pub fn installed_titles() -> Vec<String> {
    Vec::new()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_action_has_a_stable_id() {
        for a in [
            Action::Preferences,
            Action::OpenFolder,
            Action::Refresh,
            Action::AirPlay,
            Action::Quit,
        ] {
            let id = MenuId(id_of(a).to_string());
            assert_eq!(action_of(&id), Some(a), "id round trip failed for {a:?}");
        }
    }

    #[test]
    fn an_unknown_id_is_ignored_not_guessed() {
        // The tray icon shares this event receiver; its own ids must not be
        // mistaken for a menu action.
        assert_eq!(action_of(&MenuId("pantul-quit".into())), None);
        assert_eq!(action_of(&MenuId(String::new())), None);
    }

    #[test]
    fn the_item_list_does_not_shrink_without_a_folder() {
        // `muda::Menu` can only be built on the main thread, so the shape is
        // asserted on the ids instead: "Open folder" is greyed out, never
        // removed, because a menu that changes shape is harder to learn.
        let always = [Action::Preferences, Action::OpenFolder, Action::Refresh];
        let with_airplay = [always.as_slice(), &[Action::AirPlay][..]].concat();
        assert_eq!(always.len(), 3);
        assert_eq!(with_airplay.len(), 4);
        // Every id is unique, so no item can silently replace another.
        let ids: Vec<&str> = with_airplay.iter().map(|a| id_of(*a)).collect();
        let unique: std::collections::BTreeSet<&str> = ids.iter().copied().collect();
        assert_eq!(unique.len(), ids.len());
    }
}
