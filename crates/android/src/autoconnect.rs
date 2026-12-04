//! The "just connect" flow: run the plan until a device is usable.
//!
//! Everything here talks to the ADB server. The decisions live in
//! [`crate::connect`]; this module only performs them.

use std::path::Path;

use crate::client::{AdbClient, Serial};
use crate::connect::{plan, should_arm_wireless, Help, Next};
use crate::devices::AdbDevice;
use crate::remember::{self, Endpoint, Remembered};
use crate::wireless::Reply;

/// How a connect attempt ended.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Outcome {
    /// The device is ready; the serial can be mirrored.
    Connected(String),
    /// The user must approve the RSA key on the phone.
    NeedsAuthorization(String),
    /// A six-digit pairing code is needed; the service is where to send it.
    NeedsPairingCode { host: String, port: u16 },
    /// Nothing worked. The caller turns this into a sentence, so no English
    /// prose leaks into a localised UI.
    NeedsHelp(Help),
}

/// Devices and mDNS services, already read by the caller.
///
/// Passing them in keeps this function testable and keeps a refresh to a single
/// `adb devices` call in the common case.
pub struct Snapshot {
    pub devices: Vec<AdbDevice>,
    pub mdns: Vec<crate::wireless::MdnsService>,
}

/// Reads the current device list and mDNS services.
pub fn snapshot(client: &AdbClient) -> Snapshot {
    let devices = client
        .devices_l()
        .map(|t| crate::devices::parse_list(&t))
        .unwrap_or_default();
    // mDNS is a nicety: a failure here must not hide a working USB device.
    let mdns = client.mdns_services().unwrap_or_default();
    Snapshot { devices, mdns }
}

/// Runs the plan until something happens, limited to a few attempts so a
/// broken network cannot hang the launcher.
///
/// `dir` is where remembered addresses are kept; `armed` records serials whose
/// `tcpip` switch already ran, so it is not repeated every refresh.
pub fn auto_connect(
    client: &AdbClient,
    dir: &Path,
    armed: &mut Vec<String>,
    attempts: u8,
) -> Outcome {
    let mut remembered = remember::load(dir);

    for _ in 0..attempts.max(1) {
        let snap = snapshot(client);
        match plan(&snap.devices, &remembered, &snap.mdns) {
            Next::Ready(serial) => {
                remember_any(dir, &mut remembered, &snap.devices);
                return Outcome::Connected(serial);
            }
            Next::Authorize(serial) => return Outcome::NeedsAuthorization(serial),
            Next::Reconnect(endpoint) => {
                // A failed reconnect forgets the address, so the next refresh
                // does not waste time on it again.
                if connect_endpoint(client, &endpoint) {
                    continue;
                }
                remembered.remove(&endpoint.address());
                remember::save(dir, &remembered);
                continue;
            }
            Next::ConnectService(service) => {
                let endpoint = Endpoint::new(
                    service.host.clone(),
                    service.port,
                    service.name.clone().into(),
                );
                if connect_endpoint(client, &endpoint) {
                    continue;
                }
                continue;
            }
            Next::PairWithCode(service) => {
                return Outcome::NeedsPairingCode {
                    host: service.host,
                    port: service.port,
                }
            }
            Next::NeedHelp(help) => {
                // Before giving up, make a plugged-in phone wireless: that is
                // the fix for the most common "I have to replug the cable".
                if let Some(serial) = should_arm_wireless(&snap.devices) {
                    if !armed.contains(&serial) {
                        armed.push(serial.clone());
                        if arm_wireless(client, &serial) {
                            continue;
                        }
                    }
                }
                return Outcome::NeedsHelp(help);
            }
        }
    }

    Outcome::NeedsHelp(Help::BadState)
}

/// How long a single reconnect attempt may take.
///
/// Short on purpose: the launcher refreshes every two seconds, and an address
/// that needs longer than this is almost always simply gone.
const RECONNECT_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(4);

/// Connects to one address. True when the ADB server accepted it.
fn connect_endpoint(client: &AdbClient, endpoint: &Endpoint) -> bool {
    matches!(
        client.connect_device_with(&endpoint.host, endpoint.port, RECONNECT_TIMEOUT),
        Ok(Reply::Ok(_))
    )
}

/// Switches a USB device to TCP mode and connects to its Wi-Fi address.
fn arm_wireless(client: &AdbClient, serial: &str) -> bool {
    let s = Serial(serial);
    // The port must be one the phone keeps after `adb tcpip`.
    if client.tcpip(&s, crate::wireless::TCPIP_PORT).is_err() {
        return false;
    }
    // adbd restarts; give it a moment before asking for its address.
    std::thread::sleep(std::time::Duration::from_millis(1500));
    let Ok(Some(ip)) = client.wifi_address(&s) else {
        return false;
    };
    matches!(
        client.connect_device(&ip, crate::wireless::TCPIP_PORT),
        Ok(Reply::Ok(_))
    )
}

/// Persists every wireless address in `devices`, so a later refresh can retry
/// it without the user typing anything.
fn remember_any(dir: &Path, list: &mut Remembered, devices: &[AdbDevice]) {
    let mut changed = false;
    for d in devices {
        if let Some(e) = remember::endpoint_of(d) {
            if list.endpoints.first().map(Endpoint::address) != Some(e.address()) {
                list.upsert(e);
                changed = true;
            }
        }
    }
    if changed {
        remember::save(dir, list);
    }
}

