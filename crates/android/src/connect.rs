//! Getting a phone connected with as little user effort as possible.
//!
//! The steps already exist in [`crate::wireless`]; what was missing is a plan
//! that decides *which* step to take, without asking the user to know. The
//! decision is pure and tested; the I/O around it lives in the caller.
//!
//! Two separate questions:
//!
//! - [`plan`]: what should happen this refresh, so the list is usable.
//! - [`should_arm_wireless`]: should a plugged-in phone be switched to Wi-Fi
//!   so it never needs the cable again.

use crate::devices::{AdbDevice, Connection, DeviceState};
use crate::remember::{Endpoint, Remembered};
use crate::wireless::{MdnsService, CONNECT_SERVICE, PAIRING_SERVICE};

/// What the app should do next.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Next {
    /// A device is usable; the user can press Connect.
    Ready(String),
    /// Connect to this remembered address, then re-plan.
    Reconnect(Endpoint),
    /// USB debugging is on but the key was not accepted on the phone.
    Authorize(String),
    /// Wireless debugging is set up and announcing itself: connect, no code.
    ConnectService(MdnsService),
    /// Wireless debugging is on but not paired: ask for the six-digit code.
    PairWithCode(MdnsService),
    /// Nothing usable; the message says exactly what to do.
    NeedHelp(Help),
}

/// Why nothing could be connected, in terms a non-technical user can act on.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Help {
    /// No device anywhere: explain both paths.
    NothingFound,
    /// Devices exist but none can mirror.
    BadState,
}

/// Decides the next step from what discovery found.
///
/// `remembered` is the persisted address list and `mdns` what the ADB server
/// saw on the local network this refresh.
pub fn plan(devices: &[AdbDevice], remembered: &Remembered, mdns: &[MdnsService]) -> Next {
    // 1. Something already works, wireless first so a plugged-in cable does
    //    not keep the user tied to it.
    if let Some(d) = devices
        .iter()
        .find(|d| d.state.is_authorized() && d.connection.is_wireless())
    {
        return Next::Ready(d.serial.clone());
    }
    if let Some(d) = devices.iter().find(|d| d.state.is_authorized()) {
        return Next::Ready(d.serial.clone());
    }

    // 2. A cable is in but the phone has not accepted the key. This is the
    //    most common first-run stumble, so it is named before anything else.
    if let Some(d) = devices
        .iter()
        .find(|d| d.state == DeviceState::Unauthorized)
    {
        return Next::Authorize(d.serial.clone());
    }

    // 3. A wireless address that dropped: retry it rather than make the user
    //    retype what already worked.
    if let Some(e) = devices
        .iter()
        .filter(|d| matches!(d.state, DeviceState::Offline | DeviceState::Connecting))
        .find_map(crate::remember::endpoint_of)
    {
        return Next::Reconnect(e);
    }

    // 4. Wireless debugging announcing itself. A connect service needs no
    //    code, so it is preferred over pairing.
    if let Some(s) = mdns.iter().find(|s| s.kind.starts_with(CONNECT_SERVICE)) {
        return Next::ConnectService(s.clone());
    }
    if let Some(s) = mdns.iter().find(|s| s.kind.starts_with(PAIRING_SERVICE)) {
        return Next::PairWithCode(s.clone());
    }

    // 5. A remembered address from a previous run.
    if let Some(e) = remembered.endpoints.first() {
        return Next::Reconnect(e.clone());
    }

    if devices.is_empty() {
        Next::NeedHelp(Help::NothingFound)
    } else {
        Next::NeedHelp(Help::BadState)
    }
}

/// Authorized USB devices that are candidates for automatic Wi-Fi arming.
///
/// Skips any USB serial already represented via Android 11+ wireless TLS mDNS
/// (`adb-<serial>-*._adb-tls-connect._tcp`), already armed during this USB
/// attachment, or currently streaming an active USB mirror (`busy`).
pub fn usb_wireless_candidates(
    devices: &[AdbDevice],
    armed: &[String],
    busy: &[String],
) -> Vec<AdbDevice> {
    devices
        .iter()
        .filter(|d| d.state.is_authorized() && matches!(d.connection, Connection::Usb))
        .filter(|d| !armed.contains(&d.serial) && !busy.contains(&d.serial))
        .filter(|usb| {
            !devices.iter().any(|w| {
                w.state.is_authorized()
                    && matches!(
                        &w.connection,
                        Connection::WifiTls { serialno: Some(sn) } if sn == &usb.serial
                    )
            })
        })
        .cloned()
        .collect()
}

