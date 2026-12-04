//! iOS device discovery over usbmuxd.
//!
//! usbmuxd ships with macOS; on Windows it comes from Apple Devices / iTunes.
//! Discovery is the one part of the iOS path that can be exercised without a
//! paired device, so it lives on its own.

use idevice::usbmuxd::{Connection, UsbmuxdAddr, UsbmuxdConnection};
#[cfg(not(unix))]
use std::time::Duration;

use idevice::IdeviceService;

use crate::IosDevice;

/// usbmuxd's address, per platform (the crate's own default matches this).
pub fn daemon_available() -> bool {
    #[cfg(unix)]
    {
        std::path::Path::new("/var/run/usbmuxd").exists()
    }
    #[cfg(not(unix))]
    {
        std::net::TcpStream::connect_timeout(
            &"127.0.0.1:27015".parse().expect("literal address"),
            Duration::from_millis(300),
        )
        .is_ok()
    }
}

fn runtime() -> Result<tokio::runtime::Runtime, String> {
    tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .map_err(|e| format!("tokio runtime: {e}"))
}

/// Lists the iOS devices usbmuxd knows about (USB and Wi-Fi).
///
/// `idevice` is tokio-based; this blocks, because the rest of the app is
/// synchronous.
pub fn list_devices() -> Result<Vec<IosDevice>, String> {
    if !daemon_available() {
        return Err(
            "usbmuxd is not running. macOS includes it; on Windows install Apple Devices.".into(),
        );
    }
    runtime()?.block_on(async {
        let mut conn = UsbmuxdConnection::default()
            .await
            .map_err(|e| format!("usbmuxd: {e}"))?;
        let devices = conn
            .get_devices()
            .await
            .map_err(|e| format!("usbmuxd devices: {e}"))?;
        // Only discovery happens here: `describe` runs its own runtime, and
        // nesting one inside another panics.
        Ok(devices
            .into_iter()
            .map(|d| IosDevice {
                udid: d.udid,
                name: None,
                model: None,
                ios: None,
                wireless: matches!(d.connection_type, Connection::Network(_)),
            })
            .collect())
    })
}

/// Fills in name / model / iOS version for a device (needs pairing).
///
/// A device that has not been trusted yet answers nothing, so this is best
/// effort and never blocks the picker.
pub fn describe(device: &IosDevice) -> IosDevice {
    let Ok(rt) = runtime() else {
        return device.clone();
    };
    rt.block_on(async {
        let mut out = device.clone();
        let Ok(mut conn) = UsbmuxdConnection::default().await else {
            return out;
        };
        // The provider fetches the pairing record from usbmuxd itself; an
        // unpaired device makes the lockdown connection below fail instead.
        let Ok(dev) = conn.get_device(&device.udid).await else {
            return out;
        };
        let provider = dev.to_provider(UsbmuxdAddr::default(), "pantul");
        let Ok(mut lockdown) =
            idevice::services::lockdown::LockdownClient::connect(&provider).await
        else {
            return out;
        };
        if let Ok(v) = lockdown.get_value(Some("DeviceName"), None).await {
            out.name = v.as_string().map(str::to_string);
        }
        if let Ok(v) = lockdown.get_value(Some("ProductType"), None).await {
            out.model = v.as_string().map(str::to_string);
        }
        if let Ok(v) = lockdown.get_value(Some("ProductVersion"), None).await {
            out.ios = v.as_string().map(str::to_string);
        }
        out
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn listing_reports_a_useful_error_without_a_daemon() {
        // With a daemon present the list simply succeeds; both outcomes are
        // valid. What matters is that a missing daemon produces guidance
        // rather than a raw io error.
        match list_devices() {
            Ok(devices) => {
                for d in devices {
                    assert!(!d.udid.is_empty(), "udid must be present");
                }
            }
            Err(e) => assert!(
                e.contains("usbmuxd") || e.contains("Apple Devices"),
                "unhelpful error: {e}"
            ),
        }
    }

    #[test]
    fn describe_returns_the_device_unchanged_when_unpaired() {
        let d = IosDevice {
            udid: "00008120-000000000000000E".into(),
            ..Default::default()
        };
        let out = describe(&d);
        assert_eq!(out.udid, d.udid);
    }
}
