//! `adb devices -l` (and `host:track-devices-l`) output.
//!
//! One line per device: the serial, the state, then `key:value` tokens, e.g.
//! `R5CX123 device usb:1-4 product:x model:SM_A576B device:y transport_id:3`.
//! The state "no permissions" contains a space, and is followed by a hint.

use std::collections::BTreeMap;

/// What ADB reports about a device's connection.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum DeviceState {
    /// Authorized and online: properties can be read and mirroring can start.
    Device,
    /// USB debugging is on but the RSA key was not accepted on the device yet.
    Unauthorized,
    /// ADB lost contact (cable, sleep, or a stale Wi-Fi connection).
    Offline,
    /// The transport is being set up.
    Connecting,
    /// The PC lacks the permission or driver to open the device.
    NoPermissions,
    /// Recovery, sideload, rescue, bootloader: not an Android system to mirror.
    NotAndroidSystem(String),
    Other(String),
}

impl DeviceState {
    pub fn parse(s: &str) -> Self {
        match s {
            "device" => Self::Device,
            "unauthorized" => Self::Unauthorized,
            "offline" => Self::Offline,
            "connecting" => Self::Connecting,
            "recovery" | "sideload" | "rescue" | "bootloader" | "host" => {
                Self::NotAndroidSystem(s.to_string())
            }
            s if s.starts_with("no permissions") => Self::NoPermissions,
            other => Self::Other(other.to_string()),
        }
    }

    /// Properties (and so names and identity) are only trustworthy in this state.
    pub fn is_authorized(&self) -> bool {
        matches!(self, Self::Device)
    }
}

/// How the device is attached, derived from the ADB serial.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Connection {
    Usb,
    /// `adb connect <ip>:<port>` (classic TCP/IP).
    WifiTcp {
        host: String,
        port: u16,
    },
    /// Android 11+ wireless debugging, seen through mDNS:
    /// `adb-<serialno>-<suffix>._adb-tls-connect._tcp`.
    WifiTls {
        serialno: Option<String>,
    },
    Emulator,
    Unknown,
}

impl Connection {
    pub fn is_wireless(&self) -> bool {
        matches!(self, Self::WifiTcp { .. } | Self::WifiTls { .. })
    }

    /// Short human-readable badge describing how the device is attached.
    pub fn badge(&self) -> String {
        match self {
            Self::Usb => "USB".into(),
            Self::WifiTcp { host, port } => format!("Wi-Fi · {host}:{port}"),
            Self::WifiTls { .. } => "Wi-Fi TLS".into(),
            Self::Emulator => "Emulator".into(),
            Self::Unknown => "Unknown".into(),
        }
    }

