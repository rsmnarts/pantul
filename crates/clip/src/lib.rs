//! Pantul clipboard: desktop clipboard access plus the device routes and the
//! two-way sync engine.
//!
//! Device routes: the scrcpy control protocol on Android (Phase 2), the
//! developer pasteboard sync service on iOS (Phase 4, keystroke fallback).

/// One clipboard payload (text first; images come later).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ClipItem {
    pub text: String,
}

/// Reads text from the desktop clipboard.
pub fn desktop_get_text() -> Result<String, String> {
    arboard::Clipboard::new()
        .and_then(|mut c| c.get_text())
        .map_err(|e| e.to_string())
}

/// Writes text to the desktop clipboard.
pub fn desktop_set_text(text: &str) -> Result<(), String> {
    arboard::Clipboard::new()
        .and_then(|mut c| c.set_text(text.to_string()))
        .map_err(|e| e.to_string())
}

/// One connected device's clipboard, implemented per platform.
pub trait DeviceClipboard: Send {
    fn get(&self) -> Result<ClipItem, String>;
    fn set(&self, item: &ClipItem) -> Result<(), String>;
}

/// Sync direction for one step of the engine.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Direction {
    DesktopToDevice,
    DeviceToDesktop,
}

/// Two-way sync state (Phase 2/4 wires the routes in).
#[derive(Debug, Default)]
pub struct ClipSync {
    /// None = sync off; Some = the direction currently enabled.
    pub direction: Option<Direction>,
}

impl ClipSync {
    pub fn new(direction: Option<Direction>) -> Self {
        Self { direction }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sync_direction_roundtrip() {
        let s = ClipSync::new(Some(Direction::DesktopToDevice));
        assert_eq!(s.direction, Some(Direction::DesktopToDevice));
        assert_eq!(ClipSync::default().direction, None);
    }
}
