//! Android over Wi-Fi.
//!
//! Two ways, both through the ADB server's own services (no separate adb
//! binary, no TLS code of our own — the server does the pairing):
//!
//! - **From USB** (any Android version): with the cable in, `tcpip:5555`
//!   restarts adbd on the phone in TCP mode; we read the phone's Wi-Fi
//!   address and send `host:connect:<ip>:5555`. The cable can then go.
//! - **Wireless debugging** (Android 11+): the phone shows an address and a
//!   six-digit code under Developer options › Wireless debugging › Pair
//!   device with pairing code; `host:pair:<code>:<ip>:<port>` pairs once and
//!   `host:connect:<ip>:<port>` connects.
//! - **QR code** (Android 11+): we show a QR `WIFI:T:ADB;S:<name>;P:<pw>;;`
//!   (the format Android Studio uses). The phone announces
//!   `_adb-tls-pairing._tcp` under that name; `host:mdns:services` lists it
//!   and we pair with the password, then connect to `_adb-tls-connect._tcp`.
//!
//! No secret is stored: the pairing key lives in the ADB server's own key
//! store.

use std::io::Read;

use crate::client::{AdbClient, AdbError, Serial};

/// Default port of `adb tcpip`.
pub const TCPIP_PORT: u16 = 5555;

/// mDNS service type the phone announces after scanning the QR code.
pub const PAIRING_SERVICE: &str = "_adb-tls-pairing";
/// mDNS service type of a phone that accepts wireless debugging connections.
pub const CONNECT_SERVICE: &str = "_adb-tls-connect";

/// `host` and `port` from user input such as `192.168.1.20:37099`.
/// Accepts IPv4 addresses and plain host names; the port is required.
pub fn parse_endpoint(s: &str) -> Option<(String, u16)> {
    let s = s.trim();
    let (host, port) = s.rsplit_once(':')?;
    let port: u16 = port.trim().parse().ok().filter(|p| *p > 0)?;
    let host = host.trim();
    let ok_host = !host.is_empty()
        && host.len() <= 253
        && host
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'.' || b == b'-');
    ok_host.then(|| (host.to_string(), port))
}

/// A pairing code is exactly six digits.
pub fn valid_pair_code(s: &str) -> bool {
    let s = s.trim();
    s.len() == 6 && s.bytes().all(|b| b.is_ascii_digit())
}

/// What the ADB server answered to `host:connect` / `host:pair`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Reply {
    Ok(String),
    Failed(String),
}

/// `host:connect` answers `connected to <ip>:<port>` or `already connected
/// to ...` on success, and a reason (`failed to connect to ...`, `cannot
/// connect to ...`) otherwise; both come with OKAY.
pub fn connect_reply(text: &str) -> Reply {
    let t = text.trim();
    if t.starts_with("connected to") || t.starts_with("already connected to") {
        Reply::Ok(t.to_string())
    } else {
        Reply::Failed(t.to_string())
    }
}

/// `host:pair` answers `Successfully paired to <ip>:<port> [guid=...]` or
/// `Failed: ...`.
pub fn pair_reply(text: &str) -> Reply {
    let t = text.trim();
    if t.starts_with("Successfully paired") {
        Reply::Ok(t.to_string())
    } else {
        Reply::Failed(t.to_string())
    }
}

/// The phone's IPv4 address on Wi-Fi from `ip -f inet addr show wlan0`
/// (`inet 192.168.1.20/24 brd ... scope global wlan0`). Loopback and
/// link-local addresses are ignored.
pub fn wlan_ip(ip_output: &str) -> Option<String> {
    ip_output.lines().find_map(|l| {
        let rest = l.trim().strip_prefix("inet ")?;
        let addr = rest.split(['/', ' ']).next()?;
        let parts: Vec<u8> = addr.split('.').filter_map(|p| p.parse().ok()).collect();
        let usable = parts.len() == 4 && parts[0] != 127 && !(parts[0] == 169 && parts[1] == 254);
        usable.then(|| addr.to_string())
    })
}

/// One line of `host:mdns:services`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MdnsService {
    pub name: String,
    pub kind: String,
    pub host: String,
    pub port: u16,
}

/// Parses `host:mdns:services`: one service per line,
/// `<instance>\t<service type>\t<ipv4>:<port>` (AOSP adb,
/// `mdns_list_discovered_services`).
pub fn parse_mdns_services(text: &str) -> Vec<MdnsService> {
    text.lines()
        .filter_map(|l| {
            let mut f = l.split('\t');
            let (name, kind, addr) = (f.next()?, f.next()?, f.next()?);
            let (host, port) = parse_endpoint(addr)?;
            Some(MdnsService {
                name: name.trim().to_string(),
                kind: kind.trim().to_string(),
                host,
                port,
            })
        })
        .collect()
}

