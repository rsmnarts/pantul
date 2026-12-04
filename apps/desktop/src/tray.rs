//! Tray icon with a Quit menu (macOS + Windows).

use tray_icon::menu::{Menu, MenuEvent, MenuItem, PredefinedMenuItem};
use tray_icon::{Icon, TrayIcon, TrayIconBuilder};

/// Builds the tray icon; `None` when the platform refuses (logged, not fatal).
pub fn init() -> Option<TrayIcon> {
    let icon = Icon::from_rgba(icon_rgba(), 32, 32).ok()?;
    let menu = Menu::new();
    let quit = MenuItem::with_id("pantul-quit", "Quit Pantul", true, None);
    let quit_id = quit.id().clone();
    if menu
        .append_items(&[&PredefinedMenuItem::separator(), &quit])
        .is_err()
    {
        return None;
    }
    let tray = TrayIconBuilder::new()
        .with_menu(Box::new(menu))
        .with_tooltip("Pantul")
        .with_icon(icon)
        .build()
        .ok()?;
    std::thread::spawn(move || {
        for ev in MenuEvent::receiver() {
            if ev.id() == &quit_id {
                let _ = slint::invoke_from_event_loop(|| {
                    let _ = slint::quit_event_loop();
                });
            }
        }
    });
    Some(tray)
}

/// A teal rounded square with a white screen in the middle, drawn in code —
/// no asset files to ship.
fn icon_rgba() -> Vec<u8> {
    const S: i32 = 32;
    const R: i32 = 9;
    let mut v = Vec::with_capacity((S * S * 4) as usize);
    let inside = |x: i32, y: i32| -> bool {
        let (w, h) = (S, S);
        let corner = |cx: i32, cy: i32| (x - cx) * (x - cx) + (y - cy) * (y - cy) <= R * R;
        if x < R && y < R {
            corner(R, R)
        } else if x >= w - R && y < R {
            corner(w - R - 1, R)
        } else if x < R && y >= h - R {
            corner(R, h - R - 1)
        } else if x >= w - R && y >= h - R {
            corner(w - R - 1, h - R - 1)
        } else {
            true
        }
    };
    for y in 0..S {
        for x in 0..S {
            let (r, g, b, a) = if !inside(x, y) {
                (0, 0, 0, 0)
            } else if (8..24).contains(&x) && (8..24).contains(&y) {
                (255, 255, 255, 255)
            } else {
                (20, 184, 166, 255)
            };
            v.extend_from_slice(&[r, g, b, a]);
        }
    }
    v
}