/// First USB candidate when no wireless device is present yet (legacy helper).
pub fn should_arm_wireless(devices: &[AdbDevice]) -> Option<String> {
    let has_wireless = devices
        .iter()
        .any(|d| d.state.is_authorized() && d.connection.is_wireless());
    if has_wireless {
        return None;
    }
    usb_wireless_candidates(devices, &[], &[])
        .into_iter()
        .next()
        .map(|d| d.serial)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn device(serial: &str, state: DeviceState, connection: Connection) -> AdbDevice {
        AdbDevice {
            serial: serial.into(),
            state,
            connection,
            model: Some("POCO".into()),
            product: None,
            device_code: None,
            transport_id: None,
        }
    }

    fn service(kind: &str, host: &str, port: u16) -> MdnsService {
        MdnsService {
            name: "adb-R5CX-abcd".into(),
            kind: kind.into(),
            host: host.into(),
            port,
        }
    }

    #[test]
    fn a_ready_device_means_do_nothing() {
        let devices = vec![device("R5CX1234", DeviceState::Device, Connection::Usb)];
        assert_eq!(
            plan(&devices, &Remembered::default(), &[]),
            Next::Ready("R5CX1234".into())
        );
    }

    #[test]
    fn a_wireless_device_is_preferred_over_the_cable() {
        // Otherwise the user stays plugged in even though Wi-Fi already works.
        let devices = vec![
            device("R5CX1234", DeviceState::Device, Connection::Usb),
            device(
                "192.168.1.20:5555",
                DeviceState::Device,
                Connection::WifiTcp {
                    host: "192.168.1.20".into(),
                    port: 5555,
                },
            ),
        ];
        assert_eq!(
            plan(&devices, &Remembered::default(), &[]),
            Next::Ready("192.168.1.20:5555".into())
        );
    }

    #[test]
    fn an_unauthorized_phone_asks_for_the_allow_tap() {
        let devices = vec![device(
            "R5CX1234",
            DeviceState::Unauthorized,
            Connection::Usb,
        )];
        assert_eq!(
            plan(&devices, &Remembered::default(), &[]),
            Next::Authorize("R5CX1234".into())
        );
    }

    #[test]
    fn a_dropped_wireless_device_is_retried_at_its_own_address() {
        // Wi-Fi drops constantly; the address is what the user should not have
        // to type again.
        let devices = vec![device(
            "192.168.1.20:5555",
            DeviceState::Offline,
            Connection::WifiTcp {
                host: "192.168.1.20".into(),
                port: 5555,
            },
        )];
        assert_eq!(
            plan(&devices, &Remembered::default(), &[]),
            Next::Reconnect(Endpoint::new("192.168.1.20", 5555, Some("POCO".into())))
        );
    }

    #[test]
    fn wireless_debugging_that_is_already_paired_connects_first() {
        let mdns = vec![service("_adb-tls-connect._tcp", "192.168.1.20", 41234)];
        assert!(matches!(
            plan(&[], &Remembered::default(), &mdns),
            Next::ConnectService(_)
        ));
    }

    #[test]
    fn a_pairing_service_asks_for_the_code() {
        let mdns = vec![service("_adb-tls-pairing._tcp", "192.168.1.20", 37099)];
        assert!(matches!(
            plan(&[], &Remembered::default(), &mdns),
            Next::PairWithCode { .. }
        ));
    }

    #[test]
    fn a_remembered_address_is_tried_before_giving_up() {
        let mut remembered = Remembered::default();
        remembered.upsert(Endpoint::new("192.168.1.20", 5555, None));
        assert_eq!(
            plan(&[], &remembered, &[]),
            Next::Reconnect(Endpoint::new("192.168.1.20", 5555, None))
        );
    }

    #[test]
    fn mdns_beats_a_stale_remembered_address() {
        // A phone that moved networks announces its new address; the old one
        // in the file must not win.
        let mut remembered = Remembered::default();
        remembered.upsert(Endpoint::new("10.9.9.9", 5555, None));
        let mdns = vec![service("_adb-tls-connect._tcp", "192.168.1.20", 41234)];
        assert!(matches!(
            plan(&[], &remembered, &mdns),
            Next::ConnectService(_)
        ));
    }

    #[test]
    fn nothing_anywhere_explains_both_ways_in() {
        assert_eq!(
            plan(&[], &Remembered::default(), &[]),
            Next::NeedHelp(Help::NothingFound)
        );
    }

    #[test]
    fn a_device_in_a_bad_state_is_reported_as_such() {
        let devices = vec![device(
            "R5CX1234",
            DeviceState::NoPermissions,
            Connection::Usb,
        )];
        assert_eq!(
            plan(&devices, &Remembered::default(), &[]),
            Next::NeedHelp(Help::BadState)
        );
    }

    #[test]
    fn a_plugged_in_phone_is_the_wireless_candidate() {
        let devices = vec![device("R5CX1234", DeviceState::Device, Connection::Usb)];
        assert_eq!(should_arm_wireless(&devices).as_deref(), Some("R5CX1234"));
    }

    #[test]
    fn a_phone_already_on_wifi_is_not_armed_again() {
        // Re-arming restarts adbd on the phone, which would drop the session.
        let devices = vec![
            device("R5CX1234", DeviceState::Device, Connection::Usb),
            device(
                "192.168.1.20:5555",
                DeviceState::Device,
                Connection::WifiTcp {
                    host: "192.168.1.20".into(),
                    port: 5555,
                },
            ),
        ];
        assert_eq!(should_arm_wireless(&devices), None);
    }

    #[test]
    fn an_unauthorized_phone_is_not_armed() {
        let devices = vec![device(
            "R5CX1234",
            DeviceState::Unauthorized,
            Connection::Usb,
        )];
        assert_eq!(should_arm_wireless(&devices), None);
    }
}
