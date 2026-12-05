//! Starting a live iOS mirror: CoreDeviceProxy tunnel → RSD → DisplayService.
//!
//! iOS 17+ exposes the display only over CoreDevice's L3 tunnel, so the path
//! is: usbmuxd → `com.apple.internal.devicecompute.CoreDeviceProxy` →
//! software TCP stack over the tunnel → RSD handshake → the
//! `com.apple.coredevice.displayservice` stream. Each step is a distinct
//! failure the user can act on, so every error names the step that failed.
//!
//! The tunnel is stateful: one adapter carries the RSD handshake *and* every
//! service connection. Opening a second tunnel closes the first one, which is
//! why the whole sequence runs over a single adapter here.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::Duration;

use idevice::services::core_device_proxy::CoreDeviceProxy;
use idevice::services::rsd::RsdHandshake;
use idevice::usbmuxd::{UsbmuxdAddr, UsbmuxdConnection};
use idevice::IdeviceService;

/// Why a session could not start, in terms the user can act on.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum StartError {
    /// usbmuxd is missing or the device is not visible to it.
    NotVisible(String),
    /// The device was never trusted from this computer.
    NotPaired,
    /// The tunnel (`CoreDeviceProxy`) refused to open.
    TunnelUnavailable(String),
    /// The RSD service list was not reachable through the tunnel.
    RsdUnavailable(String),
    /// The display service is not offered by this device/iOS build.
    DisplayServiceMissing,
    /// The device offers the service but advertises no media features, so it
    /// will refuse every stream request. This is the device's own answer, not
    /// a guess — see `docs/IOS.md`.
    NoMediaFeatures,
    /// The developer disk image is not mounted and could not be installed.
    /// Without it iOS 17+ does not publish the CoreDevice services at all.
    NoDeveloperImage(String),
    /// Anything else, with the underlying message.
    Other(String),
}

impl std::fmt::Display for StartError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::NotVisible(e) => write!(f, "device not visible to usbmuxd: {e}"),
            Self::NotPaired => write!(f, "device is not paired — unlock it and tap Trust"),
            Self::TunnelUnavailable(e) => write!(f, "CoreDevice tunnel failed: {e}"),
            Self::RsdUnavailable(e) => write!(f, "RSD handshake failed: {e}"),
            Self::DisplayServiceMissing => write!(
                f,
                "this device does not advertise the display service. On iOS 17+ that \
                 service only exists after the developer disk image is mounted; on \
                 iOS 26 and later the device may still refuse to stream at all."
            ),
            Self::NoDeveloperImage(why) => write!(
                f,
                "the developer disk image is not mounted on this iPhone, so iOS does \
                 not publish its display service: {why}"
            ),
            Self::NoMediaFeatures => write!(
                f,
                "this iPhone reports `supportedFeatures = 0`: iOS 26 and earlier do not \
                 allow screen streaming, so no key or patch changes it. iOS 27 does. \
                 Run `cargo run -p pantul-ios --example ios_probe -- <udid>` to see \
                 the device's own answer."
            ),
            Self::Other(e) => write!(f, "{e}"),
        }
    }
}

impl std::error::Error for StartError {}

/// The session runtime.
///
/// It must be multi-threaded. A `current_thread` runtime only drives its tasks
/// inside `block_on`, so once `start_session` returns nothing polls the receive
/// task or the tunnel: the sockets are connected, the device streams into them,
/// and no one reads a datagram. That looked exactly like "the device never
/// sends" for a long time.
fn runtime() -> Result<tokio::runtime::Runtime, StartError> {
    tokio::runtime::Builder::new_multi_thread()
        .worker_threads(2)
        .enable_all()
        .build()
        .map_err(|e| StartError::Other(format!("tokio runtime: {e}")))
}

/// One open tunnel: the TCP adapter plus the RSD handshake made over it.
struct Tunnel {
    adapter: jktcp::handle::AdapterHandle,
    rsd: RsdHandshake,
}

/// Opens a tunnel for another CoreDevice service (pasteboard, screenshots).
pub(crate) async fn open_tunnel_parts(
    udid: &str,
) -> Result<(jktcp::handle::AdapterHandle, RsdHandshake), StartError> {
    let tunnel = open_tunnel(udid).await?;
    Ok((tunnel.adapter, tunnel.rsd))
}