/// Pairing needs the code from the phone, which only the UI can ask for.
pub fn pair_with_code(
    client: &AdbClient,
    dir: &Path,
    host: &str,
    port: u16,
    code: &str,
) -> Result<(), String> {
    if !crate::wireless::valid_pair_code(code) {
        return Err("The pairing code is six digits.".into());
    }
    match client.pair(host, port, code) {
        Ok(Reply::Ok(_)) => {}
        Ok(Reply::Failed(reason)) => return Err(format!("Pairing failed: {reason}")),
        Err(e) => return Err(format!("Pairing failed: {e}")),
    }
    // Pairing usually moves the phone to a new port; the connect attempt in
    // the next refresh picks it up from mDNS or from this address.
    let mut remembered = remember::load(dir);
    remembered.upsert(Endpoint::new(host, port, None));
    remember::save(dir, &remembered);
    // Try the same address once: on many phones the connect port is adjacent
    // and the server accepts immediately.
    let _ = client.connect_device(host, port);
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::client::fake::{frame, FakeAdb};
    use std::collections::HashMap;

    fn temp_dir(tag: &str) -> std::path::PathBuf {
        let dir =
            std::env::temp_dir().join(format!("pantul-autoconnect-{tag}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn a_ready_device_is_returned_without_extra_requests() {
        let fake = FakeAdb::start(HashMap::from([(
            "host:devices-l".to_string(),
            frame("R5CX1234          device usb:1-4 model:POCO transport_id:3\n"),
        )]));
        let dir = temp_dir("ready");
        let mut armed = Vec::new();
        let outcome = auto_connect(&fake.client(), &dir, &mut armed, 3);
        assert_eq!(outcome, Outcome::Connected("R5CX1234".into()));
        // No connect attempt was needed.
        assert!(fake
            .requests()
            .iter()
            .all(|r| !r.starts_with("host:connect")));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn an_unauthorized_phone_asks_for_approval() {
        let fake = FakeAdb::start(HashMap::from([(
            "host:devices-l".to_string(),
            frame("R5CX1234          unauthorized usb:1-4\n"),
        )]));
        let dir = temp_dir("unauth");
        let mut armed = Vec::new();
        assert_eq!(
            auto_connect(&fake.client(), &dir, &mut armed, 2),
            Outcome::NeedsAuthorization("R5CX1234".into())
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_remembered_address_is_retried_and_then_forgotten() {
        let dir = temp_dir("remembered");
        let mut list = Remembered::default();
        list.upsert(Endpoint::new("192.168.1.20", 5555, None));
        remember::save(&dir, &list);

        let fake = FakeAdb::start(HashMap::from([
            ("host:devices-l".to_string(), frame("")),
            (
                "host:connect:192.168.1.20:5555".to_string(),
                frame("failed to connect to 192.168.1.20:5555"),
            ),
        ]));
        let mut armed = Vec::new();
        let outcome = auto_connect(&fake.client(), &dir, &mut armed, 2);
        assert_eq!(outcome, Outcome::NeedsHelp(Help::NothingFound));
        // The dead address is gone, so the next refresh is not slowed by it.
        assert!(remember::load(&dir).is_empty());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_pairing_service_asks_for_the_code() {
        let fake = FakeAdb::start(HashMap::from([
            ("host:devices-l".to_string(), frame("")),
            (
                "host:mdns:services".to_string(),
                frame("x\t_adb-tls-pairing._tcp\t192.168.1.20:37099"),
            ),
        ]));
        let dir = temp_dir("pairing");
        let mut armed = Vec::new();
        assert_eq!(
            auto_connect(&fake.client(), &dir, &mut armed, 2),
            Outcome::NeedsPairingCode {
                host: "192.168.1.20".into(),
                port: 37099
            }
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn an_already_paired_service_is_connected_directly() {
        let dir = temp_dir("direct");
        let fake = FakeAdb::start(HashMap::from([
            ("host:devices-l".to_string(), frame("")),
            (
                "host:mdns:services".to_string(),
                frame("x\t_adb-tls-connect._tcp\t192.168.1.20:41234"),
            ),
            (
                "host:connect:192.168.1.20:41234".to_string(),
                frame("connected to 192.168.1.20:41234"),
            ),
            (
                "host:devices-l".to_string(),
                frame("192.168.1.20:41234 device model:POCO\n"),
            ),
        ]));
        let mut armed = Vec::new();
        assert_eq!(
            auto_connect(&fake.client(), &dir, &mut armed, 3),
            Outcome::Connected("192.168.1.20:41234".into())
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn nothing_at_all_explains_both_ways_in() {
        let fake = FakeAdb::start(HashMap::from([
            ("host:devices-l".to_string(), frame("")),
            ("host:mdns:services".to_string(), frame("")),
        ]));
        let dir = temp_dir("nothing");
        let mut armed = Vec::new();
        let outcome = auto_connect(&fake.client(), &dir, &mut armed, 1);
        // The caller names both paths; the crate only says which situation
        // it is in, so the text can be translated.
        assert_eq!(outcome, Outcome::NeedsHelp(Help::NothingFound));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_short_pair_code_is_refused_before_asking_the_server() {
        let fake = FakeAdb::start(HashMap::new());
        let dir = temp_dir("code");
        let err = pair_with_code(&fake.client(), &dir, "192.168.1.20", 37099, "123").unwrap_err();
        assert!(err.contains("six digits"));
        assert!(fake.requests().is_empty(), "no request was made");
        let _ = std::fs::remove_dir_all(&dir);
    }
}
