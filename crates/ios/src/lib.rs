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

pub use discovery::{daemon_available, describe, enable_wifi_connections, list_devices};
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
    /// Attached via physical USB cable (`Connection::Usb`).
    pub usb: bool,
    /// Reachable via wireless `usbmuxd` (`Connection::Network`).
    pub wireless: bool,
    /// LAN IP address reported by `usbmuxd` when `wireless` is true.
    pub network_ip: Option<String>,
    /// True when `usbmuxd` holds a trusted pairing record for this UDID.
    pub paired: bool,
    /// True when `com.apple.mobile.wireless_lockdown` (`EnableWifiConnections`)
    /// is enabled on the device.
    pub wifi_enabled: bool,
}

impl IosDevice {
    /// Human-readable transport badge (`"USB + Wi-Fi"`, `"Wi-Fi"`, `"USB · Wi-Fi Ready"`, `"USB"`).
    pub fn transport_badge(&self) -> &'static str {
        match (self.usb, self.wireless, self.wifi_enabled) {
            (true, true, _) => "USB + Wi-Fi",
            (false, true, _) => "Wi-Fi",
            (true, false, true) => "USB · Wi-Fi On",
            _ => "USB",
        }
    }
}