/// Opens the CoreDevice tunnel and performs the RSD handshake over it.
async fn open_tunnel(udid: &str) -> Result<Tunnel, StartError> {
    let mut conn = UsbmuxdConnection::default()
        .await
        .map_err(|e| StartError::NotVisible(e.to_string()))?;
    let device = conn
        .get_device(udid)
        .await
        .map_err(|e| StartError::NotVisible(e.to_string()))?;
    let provider = device.to_provider(UsbmuxdAddr::default(), "pantul");

    // `IdeviceService::connect` runs the lockdown handshake and resolves the
    // service port; dialling a fixed port is refused by the device.
    let proxy = CoreDeviceProxy::connect(&provider)
        .await
        .map_err(|e| match e {
            idevice::IdeviceError::InvalidHostID => StartError::NotPaired,
            idevice::IdeviceError::UnknownErrorType(ref s)
                if s == "PairingDialogResponsePending" || s == "UserDeniedPairing" =>
            {
                StartError::NotPaired
            }
            idevice::IdeviceError::ServiceNotFound => {
                StartError::TunnelUnavailable("CoreDeviceProxy is unavailable".into())
            }
            other => StartError::TunnelUnavailable(other.to_string()),
        })?;
    let rsd_port = proxy.tunnel_info().server_rsd_port;
    let adapter = proxy
        .create_software_tunnel()
        .map_err(|e| StartError::TunnelUnavailable(e.to_string()))?;
    let mut adapter = adapter.to_async_handle();

    let stream = adapter
        .connect(rsd_port)
        .await
        .map_err(|e| StartError::RsdUnavailable(e.to_string()))?;
    let rsd = RsdHandshake::new(stream)
        .await
        .map_err(|e| StartError::RsdUnavailable(e.to_string()))?;
    log::debug!("ios: RSD advertises {} services", rsd.services.len());
    Ok(Tunnel { adapter, rsd })
}

/// A live iOS session: the runtime that owns the tunnel, the RTP receiver,
/// and a stop flag the UI can flip.
pub struct SessionHandle {
    pub udid: String,
    stop: Arc<AtomicBool>,
    rx: Option<std::sync::mpsc::Receiver<Vec<u8>>>,
    /// Touch, keys and buttons over CoreDevice HID. `None` when the device
    /// could not give us the HID service: the mirror still works.
    hid: Option<crate::hid::HidController>,
    runtime: Option<tokio::runtime::Runtime>,
}

impl std::fmt::Debug for SessionHandle {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("SessionHandle")
            .field("udid", &self.udid)
            .finish()
    }
}

impl SessionHandle {
    /// The RTP datagrams the device sends (taken once; the stage owns them).
    pub fn take_datagrams(&mut self) -> Option<std::sync::mpsc::Receiver<Vec<u8>>> {
        self.rx.take()
    }

    /// The flag the video source polls to end the stream.
    pub fn stop_flag(&self) -> Arc<AtomicBool> {
        self.stop.clone()
    }

    /// The input channel, if the device gave us the HID service.
    ///
    /// Returns `None` on iOS 17–26 (no `dtuhidd`) and on any device that
    /// refused the connection; the caller should then leave the stage
    /// read-only rather than pretend input works.
    pub fn take_hid(&mut self) -> Option<crate::hid::HidController> {
        self.hid.take()
    }

    pub fn stop(&self) {
        self.stop.store(true, Ordering::Relaxed);
    }

    pub fn is_live(&self) -> bool {
        !self.stop.load(Ordering::Relaxed)
    }
}

impl Drop for SessionHandle {
    fn drop(&mut self) {
        self.stop();
        // Dropping the runtime aborts the tunnel tasks.
        if let Some(rt) = self.runtime.take() {
            rt.shutdown_background();
        }
    }
}