    /// Transport kind token for UI icons (`"usb"`, `"wifi"`, `"emulator"`).
    pub fn kind_tag(&self) -> &'static str {
        match self {
            Self::Usb => "usb",
            Self::WifiTcp { .. } | Self::WifiTls { .. } => "wifi",
            Self::Emulator => "emulator",
            Self::Unknown => "usb",
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AdbDevice {
    /// The serial ADB uses to address the device (`host:transport:<serial>`).
    /// Not a stable identity: for Wi-Fi it is an address or an mDNS name.
    pub serial: String,
    pub state: DeviceState,
    pub connection: Connection,
    /// `model:` token (spaces replaced by `_` by ADB). Only present when authorized.
    pub model: Option<String>,
    /// `product:` token from `adb devices -l` (when authorized).
    pub product: Option<String>,
    /// `device:` hardware codename token from `adb devices -l` (when authorized).
    pub device_code: Option<String>,
    pub transport_id: Option<u64>,
}

/// Richer hardware & OS metadata queried asynchronously once a device is authorized.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct DeviceSpecs {
    pub manufacturer: Option<String>,
    pub android_version: Option<String>,
    pub sdk_int: Option<String>,
    pub screen_size: Option<String>,
    pub battery_percent: Option<u8>,
    pub battery_charging: Option<bool>,
    pub wifi_ip: Option<String>,
    pub abi: Option<String>,
    pub density_dpi: Option<u32>,
}

/// Parses the combined shell output produced by [`query_specs`].
pub fn parse_specs_output(raw: &str) -> DeviceSpecs {
    let mut specs = DeviceSpecs::default();
    let mut charging_seen = false;
    let mut charging_val = false;
    for line in raw.lines() {
        let trimmed = line.trim();
        if let Some(v) = trimmed.strip_prefix("MFG=") {
            let v = v.trim();
            if !v.is_empty() {
                specs.manufacturer = Some(v.to_string());
            }
        } else if let Some(v) = trimmed.strip_prefix("REL=") {
            let v = v.trim();
            if !v.is_empty() {
                specs.android_version = Some(v.to_string());
            }
        } else if let Some(v) = trimmed.strip_prefix("SDK=") {
            let v = v.trim();
            if !v.is_empty() {
                specs.sdk_int = Some(v.to_string());
            }
        } else if let Some(v) = trimmed.strip_prefix("ABI=") {
            let v = v.trim();
            if !v.is_empty() {
                specs.abi = Some(v.to_string());
            }
        } else if let Some(v) = trimmed
            .strip_prefix("Override size:")
            .or_else(|| trimmed.strip_prefix("Physical size:"))
        {
            let v = v.trim();
            if !v.is_empty() {
                specs.screen_size = Some(v.replace('x', "×"));
            }
        } else if let Some(v) = trimmed
            .strip_prefix("Override density:")
            .or_else(|| trimmed.strip_prefix("Physical density:"))
        {
            if let Ok(dpi) = v.trim().parse::<u32>() {
                if dpi > 0 {
                    specs.density_dpi = Some(dpi);
                }
            }
        } else if let Some(v) = trimmed.strip_prefix("level:") {
            if let Ok(pct) = v.trim().parse::<u8>() {
                if pct <= 100 {
                    specs.battery_percent = Some(pct);
                }
            }
        } else if let Some(v) = trimmed
            .strip_prefix("AC powered:")
            .or_else(|| trimmed.strip_prefix("USB powered:"))
            .or_else(|| trimmed.strip_prefix("Wireless powered:"))
            .or_else(|| trimmed.strip_prefix("Dock powered:"))
        {
            charging_seen = true;
            if v.trim().eq_ignore_ascii_case("true") {
                charging_val = true;
            }
        } else if let Some(v) = trimmed.strip_prefix("status:") {
            // BatteryManager.BATTERY_STATUS_CHARGING = 2, FULL = 5
            if let Ok(code) = v.trim().parse::<u8>() {
                charging_seen = true;
                if code == 2 {
                    charging_val = true;
                }
            }
        }
    }
    if charging_seen {
        specs.battery_charging = Some(charging_val);
    }
    specs.wifi_ip = crate::wireless::wlan_ip(raw);
    specs
}

/// Queries OS version, manufacturer, ABI, screen dimensions/density, battery,
/// and Wi-Fi IP in one lightweight read-only `adb shell` round-trip.
pub fn query_specs(client: &crate::client::AdbClient, serial: &str) -> Option<DeviceSpecs> {
    let cmd = "echo MFG=$(getprop ro.product.manufacturer); \
               echo REL=$(getprop ro.build.version.release); \
               echo SDK=$(getprop ro.build.version.sdk); \
               echo ABI=$(getprop ro.product.cpu.abi); \
               wm size 2>/dev/null; \
               wm density 2>/dev/null; \
               dumpsys battery 2>/dev/null; \
               ip -f inet addr show wlan0 2>/dev/null";
    let bytes = client
        .shell(&crate::client::Serial(serial), cmd, 24 * 1024)
        .ok()?;
    let text = String::from_utf8_lossy(&bytes);
    let specs = parse_specs_output(&text);
    (specs.manufacturer.is_some()
        || specs.android_version.is_some()
        || specs.screen_size.is_some()
        || specs.battery_percent.is_some()
        || specs.wifi_ip.is_some())
    .then_some(specs)
}

pub fn connection_for(serial: &str) -> Connection {
    if let Some(service) = serial.strip_suffix("._adb-tls-connect._tcp") {
        let serialno = service
            .strip_prefix("adb-")
            .and_then(|s| s.rsplit_once('-'))
            .map(|(sn, _)| sn.to_string())
            .filter(|s| !s.is_empty());
        return Connection::WifiTls { serialno };
    }
    if serial.starts_with("emulator-") {
        return Connection::Emulator;
    }
    if let Some((host, port)) = serial.rsplit_once(':') {
        if let Ok(port) = port.parse::<u16>() {
            let host = host.trim_start_matches('[').trim_end_matches(']');
            if host.parse::<std::net::IpAddr>().is_ok() || host.contains('.') {
                return Connection::WifiTcp {
                    host: host.to_string(),
                    port,
                };
            }
        }
    }
    // `adb devices` without `-l` has no usb: token; any other plain serial is USB in practice.
    Connection::Usb
}

/// Parses one line; `None` for headers, daemon messages and blank lines.
pub fn parse_line(line: &str) -> Option<AdbDevice> {
    let line = line.trim_end_matches(['\r', '\n']);
    if line.trim().is_empty() || line.starts_with("List of devices") || line.starts_with('*') {
        return None;
    }
    let (serial, rest) = match line.split_once(['\t', ' ']) {
        Some((s, r)) => (s.trim(), r.trim_start()),
        None => return None,
    };
    if serial.is_empty() || rest.is_empty() {
        return None;
    }
    let (state, tail) = if let Some(after) = rest.strip_prefix("no permissions") {
        // "no permissions (reason); see [url]" up to the first key:value token.
        let tail_start = after
            .find(" usb:")
            .or_else(|| after.find(" transport_id:"))
            .unwrap_or(after.len());
        (DeviceState::NoPermissions, &after[tail_start..])
    } else {
        let (s, t) = rest.split_once(char::is_whitespace).unwrap_or((rest, ""));
        (DeviceState::parse(s), t)
    };
    let mut kv = BTreeMap::new();
    for tok in tail.split_whitespace() {
        if let Some((k, v)) = tok.split_once(':') {
            kv.insert(k, v);
        }
    }
    let model = kv
        .get("model")
        .map(|v| v.to_string())
        .filter(|v| !v.is_empty());
    let product = kv
        .get("product")
        .map(|v| v.to_string())
        .filter(|v| !v.is_empty());
    let device_code = kv
        .get("device")
        .map(|v| v.to_string())
        .filter(|v| !v.is_empty());
    Some(AdbDevice {
        serial: serial.to_string(),
        connection: connection_for(serial),
        state,
        model,
        product,
        device_code,
        transport_id: kv.get("transport_id").and_then(|v| v.parse().ok()),
    })
}

/// Parses a whole `adb devices -l` listing.
pub fn parse_list(text: &str) -> Vec<AdbDevice> {
    text.lines().filter_map(parse_line).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    const LIST: &str = "List of devices attached\n\
        R5CX10ABCDE            device usb:1-4 product:a57xnseea model:SM_A576B device:a57x transport_id:3\n\
        0B261FDF6000AB         unauthorized usb:1-2 transport_id:4\n\
        192.168.1.40:5555      device product:LH8n model:TECNO_LH8n device:TECNO-LH8n transport_id:5\n\
        adb-9a3f12c4-XyZ12a._adb-tls-connect._tcp device product:garnet_global model:23117RA68G device:garnet transport_id:6\n\
        emulator-5554          offline transport_id:7\n\
        3a1b2c3d               no permissions (missing udev rules? user is in the plugdev group); see [http://developer.android.com/tools/device.html] usb:3-1 transport_id:8\n\
        HT7A1B2C3              recovery usb:1-1 transport_id:9\n\
        \n";

    #[test]
    fn parses_every_state() {
        let d = parse_list(LIST);
        assert_eq!(d.len(), 7);
        assert_eq!(d[0].state, DeviceState::Device);
        assert_eq!(d[0].model.as_deref(), Some("SM_A576B"));
        assert_eq!(d[0].product.as_deref(), Some("a57xnseea"));
        assert_eq!(d[0].device_code.as_deref(), Some("a57x"));
        assert_eq!(d[0].transport_id, Some(3));
        assert_eq!(d[0].connection, Connection::Usb);
        assert_eq!(d[1].state, DeviceState::Unauthorized);
        assert_eq!(d[1].model, None, "unauthorized devices report no model");
        assert_eq!(d[4].state, DeviceState::Offline);
        assert_eq!(d[4].connection, Connection::Emulator);
        assert_eq!(d[5].state, DeviceState::NoPermissions);
        assert_eq!(d[6].state, DeviceState::NotAndroidSystem("recovery".into()));
        assert!(!d[6].state.is_authorized());
    }

    #[test]
    fn parses_device_specs_output() {
        let sample = "MFG=Xiaomi\nREL=15\nSDK=35\nABI=arm64-v8a\nPhysical size: 1080x2400\nPhysical density: 420\n  USB powered: true\n  level: 84\n    inet 192.168.1.24/24 brd 192.168.1.255 scope global wlan0\n";
        let specs = parse_specs_output(sample);
        assert_eq!(specs.manufacturer.as_deref(), Some("Xiaomi"));
        assert_eq!(specs.android_version.as_deref(), Some("15"));
        assert_eq!(specs.sdk_int.as_deref(), Some("35"));
        assert_eq!(specs.abi.as_deref(), Some("arm64-v8a"));
        assert_eq!(specs.screen_size.as_deref(), Some("1080×2400"));
        assert_eq!(specs.density_dpi, Some(420));
        assert_eq!(specs.battery_percent, Some(84));
        assert_eq!(specs.battery_charging, Some(true));
        assert_eq!(specs.wifi_ip.as_deref(), Some("192.168.1.24"));
    }

    #[test]
    fn wireless_kinds() {
        let d = parse_list(LIST);
        assert_eq!(
            d[2].connection,
            Connection::WifiTcp {
                host: "192.168.1.40".into(),
                port: 5555
            }
        );
        match &d[3].connection {
            Connection::WifiTls { serialno } => {
                assert_eq!(serialno.as_deref(), Some("9a3f12c4"))
            }
            c => panic!("{c:?}"),
        }
        assert!(d[2].connection.is_wireless() && d[3].connection.is_wireless());
    }

    #[test]
    fn plain_list_and_noise() {
        let d = parse_list("* daemon not running; starting now at tcp:5037\r\n* daemon started successfully\r\nList of devices attached\r\nX1\tdevice\r\nX2\toffline\r\n\r\n");
        assert_eq!(d.len(), 2);
        assert_eq!(
            (d[0].serial.as_str(), &d[0].state),
            ("X1", &DeviceState::Device)
        );
        assert!(parse_list("").is_empty());
        assert!(parse_line("lonely").is_none());
    }
}
