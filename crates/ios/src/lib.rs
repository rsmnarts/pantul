//! Pantul iOS: usbmuxd/CoreDevice pairing, the tunnel (USB + Wi-Fi), the
//! DisplayService stream, CoreDevice HID control, and the pasteboard.
//!
//! Implemented over the pinned `idevice` crate in Phase 3 (CoreDevice path);
//! the AirPlay receiver fallback lands in Phase 5 (`pantul-airplay`).
//! macOS has usbmuxd built in; Windows gets it from Apple Devices / iTunes.

pub mod autoshot;
pub mod ddi;
pub mod discovery;
pub mod hid;
pub mod live;
pub mod pasteboard;
pub mod session;
pub mod stream;

pub use discovery::{daemon_available, describe, list_devices};
pub use session::{start_session, StartError};
pub use stream::{HevcFrameSource, IosSession, PacketSource, ReplaySource};

/// One iOS device as the picker shows it.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct IosDevice {
    /// The UDID (24 or 40 hex chars) — the stable device id.
    pub udid: String,
    pub name: Option<String>,
    pub model: Option<String>,
    pub ios: Option<String>,
    pub wireless: bool,
}