/// The pairing service the phone announced for our QR `name`.
pub fn find_pairing<'a>(list: &'a [MdnsService], name: &str) -> Option<&'a MdnsService> {
    list.iter()
        .find(|s| s.name == name && s.kind.starts_with(PAIRING_SERVICE))
}

/// The phone's connect service, found by its address (the instance name
/// differs from the pairing one).
pub fn find_connect<'a>(list: &'a [MdnsService], host: &str) -> Option<&'a MdnsService> {
    list.iter()
        .find(|s| s.host == host && s.kind.starts_with(CONNECT_SERVICE))
}

/// Text of the pairing QR code.
pub fn qr_payload(name: &str, password: &str) -> String {
    format!("WIFI:T:ADB;S:{name};P:{password};;")
}

/// A random token of letters and digits for the QR name and password. It
/// lives for one pairing attempt (about two minutes) on the local network.
pub fn random_token(len: usize) -> String {
    use std::hash::{BuildHasher, Hasher};
    const A: &[u8] = b"abcdefghijkmnpqrstuvwxyz23456789";
    let mut out = String::with_capacity(len);
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or(0);
    let mut h = std::collections::hash_map::RandomState::new().build_hasher();
    h.write_u128(nanos);
    let mut x = h.finish();
    for i in 0..len {
        if i % 10 == 0 {
            let mut h = std::collections::hash_map::RandomState::new().build_hasher();
            h.write_u64(x ^ i as u64);
            x = h.finish();
        }
        out.push(A[(x % A.len() as u64) as usize] as char);
        x /= A.len() as u64;
    }
    out
}

impl AdbClient {
    /// Services the ADB server found over mDNS (`adb mdns services`).
    pub fn mdns_services(&self) -> Result<Vec<MdnsService>, AdbError> {
        let out = self.host_query("host:mdns:services")?;
        Ok(parse_mdns_services(&String::from_utf8_lossy(&out)))
    }

    /// `adb connect host:port`.
    pub fn connect_device(&self, host: &str, port: u16) -> Result<Reply, AdbError> {
        self.connect_device_with(host, port, std::time::Duration::from_secs(15))
    }

    /// `adb connect` with an explicit budget.
    ///
    /// A stale address takes the full timeout to fail, and a refresh that
    /// retries several of them must not stall behind one dead network.
    pub fn connect_device_with(
        &self,
        host: &str,
        port: u16,
        timeout: std::time::Duration,
    ) -> Result<Reply, AdbError> {
        let mut slow = self.clone();
        slow.timeout = self.timeout.max(timeout);
        let out = slow.host_query(&format!("host:connect:{host}:{port}"))?;
        Ok(connect_reply(&String::from_utf8_lossy(&out)))
    }

    /// `adb pair host:port code` (Android 11+ wireless debugging).
    pub fn pair(&self, host: &str, port: u16, code: &str) -> Result<Reply, AdbError> {
        let mut slow = self.clone();
        slow.timeout = self.timeout.max(std::time::Duration::from_secs(20));
        let out = slow.host_query(&format!("host:pair:{}:{host}:{port}", code.trim()))?;
        Ok(pair_reply(&String::from_utf8_lossy(&out)))
    }

    /// `adb tcpip <port>`: the phone's adbd restarts listening on TCP. The
    /// USB connection drops for a moment.
    pub fn tcpip(&self, serial: &Serial, port: u16) -> Result<String, AdbError> {
        let s = self.open_service(serial, &format!("tcpip:{port}"))?;
        let mut out = String::new();
        let _ = s.take(4096).read_to_string(&mut out);
        Ok(out.trim().to_string())
    }

    /// The phone's Wi-Fi IPv4 address, `None` when it is not on Wi-Fi.
    pub fn wifi_address(&self, serial: &Serial) -> Result<Option<String>, AdbError> {
        let out = self.shell(
            serial,
            "ip -f inet addr show wlan0 2>/dev/null; ip -f inet addr show wlan1 2>/dev/null",
            16 * 1024,
        )?;
        Ok(wlan_ip(&String::from_utf8_lossy(&out)))
    }

