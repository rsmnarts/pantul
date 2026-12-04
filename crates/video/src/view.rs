//! The on-screen video stage, per platform.

use std::time::Duration;

use crate::codec::Frame;
use crate::source::FrameSource;

/// How the picture fits the stage.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Fit {
    /// Whole picture, letterboxed.
    Contain,
    /// Fill the stage, cropping the edges.
    Cover,
    /// Stretch.
    Fill,
}

/// Pointer events over the stage. Coordinates are fractions of the shown
/// picture (0..1), so the input layer needs no pixel math.
#[derive(Clone, Copy, Debug)]
pub enum PointerEvent {
    Down(f32, f32),
    Move(f32, f32),
    Up(f32, f32),
    /// Right click (Android: BACK).
    Secondary,
    /// Wheel notches; `dy` positive = away from the user.
    Wheel(f32, f32),
    /// Touchpad pinch: scale factor, positive = zoom in.
    Pinch(f32, f32),
}

/// A key the stage reports, platform-independent. Character keys carry the
/// text the key would produce; everything else is a named key.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Key {
    Char(char),
    Enter,
    Backspace,
    Tab,
    Escape,
    Delete,
    Home,
    End,
    PageUp,
    PageDown,
    Left,
    Right,
    Up,
    Down,
}

/// Modifier flags of a key event.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Modifiers {
    pub shift: bool,
    pub ctrl: bool,
    pub alt: bool,
    pub meta: bool,
}

impl Modifiers {
    pub fn any(&self) -> bool {
        self.shift || self.ctrl || self.alt || self.meta
    }
}

/// One keyboard event over the stage. `down` distinguishes press and release.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct KeyEvent {
    pub key: Key,
    pub mods: Modifiers,
    pub down: bool,
}

/// The native window handle hosting the stage: an HWND on Windows, an NSView
/// pointer on macOS — always as an opaque integer.
#[derive(Clone, Copy, Debug)]
pub struct NativeWindow(pub usize);

pub type PointerCb = Box<dyn Fn(PointerEvent) + Send + 'static>;
pub type KeyCb = Box<dyn Fn(KeyEvent) + Send + 'static>;

/// One video stage bound to a native window.
pub trait VideoView: Send {
    /// Starts pulling from `source` on the stage's own thread: decode and
    /// render happen there, never on the UI thread.
    fn start(&mut self, source: Box<dyn FrameSource>);
    fn stop(&mut self);
    fn set_bounds(&mut self, x: i32, y: i32, w: u32, h: u32, visible: bool);
    fn set_rotation(&mut self, deg: u32);
    fn set_fit(&mut self, fit: Fit);
    /// The picture as shown right now (rotation + fit applied), for screenshots.
    fn snapshot(&self, timeout: Duration) -> Option<Frame>;
    fn on_pointer(&mut self, cb: PointerCb);
    fn on_key(&mut self, cb: KeyCb);
    /// Moves keyboard focus to the stage so key presses land on the mirror.
    fn focus(&self) {}
    /// Publishes every presented picture into `tap`, for screenshots.
    ///
    /// The default ignores it; a stage that can share frames implements this so
    /// a caller that does not own the view still gets pictures.
    fn set_frame_tap(&mut self, _tap: std::sync::Arc<crate::tap::FrameTap>) {}
    /// The size of the frame on screen right now (the host window follows
    /// this aspect). `None` until the first frame is presented.
    fn frame_size(&self) -> Option<(u32, u32)> {
        None
    }
}

/// Gaps the stage leaves for the host window's own UI. The stage fills the
/// parent window minus these insets and follows resizes.
#[derive(Clone, Copy, Debug, Default)]
pub struct StageInsets {
    /// Reserved strip on the left (the floating control column).
    pub left: f64,
    /// Reserved strip on the right.
    pub right: f64,
    /// Reserved strip at the bottom (the navigation row).
    pub bottom: f64,
}

/// Builds the platform stage: CAMetalLayer-backed NSView (macOS), D3D11 child
/// HWND (Windows).
pub fn create_view(
    parent: NativeWindow,
    insets: StageInsets,
) -> Result<Box<dyn VideoView>, String> {
    #[cfg(target_os = "macos")]
    return Ok(Box::new(crate::platform::macos::MacStage::new(
        parent, insets,
    )?));
    #[cfg(target_os = "windows")]
    return crate::platform::windows::create_view(parent, insets);
    #[cfg(not(any(target_os = "macos", target_os = "windows")))]
    Err("no video view backend on this platform yet".into())
}

/// Maps an unmodified arrow / page key press to a normalized `(from, to)`
/// touch swipe on `(0..1, 0..1)` so keyboard arrows scroll touch UIs on both
/// Android and iOS.
///
/// Modified presses (`Shift+Arrow`, `Alt+Arrow`, `Ctrl/Cmd+Arrow`) return
/// `None` so text-selection and cursor-jump shortcuts keep working as keys.
pub fn scroll_swipe_for_key(ev: KeyEvent) -> Option<((f32, f32), (f32, f32))> {
    if !ev.down || ev.mods.any() {
        return None;
    }
    Some(match ev.key {
        // Scrolling down the page means dragging a finger upward.
        Key::Down => ((0.5, 0.68), (0.5, 0.32)),
        Key::Up => ((0.5, 0.32), (0.5, 0.68)),
        Key::PageDown => ((0.5, 0.80), (0.5, 0.20)),
        Key::PageUp => ((0.5, 0.20), (0.5, 0.80)),
        // Horizontal paging / carousels; Left starts at 0.22 so it never
        // triggers iOS's x = 0.0 left-edge Back gesture.
        Key::Right => ((0.78, 0.5), (0.22, 0.5)),
        Key::Left => ((0.22, 0.5), (0.78, 0.5)),
        _ => return None,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn press(key: Key, mods: Modifiers) -> KeyEvent {
        KeyEvent {
            key,
            mods,
            down: true,
        }
    }

    #[test]
    fn plain_arrow_keys_map_to_natural_scroll_swipes() {
        let down = scroll_swipe_for_key(press(Key::Down, Modifiers::default())).unwrap();
        assert!(
            down.1 .1 < down.0 .1,
            "Down arrow drags upward to scroll down"
        );

        let up = scroll_swipe_for_key(press(Key::Up, Modifiers::default())).unwrap();
        assert!(up.1 .1 > up.0 .1, "Up arrow drags downward to scroll up");

        let right = scroll_swipe_for_key(press(Key::Right, Modifiers::default())).unwrap();
        assert!(right.1 .0 < right.0 .0, "Right arrow drags leftward");

        let left = scroll_swipe_for_key(press(Key::Left, Modifiers::default())).unwrap();
        assert!(left.1 .0 > left.0 .0, "Left arrow drags rightward");
        assert!(
            left.0 .0 > 0.1,
            "Left arrow must stay clear of the x = 0.0 iOS Back edge"
        );
    }

    #[test]
    fn modified_or_released_arrow_keys_do_not_scroll() {
        let shifted = Modifiers {
            shift: true,
            ..Modifiers::default()
        };
        assert_eq!(scroll_swipe_for_key(press(Key::Down, shifted)), None);
        assert_eq!(
            scroll_swipe_for_key(KeyEvent {
                key: Key::Down,
                mods: Modifiers::default(),
                down: false,
            }),
            None
        );
    }
}
