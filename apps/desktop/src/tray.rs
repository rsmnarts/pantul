//! Tray icon with a Quit menu (macOS + Windows).

use tray_icon::menu::{Menu, MenuEvent, MenuItem, PredefinedMenuItem};
use tray_icon::{Icon, TrayIcon, TrayIconBuilder};

/// Sets the native macOS Dock & Cmd+Tab application icon when running unbundled
/// (e.g. `cargo run -p pantul`), where `winit` window icons are ignored by AppKit.
pub fn install_app_icon() {
    #[cfg(target_os = "macos")]
    {
        use objc2::msg_send;
        use objc2::runtime::AnyObject;
        static APP_ICON_PNG: &[u8] = include_bytes!("../../../assets/logo/icons/icon-512.png");
        // SAFETY: called on the main thread after Slint has initialized `NSApplication`.
        unsafe {
            let app: *mut AnyObject = msg_send![objc2::class!(NSApplication), sharedApplication];
            if app.is_null() {
                return;
            }
            let ptr = APP_ICON_PNG.as_ptr().cast::<std::ffi::c_void>();
            let len = APP_ICON_PNG.len();
            let data: *mut AnyObject =
                msg_send![objc2::class!(NSData), dataWithBytes: ptr, length: len];
            if data.is_null() {
                return;
            }
            let alloc: *mut AnyObject = msg_send![objc2::class!(NSImage), alloc];
            if alloc.is_null() {
                return;
            }
            let image: *mut AnyObject = msg_send![alloc, initWithData: data];
            if !image.is_null() {
                let _: () = msg_send![app, setApplicationIconImage: image];
                let _: () = msg_send![image, release];
            }
        }
    }
}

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

/// Signed distance to a rounded rectangle centred at `(cx, cy)` with half-extents `(hx, hy)` and corner radius `r`.
fn sd_round_rect(px: f32, py: f32, cx: f32, cy: f32, hx: f32, hy: f32, r: f32) -> f32 {
    let qx = (px - cx).abs() - (hx - r);
    let qy = (py - cy).abs() - (hy - r);
    let ox = qx.max(0.0);
    let oy = qy.max(0.0);
    (ox * ox + oy * oy).sqrt() + qx.max(qy).min(0.0) - r
}

/// Renders the official Pantul "Kaca Bias" app mark (Obsidian `#13131B` squircle tile
/// and Mirror Teal `#14B8A6` monolithic phone with 45° glass reflection louvers) at 32×32
/// using 4× supersampling — crisp on Retina and standard displays with zero external files.
fn icon_rgba() -> Vec<u8> {
    const S: usize = 32;
    const AA: usize = 4;
    let mut out = Vec::with_capacity(S * S * 4);

    // Map a 256×256 design space onto 32×32 (1 px = 8 design units).
    for y in 0..S {
        for x in 0..S {
            let (mut r_acc, mut g_acc, mut b_acc, mut a_acc) = (0.0f32, 0.0f32, 0.0f32, 0.0f32);
            for sy in 0..AA {
                for sx in 0..AA {
                    let ux = ((x * AA + sx) as f32 + 0.5) / (AA as f32) * 8.0;
                    let uy = ((y * AA + sy) as f32 + 0.5) / (AA as f32) * 8.0;

                    // 1. Outer 256×256 squircle tile (r = 56)
                    if sd_round_rect(ux, uy, 128.0, 128.0, 124.0, 124.0, 54.0) > 0.0 {
                        continue;
                    }

                    // Subtle inner rim so the dark tile stays distinct on dark OS menu bars.
                    let on_rim = sd_round_rect(ux, uy, 128.0, 128.0, 116.0, 116.0, 48.0) > 0.0;

                    // 2. Kaca Bias phone body centred in the tile:
                    //    width = 122 (x: 67..189), height = 172 (y: 40..212), r = 28
                    let in_phone = sd_round_rect(ux, uy, 128.0, 126.0, 61.0, 86.0, 28.0) <= 0.0;
                    //    inner screen box: width = 82 (x: 87..169), height = 132 (y: 60..192), r = 12
                    let in_screen = sd_round_rect(ux, uy, 128.0, 126.0, 41.0, 66.0, 12.0) <= 0.0;

                    //    45° glass reflection cutouts (small-size 2-louver optical cut):
                    //    s = ux + uy along the screen (TL = 147, BR = 361)
                    let s = ux + uy;
                    let in_glass_cutout = in_screen && (s <= 242.0 || (268.0..=298.0).contains(&s));

                    let (r, g, b) = if in_phone && !in_glass_cutout {
                        (20.0, 184.0, 166.0) // #14B8A6 Mirror Teal
                    } else if on_rim {
                        (38.0, 52.0, 56.0) // Subtle #263438 edge highlight
                    } else {
                        (19.0, 19.0, 27.0) // #13131B Obsidian Ink
                    };
                    // Premultiply before averaging sub-pixels
                    r_acc += r;
                    g_acc += g;
                    b_acc += b;
                    a_acc += 255.0;
                }
            }
            let samples = (AA * AA) as f32;
            let a = (a_acc / samples).round() as u8;
            if a == 0 {
                out.extend_from_slice(&[0, 0, 0, 0]);
            } else {
                // Un-premultiply for straight RGBA expected by `tray_icon::Icon::from_rgba`
                let cov = a_acc / (samples * 255.0);
                let r = ((r_acc / samples) / cov).round().clamp(0.0, 255.0) as u8;
                let g = ((g_acc / samples) / cov).round().clamp(0.0, 255.0) as u8;
                let b = ((b_acc / samples) / cov).round().clamp(0.0, 255.0) as u8;
                out.extend_from_slice(&[r, g, b, a]);
            }
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tray_icon_renders_kaca_bias_mark() {
        let rgba = icon_rgba();
        assert_eq!(rgba.len(), 32 * 32 * 4);
        let px = |x: usize, y: usize| -> [u8; 4] {
            let i = (y * 32 + x) * 4;
            [rgba[i], rgba[i + 1], rgba[i + 2], rgba[i + 3]]
        };
        // Outer corner (0, 0) is transparent outside the squircle.
        assert_eq!(px(0, 0)[3], 0);
        // Left bezel of the phone (x=9 -> ux=76, y=16 -> uy=132) is Mirror Teal (#14B8A6).
        assert_eq!(px(9, 16), [20, 184, 166, 255]);
        // Upper-left glass reflection pane (x=13 -> ux=108, y=10 -> uy=84, s=192) is Obsidian (#13131B).
        assert_eq!(px(13, 10), [19, 19, 27, 255]);
        // Lower-right solid mirror body (x=19 -> ux=156, y=22 -> uy=180, s=336) is Mirror Teal (#14B8A6).
        assert_eq!(px(19, 22), [20, 184, 166, 255]);
    }
}
