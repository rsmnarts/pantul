//! Binds the floating control column to its mirror window at the OS level, so
//! it follows moves instantly and minimizes with the mirror — no polling.
//!
//! macOS: `addChildWindow:ordered:` (child windows move and miniaturize with
//! their parent). Windows: `GWLP_HWNDPARENT` (owned windows behave the same).

use slint::ComponentHandle;

/// Makes `panel` a child/owned window of `mirror`.
pub fn attach(panel: &impl ComponentHandle, mirror: &impl ComponentHandle) {
    #[cfg(target_os = "macos")]
    macos::attach(panel, mirror);
    #[cfg(target_os = "windows")]
    windows_impl::attach(panel, mirror);
    #[cfg(not(any(target_os = "macos", target_os = "windows")))]
    let _ = (panel, mirror);
}

#[cfg(target_os = "macos")]
mod macos {
    use slint::winit_030::WinitWindowAccessor;
    use slint::ComponentHandle;

    fn ns_window(ui: &impl ComponentHandle) -> Option<*mut objc2::runtime::AnyObject> {
        let mut found = None;
        ui.window().with_winit_window(|w| {
            use raw_window_handle::{HasWindowHandle, RawWindowHandle};
            let Ok(handle) = w.window_handle() else {
                return;
            };
            if let RawWindowHandle::AppKit(h) = handle.as_raw() {
                // SAFETY: the NSView belongs to winit's live window on the
                // main thread; `window` is a plain accessor.
                unsafe {
                    let view = h.ns_view.as_ptr() as *mut objc2::runtime::AnyObject;
                    if view.is_null() {
                        return;
                    }
                    let window: *mut objc2::runtime::AnyObject = objc2::msg_send![view, window];
                    if !window.is_null() {
                        found = Some(window);
                    }
                }
            }
        });
        found
    }

    pub(super) fn attach(panel: &impl ComponentHandle, mirror: &impl ComponentHandle) {
        let (Some(child), Some(parent)) = (ns_window(panel), ns_window(mirror)) else {
            log::warn!("controls: could not access the native windows; the column will not follow");
            return;
        };
        // SAFETY: both windows are live on the main thread. NSWindowAbove = 1.
        // The child follows the parent's moves and miniaturizes with it.
        unsafe {
            let _: () = objc2::msg_send![parent, addChildWindow: child, ordered: 1isize];
        }
    }
}

#[cfg(target_os = "windows")]
mod windows_impl {
    use slint::winit_030::WinitWindowAccessor;
    use slint::ComponentHandle;
    use windows::Win32::Foundation::HWND;
    use windows::Win32::UI::WindowsAndMessaging::{SetWindowLongPtrW, GWLP_HWNDPARENT};

    fn hwnd(ui: &impl ComponentHandle) -> Option<HWND> {
        let mut found = None;
        ui.window().with_winit_window(|w| {
            use raw_window_handle::{HasWindowHandle, RawWindowHandle};
            let Ok(handle) = w.window_handle() else {
                return;
            };
            if let RawWindowHandle::Win32(h) = handle.as_raw() {
                found = Some(HWND(h.hwnd.get() as *mut std::ffi::c_void));
            }
        });
        found
    }

    pub(super) fn attach(panel: &impl ComponentHandle, mirror: &impl ComponentHandle) {
        let (Some(child), Some(parent)) = (hwnd(panel), hwnd(mirror)) else {
            log::warn!("controls: could not access the native windows; the column will not follow");
            return;
        };
        // SAFETY: both are live HWNDs; an owned window follows its owner.
        unsafe {
            SetWindowLongPtrW(child, GWLP_HWNDPARENT, parent.0 as isize);
        }
    }
}