/// Starts a mirror session for `udid`: tunnel, display service, RTP receiver.
pub fn start_session(udid: &str) -> Result<SessionHandle, StartError> {
    let rt = runtime()?;
    let stop = Arc::new(AtomicBool::new(false));
    let rx = rt.block_on(async {
        let Tunnel {
            mut adapter,
            mut rsd,
        } = open_tunnel(udid).await?;

        // Ask the device whether it offers any media streaming at all. A device
        // that reports zero features will reject every stream request, so there
        // is no point sending one. The answer is only a gate: what we *send* is
        // the controller's own feature mask (see `live::CLIENT_SUPPORTED_FEATURES`),
        // never the device's.
        // On iOS 17+ the display service only exists once a DeveloperDiskImage
        // cryptex is mounted. Some phones have it already; the ones that do not
        // advertise zero CoreDevice services, which is what "cannot mirror on
        // iOS 27" looked like before this was handled.
        if !rsd
            .services
            .contains_key("com.apple.coredevice.displayservice")
        {
            log::info!("ios: no display service; trying to mount the developer image");
            match mount_developer_image(&mut adapter, &mut rsd).await {
                Ok(()) => log::info!("ios: developer image mounted"),
                Err(e) => return Err(StartError::NoDeveloperImage(e)),
            }
        }

        let Some(port) = rsd
            .services
            .get("com.apple.coredevice.displayservice")
            .map(|s| s.port)
        else {
            // The image is mounted but the service is still absent: the device
            // genuinely does not offer it.
            return Err(StartError::DisplayServiceMissing);
        };
        let mut advertised = None;
        if let Ok(stream) = adapter.connect(port).await {
            if let Ok(inner) =
                idevice::services::core_device::CoreDeviceServiceClient::new(stream).await
            {
                let mut client =
                    idevice::services::core_device::display_stream::DisplayServiceClient::new(
                        inner,
                    );
                match client.get_media_support_info().await {
                    Ok(v) => {
                        log::info!("ios: media support info = {v:?}");
                        advertised = media_features(&v);
                    }
                    Err(e) => log::warn!("ios: media support info failed: {e}"),
                }
                match client.get_media_stream_server_status().await {
                    Ok(v) => {
                        let running = v
                            .as_dictionary()
                            .and_then(|d| d.get("running"))
                            .and_then(|b| b.as_boolean())
                            .unwrap_or(false);
                        let sessions = v
                            .as_dictionary()
                            .and_then(|d| d.get("sessions"))
                            .and_then(|s| s.as_array())
                            .map_or(0, Vec::len);
                        log::info!(
                            "ios: server status: running={running}, {sessions} session(s) left open"
                        );
                        // A session from an earlier run that was never stopped
                        // stays open on the device for an hour and keeps the
                        // screen-share indicator up. Starting a new one on top
                        // of it is what makes the device's negotiator answer
                        // with a stale config, so clear it first.
                        if running {
                            log::info!("ios: stopping the media stream left from an earlier run");
                            if let Err(e) = client.stop_media_stream().await {
                                log::warn!("ios: could not stop the earlier stream: {e}");
                            }
                        }
                    }
                    Err(e) => log::warn!("ios: server status failed: {e}"),
                }
            }
        }
        if advertised == Some(0) {
            // The device answered, and the answer is "no features". Saying so
            // now is honest; sending a stream request would only produce an
            // opaque remote-control error.
            log::warn!("ios: device advertises supportedFeatures = 0");
            return Err(StartError::NoMediaFeatures);
        }

        // The device sends RTP to a UDP port bound inside the tunnel. Both
        // sockets must stay bound for as long as the stream runs: dropping
        // either one unbinds its port in the tunnel, and the audio stream is
        // what keeps the screen-sharing session alive. They are moved into the
        // receive task below.
        let receiver_ip = adapter.host_ip();
        let video_socket = adapter
            .bind_udp(0)
            .await
            .map_err(|e| StartError::Other(format!("RTP receiver: {e}")))?;
        let receiver_port = video_socket.local_port();
        // Audio and video each need their own UDP port; reusing one is
        // refused by the device (EADDRNOTAVAIL).
        let audio_socket = adapter
            .bind_udp(0)
            .await
            .map_err(|e| StartError::Other(format!("audio receiver: {e}")))?;
        let audio_receiver_port = audio_socket.local_port();
        log::info!("ios: receivers video={receiver_port} audio={audio_receiver_port}");

        // `senderIP` is the address the *device* sends from, i.e. its own end
        // of the tunnel. Passing ours made it try to bind an address it does
        // not own — the EADDRNOTAVAIL (49) refusal.
        let sender_ip = adapter.peer_ip().to_string();
        let plan = crate::live::StreamPlan::new(receiver_ip);
        let answer = crate::live::start_display_stream(
            &mut rsd,
            &mut adapter,
            &plan,
            receiver_port,
            audio_receiver_port,
            &sender_ip,
        )
        .await
        .map_err(StartError::Other)?;
        log::info!("ios: display stream started: {}", stream_summary(&answer));

        let (tx, rx) = std::sync::mpsc::channel();
        let receiver =
            crate::live::receive_stream(audio_socket, video_socket, plan.ssrc, stop.clone(), tx);
        Ok::<_, StartError>((rx, adapter, rsd, receiver))
    })?;
    let (rx, adapter, rsd, receiver) = rx;

    // Input needs the same tunnel, not a second one: opening another
    // `CoreDeviceProxy` closes the first and would kill the mirror. Both
    // handles are cheap clones of the same connection.
    //
    // This has to happen after the media stream is up: the device drops every
    // synthetic HID event unless a displayservice stream is active, and the
    // HID surfaces only register once that stream exists.
    let hid = match crate::hid::HidController::spawn(adapter.clone(), rsd.clone(), stop.clone()) {
        Ok(hid) => Some(hid),
        Err(e) => {
            // Mirroring without control is still worth having, but the user
            // must be told why taps do nothing.
            log::warn!("ios: no touch control: {e}");
            None
        }
    };

    // The tunnel must outlive this call as well: it carries the display
    // service connection, the RTP sockets and the HID clients. Park it until
    // the session stops, which the receive task may also decide.
    let tunnel_stop = stop.clone();
    rt.spawn(async move {
        let _keep = (adapter, rsd, receiver);
        while !tunnel_stop.load(Ordering::Relaxed) {
            tokio::time::sleep(Duration::from_millis(200)).await;
        }
    });
    Ok(SessionHandle {
        udid: udid.into(),
        stop,
        rx: Some(rx),
        hid,
        runtime: Some(rt),
    })
}

