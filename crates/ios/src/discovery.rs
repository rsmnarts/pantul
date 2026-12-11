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

/// Wireless lockdown domain where iOS stores Wi-Fi sync/debugging toggles.
const WIRELESS_LOCKDOWN_DOMAIN: &str = "com.apple.mobile.wireless_lockdown";

/// Merges raw `(udid, is_usb, network_ip)` rows from `usbmuxd` so a device
/// simultaneously visible over USB and Wi-Fi appears once with both flags set.
fn merge_mux_rows(
    rows: impl IntoIterator<Item = (String, bool, Option<String>)>,
) -> Vec<IosDevice> {
    let mut merged: Vec<IosDevice> = Vec::new();
    for (udid, is_usb, net_ip) in rows {
        if let Some(existing) = merged.iter_mut().find(|d| d.udid == udid) {
            existing.usb |= is_usb;
            if let Some(ip) = net_ip {
                existing.wireless = true;
                if existing.network_ip.is_none() {
                    existing.network_ip = Some(ip);
                }
            }
        } else {
            let wireless = net_ip.is_some();
            merged.push(IosDevice {
                udid,
                name: None,
                model: None,
                ios: None,
                usb: is_usb,
                wireless,
                network_ip: net_ip,
                paired: false,
                wifi_enabled: wireless,
            });
        }
    }
    merged
}

/// Lists the iOS devices usbmuxd knows about (merging USB and Wi-Fi entries
/// for the same UDID and checking local pair-record presence).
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
        let raw_devices = conn
            .get_devices()
            .await
            .map_err(|e| format!("usbmuxd devices: {e}"))?;
        let mut devices = merge_mux_rows(raw_devices.into_iter().map(|d| {
            let (is_usb, net_ip) = match d.connection_type {
                Connection::Usb => (true, None),
                Connection::Network(ip) => (false, Some(ip.to_string())),
                Connection::Unknown(_) => (true, None),
            };
            (d.udid, is_usb, net_ip)
        }));
        for d in &mut devices {
            d.paired = conn.get_pair_record(&d.udid).await.is_ok();
        }
        Ok(devices)
    })
}

/// Fills in name / model / iOS version / Wi-Fi lockdown state for a device.
///
/// Prefers the USB transport when both USB and Wi-Fi are present for `udid`,
/// and queries `EnableWifiConnections` inside an authenticated lockdown session
/// when a pair record exists.
pub fn describe(device: &IosDevice) -> IosDevice {
    let Ok(rt) = runtime() else {
        return device.clone();
    };
    rt.block_on(async {
        let mut out = device.clone();
        let Ok(mut conn) = UsbmuxdConnection::default().await else {
            return out;
        };
        let Ok(all) = conn.get_devices().await else {
            return out;
        };
        // Prefer USB transport when plugged in: USB lockdown answers in a few ms.
        let chosen = all
            .iter()
            .find(|d| d.udid == device.udid && matches!(d.connection_type, Connection::Usb))
            .or_else(|| all.iter().find(|d| d.udid == device.udid))
            .cloned();
        let Some(dev) = chosen else {
            return out;
        };
        let pair_record = conn.get_pair_record(&device.udid).await.ok();
        out.paired = pair_record.is_some();

        let provider = dev.to_provider(UsbmuxdAddr::default(), "pantul");
        let Ok(mut lockdown) =
            idevice::services::lockdown::LockdownClient::connect(&provider).await
        else {
            return out;
        };
        let session_started = match &pair_record {
            Some(pr) => lockdown.start_session(pr).await.is_ok(),
            None => false,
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
        if session_started {
            if let Ok(v) = lockdown
                .get_value(
                    Some("EnableWifiConnections"),
                    Some(WIRELESS_LOCKDOWN_DOMAIN),
                )
                .await
            {
                if let Some(b) = v.as_boolean() {
                    out.wifi_enabled = b || out.wireless;
                }
            }
            let _ = lockdown.stop_session().await;
        }
        out
    })
}

/// Enables wireless `usbmuxd` connections (`EnableWifiConnections` and best-effort
/// `EnableWifiDebugging` in `com.apple.mobile.wireless_lockdown`) over a trusted
/// USB lockdown session so the iPhone/iPad stays reachable over Wi-Fi after
/// unplugging the cable.
///
/// Returns `Ok(true)` when Wi-Fi sync was newly enabled, or `Ok(false)` when it
/// was already active on the device.
pub fn enable_wifi_connections(udid: &str) -> Result<bool, String> {
    if !daemon_available() {
        return Err("usbmuxd is not running.".into());
    }
    runtime()?.block_on(async {
        let mut conn = UsbmuxdConnection::default()
            .await
            .map_err(|e| format!("usbmuxd: {e}"))?;
        let all = conn
            .get_devices()
            .await
            .map_err(|e| format!("usbmuxd devices: {e}"))?;
        let dev = all
            .iter()
            .find(|d| d.udid == udid && matches!(d.connection_type, Connection::Usb))
            .or_else(|| all.iter().find(|d| d.udid == udid))
            .cloned()
            .ok_or_else(|| "iPhone/iPad is no longer connected.".to_string())?;
        let pair_record = conn.get_pair_record(udid).await.map_err(|_| {
            "Unlock your iPhone/iPad and tap Trust This Computer on screen first.".to_string()
        })?;

        let provider = dev.to_provider(UsbmuxdAddr::default(), "pantul");
        let mut lockdown = idevice::services::lockdown::LockdownClient::connect(&provider)
            .await
            .map_err(|e| format!("iOS lockdown connect: {e}"))?;
        lockdown
            .start_session(&pair_record)
            .await
            .map_err(|e| format!("iOS lockdown TLS session: {e}"))?;

        let already = lockdown
            .get_value(
                Some("EnableWifiConnections"),
                Some(WIRELESS_LOCKDOWN_DOMAIN),
            )
            .await
            .ok()
            .and_then(|v| v.as_boolean())
            .unwrap_or(false);

        let set_res = lockdown
            .set_value(
                "EnableWifiConnections",
                plist::Value::Boolean(true),
                Some(WIRELESS_LOCKDOWN_DOMAIN),
            )
            .await
            .map_err(|e| format!("enable iOS Wi-Fi connections: {e}"));

        // Best-effort: also turn on wireless debugging domain flag when supported.
        let _ = lockdown
            .set_value(
                "EnableWifiDebugging",
                plist::Value::Boolean(true),
                Some(WIRELESS_LOCKDOWN_DOMAIN),
            )
            .await;

        let _ = lockdown.stop_session().await;
        set_res?;
        Ok(!already)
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

    #[test]
    fn merge_mux_rows_combines_usb_and_network_for_same_udid() {
        let merged = merge_mux_rows(vec![
            ("00008130-AAAA".into(), true, None),
            ("00008130-BBBB".into(), false, Some("192.168.1.50".into())),
            ("00008130-AAAA".into(), false, Some("192.168.1.25".into())),
        ]);
        assert_eq!(merged.len(), 2);
        assert_eq!(merged[0].udid, "00008130-AAAA");
        assert!(merged[0].usb && merged[0].wireless);
        assert_eq!(merged[0].network_ip.as_deref(), Some("192.168.1.25"));
        assert_eq!(merged[0].transport_badge(), "USB + Wi-Fi");

        assert_eq!(merged[1].udid, "00008130-BBBB");
        assert!(!merged[1].usb && merged[1].wireless);
        assert_eq!(merged[1].transport_badge(), "Wi-Fi");
    }
}
