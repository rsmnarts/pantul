//! The "just connect" flow: run the plan until a device is usable.
//!
//! Everything here talks to the ADB server. The decisions live in
//! [`crate::connect`]; this module only performs them.

use std::path::Path;

use crate::client::{AdbClient, Serial};
use crate::connect::{plan, usb_wireless_candidates, Help, Next};
use crate::devices::{AdbDevice, Connection};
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
/// `tcpip` switch already ran during the current USB attachment, so it is not
/// repeated every refresh.
pub fn auto_connect(
    client: &AdbClient,
    dir: &Path,
    armed: &mut Vec<String>,
    attempts: u8,
) -> Outcome {
    auto_connect_with_busy(client, dir, armed, &[], attempts).0
}

/// Like [`auto_connect`], plus `busy_serials` (devices currently streaming an
/// active USB mirror whose `adbd` must not be restarted mid-stream) and returns
/// `(Outcome, newly_armed_endpoint)` when a USB device was newly bridged to Wi-Fi.
pub fn auto_connect_with_busy(
    client: &AdbClient,
    dir: &Path,
    armed: &mut Vec<String>,
    busy_serials: &[String],
    attempts: u8,
) -> (Outcome, Option<String>) {
    let mut remembered = remember::load(dir);
    let mut newly_armed: Option<String> = None;

    for _ in 0..attempts.max(1) {
        let snap = snapshot(client);

        // Forget armed flags for USB cables that have since been unplugged so
        // re-plugging later (e.g. on a different Wi-Fi LAN) re-arms cleanly.
        armed.retain(|s| {
            snap.devices
                .iter()
                .any(|d| d.serial == *s && matches!(d.connection, Connection::Usb))
        });

        // Proactively arm authorized USB phones onto Wi-Fi while idle on the
        // launcher so the user can unplug the cable at any time.
        for usb in usb_wireless_candidates(&snap.devices, armed, busy_serials) {
            if let Some(addr) =
                arm_usb_device_wireless(client, dir, &mut remembered, &snap, &usb, armed)
            {
                newly_armed = Some(addr);
            }
        }

        match plan(&snap.devices, &remembered, &snap.mdns) {
            Next::Ready(serial) => {
                remember_any(dir, &mut remembered, &snap.devices);
                let chosen = newly_armed.clone().unwrap_or(serial);
                return (Outcome::Connected(chosen), newly_armed);
            }
            Next::Authorize(serial) => {
                return (Outcome::NeedsAuthorization(serial), newly_armed);
            }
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
                return (
                    Outcome::NeedsPairingCode {
                        host: service.host,
                        port: service.port,
                    },
                    newly_armed,
                );
            }
            Next::NeedHelp(help) => {
                return (Outcome::NeedsHelp(help), newly_armed);
            }
        }
    }

    (Outcome::NeedsHelp(Help::BadState), newly_armed)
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

/// Bridges a plugged-in USB Android phone onto Wi-Fi when it has a valid LAN IP.
///
/// Checks `wifi_address` *before* touching `tcpip:5555` so phones with Wi-Fi
/// turned off never suffer a useless `adbd` restart, and avoids restarting
/// `adbd` if the phone's LAN IP is already connected in `snap.devices`.
fn arm_usb_device_wireless(
    client: &AdbClient,
    dir: &Path,
    remembered: &mut Remembered,
    snap: &Snapshot,
    usb: &AdbDevice,
    armed: &mut Vec<String>,
) -> Option<String> {
    let s = Serial(&usb.serial);
    let Ok(Some(ip)) = client.wifi_address(&s) else {
        // Not on Wi-Fi right now (or shell unavailable): leave `armed` untouched
        // so turning Wi-Fi on while still plugged in triggers auto-pair automatically.
        return None;
    };

    // Already connected over WifiTcp on this exact LAN IP? Record & mark armed
    // without touching `adbd`.
    if let Some(existing) = snap.devices.iter().find(|d| {
        d.state.is_authorized()
            && matches!(&d.connection, Connection::WifiTcp { host, .. } if host == &ip)
    }) {
        if let Some(ep) = remember::endpoint_of(existing) {
            remembered.upsert(ep);
            remember::save(dir, remembered);
        }
        armed.push(usb.serial.clone());
        return None;
    }

    // Mark armed before switching so even if the LAN blocks client-to-client TCP
    // (guest Wi-Fi AP isolation), we do not restart `adbd` every 2 seconds.
    armed.push(usb.serial.clone());

    match client.switch_usb_to_wifi(&s) {
        Ok((host, port)) => {
            let label = usb.model.clone().or_else(|| Some(usb.serial.clone()));
            let ep = Endpoint::new(host.clone(), port, label);
            let addr = ep.address();
            remembered.upsert(ep);
            remember::save(dir, remembered);
            Some(addr)
        }
        Err(e) => {
            log::debug!("android: auto-arm wireless for {} skipped: {e}", usb.serial);
            None
        }
    }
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

    #[test]
    fn usb_phone_with_wifi_ip_auto_arms_and_persists_endpoint() {
        let dir = temp_dir("usb-auto-arm");
        let fake = FakeAdb::start(HashMap::from([
            (
                "host:devices-l".to_string(),
                frame("R5CX1234          device usb:1-4 model:POCO transport_id:3\n"),
            ),
            ("host:mdns:services".to_string(), frame("")),
            (
                "host:transport:R5CX1234".to_string(),
                crate::client::fake::Reply::Okay,
            ),
            (
                "shell:ip -f inet addr show wlan0 2>/dev/null; ip -f inet addr show wlan1 2>/dev/null@R5CX1234".to_string(),
                crate::client::fake::Reply::Stream(
                    b"    inet 192.168.1.44/24 brd 192.168.1.255 scope global wlan0\n".to_vec(),
                ),
            ),
            (
                "host:connect:192.168.1.44:5555".to_string(),
                frame("connected to 192.168.1.44:5555"),
            ),
        ]));
        let mut armed = Vec::new();
        let (outcome, newly_armed) =
            auto_connect_with_busy(&fake.client(), &dir, &mut armed, &[], 2);
        assert_eq!(newly_armed.as_deref(), Some("192.168.1.44:5555"));
        assert_eq!(outcome, Outcome::Connected("192.168.1.44:5555".into()));
        assert_eq!(armed, vec!["R5CX1234".to_string()]);
        let saved = remember::load(&dir);
        assert_eq!(saved.endpoints.len(), 1);
        assert_eq!(saved.endpoints[0].address(), "192.168.1.44:5555");

        // Busy USB serials (actively mirroring) are never restarted.
        let mut armed_busy = Vec::new();
        let (_, armed_when_busy) = auto_connect_with_busy(
            &fake.client(),
            &dir,
            &mut armed_busy,
            &["R5CX1234".to_string()],
            1,
        );
        assert_eq!(armed_when_busy, None);
        assert!(armed_busy.is_empty());
        let _ = std::fs::remove_dir_all(&dir);
    }
}