/// Installs and mounts the DeveloperDiskImage cryptex over the open tunnel.
///
/// Uses the image Xcode already ships on this machine; nothing is downloaded
/// and no signing identity of ours is involved. Returns a message when the
/// image is missing or the device refuses it.
async fn mount_developer_image(
    adapter: &mut jktcp::handle::AdapterHandle,
    rsd: &mut RsdHandshake,
) -> Result<(), String> {
    use idevice::services::cryptexd;

    let restore = crate::ddi::find_restore_dir().ok_or_else(crate::ddi::missing_hint)?;
    let build = crate::ddi::local_ddi_build(&restore);
    if let Some(build) = &build {
        log::info!("ios: local developer image build {build}");
    }
    let assets = crate::ddi::load_cryptex_assets(&restore)
        .await
        .map_err(|e| format!("cannot read the developer image: {e}"))?;
    cryptexd::install_ddi(adapter, rsd, &assets)
        .await
        .map_err(|e| format!("mounting the developer image failed: {e}"))?;
    Ok(())
}

/// The useful part of the device's start answer, as one log line.
///
/// The answer is a large nested plist; dumping it whole buries every other log
/// line, and the fields that matter are the codec, the frame size and the ports.
pub fn stream_summary(answer: &plist::Value) -> String {
    let Some(config) = answer
        .as_dictionary()
        .and_then(|d| d.get("connection"))
        .and_then(|c| c.as_dictionary())
        .and_then(|c| c.get("streamConfig"))
        .and_then(|s| s.as_dictionary())
    else {
        return "answer without a streamConfig".into();
    };
    let int = |key: &str| config.get(key).and_then(|v| v.as_unsigned_integer());
    format!(
        "codec pt={:?} {}x{} @ {:?} fps, {:.1} Mbit/s, local ssrc {:?}, send from port {:?}",
        int("TxPayloadType"),
        int("CustomWidth").unwrap_or(0),
        int("CustomHeight").unwrap_or(0),
        int("Framerate"),
        int("TXMaxBitrate").unwrap_or(0) as f64 / 1_000_000.0,
        int("LocalSSRC"),
        int("SourcePort"),
    )
}

