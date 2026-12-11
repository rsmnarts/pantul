//! Wireless endpoints worth remembering.
//!
//! A phone that was reachable at `192.168.1.20:41234` yesterday is usually at
//! the same address today. Remembering it turns "plug the cable in again" into
//! a silent retry.
//!
//! Endpoints are keyed by host and port, labelled with whatever name the phone
//! advertised, and written beside the settings file so a reinstall keeps them.

use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use crate::devices::AdbDevice;

/// One address that worked before.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Endpoint {
    pub host: String,
    pub port: u16,
    /// The phone's model or mDNS name, so the list is readable.
    #[serde(default)]
    pub label: Option<String>,
}

impl Endpoint {
    pub fn new(host: impl Into<String>, port: u16, label: Option<String>) -> Self {
        Self {
            host: host.into(),
            port,
            label,
        }
    }

    pub fn address(&self) -> String {
        format!("{}:{}", self.host, self.port)
    }
}

/// Everything remembered, newest first.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Remembered {
    #[serde(default)]
    pub endpoints: Vec<Endpoint>,
}

/// How many addresses to keep: enough for a phone that moves between two
/// networks, few enough that a stale list never slows a refresh down.
pub const MAX_ENDPOINTS: usize = 6;

impl Remembered {
    /// Adds an endpoint, moving it to the front and dropping duplicates.
    pub fn upsert(&mut self, endpoint: Endpoint) {
        self.endpoints.retain(|e| e.address() != endpoint.address());
        self.endpoints.insert(0, endpoint);
        self.endpoints.truncate(MAX_ENDPOINTS);
    }

    /// Forgets an address that no longer works.
    pub fn remove(&mut self, address: &str) {
        self.endpoints.retain(|e| e.address() != address);
    }

    pub fn is_empty(&self) -> bool {
        self.endpoints.is_empty()
    }
}

/// `remembered-devices.json` beside `settings.json`.
pub fn path_in(dir: &Path) -> PathBuf {
    dir.join("remembered-devices.json")
}

/// Reads the remembered list; a missing or unreadable file means "none".
pub fn load(dir: &Path) -> Remembered {
    std::fs::read(path_in(dir))
        .ok()
        .and_then(|b| serde_json::from_slice(&b).ok())
        .unwrap_or_default()
}

/// Writes the list; false when the directory cannot be created or written.
pub fn save(dir: &Path, list: &Remembered) -> bool {
    if std::fs::create_dir_all(dir).is_err() {
        return false;
    }
    let body = serde_json::to_vec_pretty(list).unwrap_or_default();
    std::fs::write(path_in(dir), body).is_ok()
}

/// The endpoint a device is reachable at, when its serial carries an address.
///
/// An mDNS wireless-debugging serial (`adb-R5CX1234-abcd._adb-tls-connect._tcp`)
/// names a service, not an address, so it yields nothing here: the address has
/// to come from the mDNS list instead.
pub fn endpoint_of(device: &AdbDevice) -> Option<Endpoint> {
    use crate::devices::Connection;
    match &device.connection {
        Connection::WifiTcp { host, port } => {
            Some(Endpoint::new(host.clone(), *port, device.model.clone()))
        }
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::devices::{AdbDevice, Connection, DeviceState};

    fn temp_dir(tag: &str) -> PathBuf {
        let dir =
            std::env::temp_dir().join(format!("pantul-remember-{tag}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        dir
    }

    fn device(serial: &str, connection: Connection) -> AdbDevice {
        AdbDevice {
            serial: serial.into(),
            state: DeviceState::Device,
            connection,
            model: Some("POCO".into()),
            product: None,
            device_code: None,
            transport_id: None,
        }
    }

    #[test]
    fn an_endpoint_round_trips_through_the_file() {
        let dir = temp_dir("roundtrip");
        let mut list = Remembered::default();
        list.upsert(Endpoint::new("192.168.1.20", 41234, Some("POCO".into())));
        assert!(save(&dir, &list));

        let loaded = load(&dir);
        assert_eq!(loaded, list);
        assert_eq!(loaded.endpoints[0].address(), "192.168.1.20:41234");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_missing_file_means_no_endpoints() {
        // First run must not be an error.
        let dir = temp_dir("missing");
        assert!(load(&dir).is_empty());
    }

    #[test]
    fn the_newest_endpoint_comes_first_without_duplicates() {
        let mut list = Remembered::default();
        list.upsert(Endpoint::new("10.0.0.5", 5555, None));
        list.upsert(Endpoint::new("10.0.0.6", 5555, None));
        // Re-adding an address moves it to the front, it does not duplicate.
        list.upsert(Endpoint::new("10.0.0.5", 5555, None));
        assert_eq!(list.endpoints.len(), 2);
        assert_eq!(list.endpoints[0].host, "10.0.0.5");
    }

    #[test]
    fn the_list_is_bounded() {
        // A phone that changes address often must not grow the file forever.
        let mut list = Remembered::default();
        for i in 0..MAX_ENDPOINTS * 2 {
            list.upsert(Endpoint::new(format!("10.0.0.{i}"), 5555, None));
        }
        assert_eq!(list.endpoints.len(), MAX_ENDPOINTS);
        assert_eq!(
            list.endpoints[0].host,
            format!("10.0.0.{}", MAX_ENDPOINTS * 2 - 1)
        );
    }

    #[test]
    fn a_dead_address_can_be_forgotten() {
        let mut list = Remembered::default();
        list.upsert(Endpoint::new("10.0.0.5", 5555, None));
        list.remove("10.0.0.5:5555");
        assert!(list.is_empty());
    }

    #[test]
    fn a_tcp_device_yields_its_address() {
        let d = device(
            "192.168.1.20:5555",
            Connection::WifiTcp {
                host: "192.168.1.20".into(),
                port: 5555,
            },
        );
        let e = endpoint_of(&d).unwrap();
        assert_eq!(e.address(), "192.168.1.20:5555");
        assert_eq!(e.label.as_deref(), Some("POCO"));
    }

    #[test]
    fn a_usb_device_yields_nothing_to_remember() {
        let d = device("R5CX1234", Connection::Usb);
        assert!(endpoint_of(&d).is_none());
    }
}