    /// `adb disconnect host:port`.
    pub fn disconnect_device(&self, host: &str, port: u16) -> Result<String, AdbError> {
        let out = self.host_query(&format!("host:disconnect:{host}:{port}"))?;
        Ok(String::from_utf8_lossy(&out).trim().to_string())
    }

    /// Switches a USB-attached Android device to TCP/IP (`adb tcpip 5555`) and
    /// connects to its `wlan0` address. If wireless debugging or `:5555` is
    /// already listening on that IP, connects directly without restarting `adbd`.
    pub fn switch_usb_to_wifi(&self, serial: &Serial) -> Result<(String, u16), String> {
        let ip = self
            .wifi_address(serial)
            .map_err(|e| format!("read phone Wi-Fi IP: {e}"))?
            .ok_or_else(|| "phone is not connected to Wi-Fi (no wlan0 IPv4)".to_string())?;

        // 1. If Android 11+ Wireless Debugging is already advertising a TLS
        //    connect port on the same LAN IP, link to it with zero adbd restart.
        if let Ok(mdns) = self.mdns_services() {
            if let Some(svc) = find_connect(&mdns, &ip) {
                if let Ok(Reply::Ok(_)) =
                    self.connect_device_with(&svc.host, svc.port, std::time::Duration::from_secs(2))
                {
                    return Ok((svc.host.clone(), svc.port));
                }
            }
        }

        // 2. If adbd is already listening on :5555 from an earlier session,
        //    connect immediately without resetting USB transport.
        if let Ok(Reply::Ok(_)) =
            self.connect_device_with(&ip, TCPIP_PORT, std::time::Duration::from_millis(1200))
        {
            return Ok((ip, TCPIP_PORT));
        }

        // 3. Otherwise arm TCP/IP mode on :5555 and connect once adbd restarts.
        let _ = self
            .tcpip(serial, TCPIP_PORT)
            .map_err(|e| format!("adb tcpip {}: {e}", TCPIP_PORT))?;
        for attempt in 0..5 {
            std::thread::sleep(std::time::Duration::from_millis(if attempt == 0 {
                350
            } else {
                500
            }));
            if let Ok(Reply::Ok(_)) =
                self.connect_device_with(&ip, TCPIP_PORT, std::time::Duration::from_secs(3))
            {
                return Ok((ip, TCPIP_PORT));
            }
        }
        Err(format!(
            "enabled TCP/IP on {ip}:{TCPIP_PORT}, but connection timed out (ensure PC and phone share the same Wi-Fi)"
        ))
    }

    /// Captures a binary PNG screenshot directly over ADB (`exec:screencap -p`)
    /// without opening a mirror window.
    pub fn take_screenshot_png(&self, serial: &Serial) -> Result<Vec<u8>, String> {
        const MAX_PNG: u64 = 24 * 1024 * 1024;
        const PNG_SIG: &[u8; 8] = b"\x89PNG\r\n\x1a\n";

        let s = self
            .open_service(serial, "exec:screencap -p")
            .or_else(|_| self.open_service(serial, "shell:screencap -p"))
            .map_err(|e| format!("adb screencap: {e}"))?;
        let _ = s.set_read_timeout(Some(std::time::Duration::from_secs(12)));
        let mut buf = Vec::new();
        s.take(MAX_PNG)
            .read_to_end(&mut buf)
            .map_err(|e| format!("read screencap: {e}"))?;
        if let Some(start) = buf.windows(PNG_SIG.len()).position(|w| w == PNG_SIG) {
            return Ok(buf[start..].to_vec());
        }
        Err("device did not return a valid PNG image".into())
    }
}

/// Best-effort local LAN IPv4 address of this desktop (uses a non-sending UDP
/// route lookup, so zero packets leave the machine).
pub fn host_lan_ip() -> Option<String> {
    if let Ok(interfaces) = if_addrs_via_udp() {
        return Some(interfaces);
    }
    None
}