/// What the device says it supports, from `get_media_support_info`.
///
/// `None` when the answer has no such field. Zero is a real answer and means
/// no media streaming at all.
pub fn media_features(info: &plist::Value) -> Option<u64> {
    info.as_dictionary()?
        .get("supportedFeatures")?
        .as_unsigned_integer()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn info(features: Option<u64>) -> plist::Value {
        let mut d = plist::Dictionary::new();
        if let Some(f) = features {
            d.insert("supportedFeatures".into(), plist::Value::Integer(f.into()));
        }
        plist::Value::from(d)
    }

    #[test]
    fn media_features_reads_the_devices_own_answer() {
        // 972 is what a working iOS 17/18 device reports.
        assert_eq!(media_features(&info(Some(972))), Some(972));
    }

    #[test]
    fn zero_features_is_a_real_answer_not_a_missing_one() {
        // The exact reply an iOS 26.6 iPhone gave: the service exists, the
        // firmware offers nothing. Mirroring must be refused, not attempted.
        let mut d = plist::Dictionary::new();
        d.insert("supportedFeatures".into(), plist::Value::Integer(0.into()));
        d.insert(
            "supportedFeaturesDescription".into(),
            plist::Value::String("No supported features are available:  (Raw Value: 0)".into()),
        );
        assert_eq!(media_features(&plist::Value::from(d)), Some(0));
    }

    #[test]
    fn a_reply_without_the_field_is_unknown() {
        // Then the fallback feature set is used, not a panic.
        assert_eq!(media_features(&info(None)), None);
    }

    #[test]
    fn the_no_features_error_says_the_limit_is_the_firmware() {
        // A user must not go looking for a missing key.
        let text = StartError::NoMediaFeatures.to_string();
        assert!(text.contains("supportedFeatures = 0"), "{text}");
        assert!(text.contains("iOS 26"), "must name the version: {text}");
        assert!(text.contains("ios_probe"), "must say how to verify: {text}");
    }

    #[test]
    fn the_stream_summary_names_the_negotiated_config() {
        // The answer is a large nested plist; the log line must carry the few
        // fields that diagnose a stream, not the whole structure.
        let answer: plist::Value = plist::from_bytes(
            br#"<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0"><dict><key>connection</key><dict><key>streamConfig</key><dict>
<key>TxPayloadType</key><integer>100</integer>
<key>CustomWidth</key><integer>1296</integer>
<key>CustomHeight</key><integer>2800</integer>
<key>Framerate</key><integer>60</integer>
<key>TXMaxBitrate</key><integer>6000000</integer>
<key>LocalSSRC</key><integer>42</integer>
<key>SourcePort</key><integer>57435</integer>
</dict></dict></dict></plist>"#,
        )
        .expect("a plist shaped like the device's answer");
        let summary = stream_summary(&answer);
        assert!(summary.contains("1296x2800"), "{summary}");
        assert!(summary.contains("60"), "{summary}");
        assert!(summary.contains("6.0 Mbit/s"), "{summary}");
        assert!(summary.contains("57435"), "{summary}");
        assert!(!summary.contains("negotiatorAnswer"), "{summary}");
    }

    #[test]
    fn a_summary_of_something_else_says_so_instead_of_panicking() {
        // A malformed or unexpected answer must not take the connection down.
        let empty = plist::Value::from(plist::Dictionary::new());
        assert!(stream_summary(&empty).contains("streamConfig"));
    }

    #[test]
    fn the_display_service_guard_is_not_duplicated() {
        // A mount step once sat below an older early return and was unreachable,
        // so the reported log never changed. One guard means one path.
        // Only the production code: the string appears in this test too.
        let source = include_str!("session.rs");
        let production = source.split("#[cfg(test)]").next().unwrap();
        assert_eq!(
            production
                .matches("return Err(StartError::DisplayServiceMissing);")
                .count(),
            1,
            "the display-service guard is duplicated again; anything below it \
             would be unreachable"
        );
        assert_eq!(
            production
                .matches("mount_developer_image(&mut adapter")
                .count(),
            1,
            "the mount must be called exactly once"
        );
    }
}