fn if_addrs_via_udp() -> Result<String, std::io::Error> {
    let sock = std::net::UdpSocket::bind("0.0.0.0:0")?;
    sock.connect("8.8.8.8:80")?;
    match sock.local_addr()?.ip() {
        std::net::IpAddr::V4(ip) if !ip.is_loopback() && !ip.is_unspecified() => Ok(ip.to_string()),
        _ => Err(std::io::Error::other("no LAN IPv4")),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn mdns_list_and_pairing_lookup() {
        let text = "adb-R58N1-AbCd\t_adb-tls-connect._tcp\t192.168.1.20:41234\n\
                    pantul-x7k2p9\t_adb-tls-pairing._tcp.\t192.168.1.20:37099\n\
                    junk line\n";
        let list = parse_mdns_services(text);
        assert_eq!(list.len(), 2);
        let p = find_pairing(&list, "pantul-x7k2p9").unwrap();
        assert_eq!((p.host.as_str(), p.port), ("192.168.1.20", 37099));
        assert!(find_pairing(&list, "other").is_none());
        let c = find_connect(&list, &p.host).unwrap();
        assert_eq!(c.port, 41234);
        assert!(parse_mdns_services("").is_empty());
    }

    #[test]
    fn qr_text_and_tokens() {
        assert_eq!(
            qr_payload("pantul-ab", "pw12"),
            "WIFI:T:ADB;S:pantul-ab;P:pw12;;"
        );
        let a = random_token(12);
        let b = random_token(12);
        assert_eq!(a.len(), 12);
        assert!(a.bytes().all(|c| c.is_ascii_alphanumeric()));
        assert_ne!(a, b);
    }

    #[test]
    fn endpoints_are_parsed_and_checked() {
        assert_eq!(
            parse_endpoint("192.168.1.20:37099"),
            Some(("192.168.1.20".into(), 37099))
        );
        assert_eq!(
            parse_endpoint(" 10.0.0.5 : 5555 "),
            Some(("10.0.0.5".into(), 5555))
        );
        assert_eq!(
            parse_endpoint("phone.local:5555"),
            Some(("phone.local".into(), 5555))
        );
        assert_eq!(parse_endpoint("192.168.1.20"), None);
        assert_eq!(parse_endpoint("192.168.1.20:"), None);
        assert_eq!(parse_endpoint("192.168.1.20:0"), None);
        assert_eq!(parse_endpoint("bad host:5555"), None);
    }

    #[test]
    fn pair_codes_are_six_digits() {
        assert!(valid_pair_code("123456"));
        assert!(!valid_pair_code("12345"));
        assert!(!valid_pair_code("1234567"));
        assert!(!valid_pair_code("12345a"));
        assert!(!valid_pair_code(""));
    }

    #[test]
    fn replies_are_classified() {
        assert!(matches!(
            connect_reply("connected to 192.168.1.20:5555"),
            Reply::Ok(_)
        ));
        assert!(matches!(
            connect_reply("already connected to 192.168.1.20:5555"),
            Reply::Ok(_)
        ));
        assert!(matches!(
            connect_reply("cannot connect to 192.168.1.20:5555: No route to host"),
            Reply::Failed(_)
        ));
        assert!(matches!(
            pair_reply("Successfully paired to 192.168.1.20:37099 [guid=adb-abc]"),
            Reply::Ok(_)
        ));
        assert!(matches!(pair_reply("Failed: wrong code"), Reply::Failed(_)));
    }

    #[test]
    fn wlan_ip_skips_loopback_and_link_local() {
        let out = "lo: <LOOPBACK>\n\
                   inet 127.0.0.1/8 scope host lo\n\
                   wlan0: <BROADCAST,MULTICAST,UP>\n\
                   inet 169.254.9.9/16 link-local wlan0\n\
                   inet 192.168.1.20/24 brd 192.168.1.255 scope global wlan0\n";
        assert_eq!(wlan_ip(out).as_deref(), Some("192.168.1.20"));
        assert_eq!(wlan_ip("inet 127.0.0.1/8"), None);
        assert_eq!(wlan_ip(""), None);
    }

    #[test]
    fn connect_and_pair_go_through_host_services() {
        use crate::client::fake::frame;
        use std::collections::HashMap;
        use Reply;
        let fake = crate::client::fake::FakeAdb::start(HashMap::from([
            (
                "host:connect:192.168.1.20:5555".to_string(),
                frame("connected to 192.168.1.20:5555"),
            ),
            (
                "host:pair:654321:192.168.1.20:37099".to_string(),
                frame("Successfully paired to 192.168.1.20:37099 [guid=adb-x]"),
            ),
            (
                "host:mdns:services".to_string(),
                frame("n\t_adb-tls-connect._tcp\t10.0.0.9:5555"),
            ),
        ]));
        let c = fake.client();
        assert!(matches!(
            c.connect_device("192.168.1.20", 5555).unwrap(),
            Reply::Ok(_)
        ));
        assert!(matches!(
            c.pair("192.168.1.20", 37099, "654321").unwrap(),
            Reply::Ok(_)
        ));
        assert_eq!(c.mdns_services().unwrap().len(), 1);
    }
}
