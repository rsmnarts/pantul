//! A live iOS screen stream: display-service negotiation over the CoreDevice
//! tunnel, then RTP/HEVC into the shared video traits.
//!
//! None of the negotiation values are free choices. The device's negotiator
//! only produces a usable video configuration for the exact values Xcode's
//! Device Hub sends: the client feature mask is the controller's own (140), not
//! the device's larger mask, and a mask taken from the device yields a config
//! the device accepts but never streams. The sender ports and the
//! `VCCallInfoBlob` describe a Mac running Device Hub.
//!
//! The return path matters as much as the offer: the device pushes RTP
//! unprompted, and keeps its encoder in sync only while it hears our RTCP — a
//! frame acknowledgement per frame, an `RCTL` every 50 ms, a receiver report
//! every second, and a PLI/FIR when a frame is lost. Without that feedback the
//! picture corrupts during motion, with no decode error anywhere.

use std::net::IpAddr;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use idevice::services::core_device::display_stream::{
    build_frame_ack, build_keyframe_request, build_liveness, build_rctl, build_screen_audio_offer,
    build_screen_video_offer, build_start_audio_parameters, build_start_video_parameters, is_rtcp,
    CallInfoBlob, DisplayServiceClient, RtpPacket,
};
use idevice::services::core_device::CoreDeviceServiceClient;

/// The feature bits *we* support as the controller, not the device's mask.
/// Device Hub sends 140 for screen sharing; echoing the device's larger mask
/// makes its negotiator produce an invalid video configuration.
pub const CLIENT_SUPPORTED_FEATURES: u64 = 140;

/// Sender ports Device Hub declares. Port 0 is refused before the stream
/// starts (`NSPOSIXErrorDomain` 49, `EADDRNOTAVAIL`).
const AUDIO_SENDER_PORT: u16 = 50_000;
const VIDEO_SENDER_PORT: u16 = 50_001;

/// How often the device expects an `RCTL` receiver-control report.
const RCTL_EVERY: Duration = Duration::from_millis(50);
/// How often a receiver report goes out as proof the receiver is alive.
const REPORT_EVERY: Duration = Duration::from_secs(1);
/// Keyframe requests are throttled: each one makes the device encode a full
/// frame (tens of KB).
const KEYFRAME_EVERY: Duration = Duration::from_millis(300);

/// RTP datagrams from a channel, as the [`crate::stream`] source expects.
pub struct ChannelRtpSource {
    rx: std::sync::mpsc::Receiver<Vec<u8>>,
    stop: std::sync::Arc<AtomicBool>,
}

impl ChannelRtpSource {
    pub fn new(rx: std::sync::mpsc::Receiver<Vec<u8>>, stop: std::sync::Arc<AtomicBool>) -> Self {
        Self { rx, stop }
    }
}

impl crate::stream::PacketSource for ChannelRtpSource {
    fn next_datagram(&mut self, timeout: Duration) -> Option<Vec<u8>> {
        if self.stop.load(Ordering::Relaxed) {
            return None;
        }
        self.rx.recv_timeout(timeout).ok()
    }
}

/// A complete H.265 frame source over a live or replayed RTP channel.
pub type LiveFrameSource = crate::stream::HevcFrameSource<ChannelRtpSource>;

/// What the device must be told before it starts sending video.
pub struct StreamPlan {
    /// Where on the tunnel the receiver sockets are bound.
    pub receiver_ip: IpAddr,
    /// Which device display to mirror (1 = primary).
    pub display_id: i64,
    /// The screen-sharing session key shared by the audio and video streams.
    pub session_id: uuid::Uuid,
    /// Our RTP synchronisation source, declared in the offer and used for RTCP.
    pub ssrc: u32,
}

impl StreamPlan {
    pub fn new(receiver_ip: IpAddr) -> Self {
        Self {
            receiver_ip,
            display_id: 1,
            session_id: uuid::Uuid::new_v4(),
            ssrc: 0x1234_5678,
        }
    }

    /// The endpoint description Device Hub sends; the device was captured
    /// accepting exactly these strings.
    fn call_info() -> CallInfoBlob {
        CallInfoBlob {
            call_id: 0,
            client_version: 1,
            device_type: "Mac17,7".into(),
            framework_version: "2205.3.1".into(),
            os_version: "25F71".into(),
            device_name: None,
            audio_device_uid: None,
        }
    }

    /// The audio offer that must precede the video offer: DeviceHub starts the
    /// audio stream first to establish the screen-sharing session, otherwise
    /// the device's negotiator finds no local screen video rules.
    pub fn audio_offer(&self, call_id: &str) -> Result<Vec<u8>, String> {
        build_screen_audio_offer(call_id, &Self::call_info()).map_err(|e| e.to_string())
    }

    /// The `negotiatorOffer` the device expects for a screen video stream.
    pub fn video_offer(&self, call_id: &str) -> Result<Vec<u8>, String> {
        build_screen_video_offer(call_id, &Self::call_info(), self.ssrc).map_err(|e| e.to_string())
    }
}

/// A distinct, uppercase call id per offer, the shape Device Hub sends.
fn call_id() -> String {
    uuid::Uuid::new_v4().to_string().to_uppercase()
}

/// Opens the display service through `adapter` and asks it to start sending.
///
/// Returns the device's answer so the caller can log the negotiated config.
/// The sockets the device sends to must already be bound and passed as
/// `receiver_port`/`audio_receiver_port`; they must stay bound for as long as
/// the stream runs.
pub async fn start_display_stream(
    rsd: &mut idevice::services::rsd::RsdHandshake,
    adapter: &mut jktcp::handle::AdapterHandle,
    plan: &StreamPlan,
    receiver_port: u16,
    audio_receiver_port: u16,
    sender_ip: &str,
) -> Result<plist::Value, String> {
    let port = rsd
        .services
        .get("com.apple.coredevice.displayservice")
        .map(|s| s.port)
        .ok_or("the device does not advertise the display service")?;
    let stream = adapter
        .connect(port)
        .await
        .map_err(|e| format!("display service connect: {e}"))?;
    let inner = CoreDeviceServiceClient::new(stream)
        .await
        .map_err(|e| format!("display service handshake: {e}"))?;
    let mut client = DisplayServiceClient::new(inner);

    // The negotiation offer must be a zlib-compressed *plist*, not the raw
    // protobuf: the device parses the plist and zlib-inflates the media blob.
    let receiver_ip = plan.receiver_ip.to_string();
    // Audio first: it establishes the screen-sharing session.
    let audio = plan.audio_offer(&call_id())?;
    let audio_params = build_start_audio_parameters(
        &receiver_ip,
        audio_receiver_port,
        sender_ip,
        AUDIO_SENDER_PORT,
        audio,
        CLIENT_SUPPORTED_FEATURES,
        plan.session_id,
    );
    match client.start_media_stream(audio_params).await {
        Ok(_) => log::info!("ios: audio stream started"),
        Err(e) => log::warn!("ios: audio stream refused ({e}); trying video anyway"),
    }

    let offer = plan.video_offer(&call_id())?;
    let params = build_start_video_parameters(
        &receiver_ip,
        receiver_port,
        sender_ip,
        VIDEO_SENDER_PORT,
        offer,
        CLIENT_SUPPORTED_FEATURES,
        plan.display_id,
        plan.session_id,
    );
    client
        .start_media_stream(params)
        .await
        .map_err(|e| format!("start media stream: {e}"))
}

/// Receives the stream until it ends, answering the device's RTCP so its
/// encoder stays in sync, and forwards every media datagram to `out`.
///
/// Both sockets must be handed over: dropping either one unbinds its port
/// inside the tunnel, and the audio socket is what keeps the screen-sharing
/// session alive. Audio datagrams are discarded; the device only produces them
/// because the session needs a stream to exist.
///
/// The task flips `stop` when it ends, so the UI tears the session down instead
/// of waiting on a stream that is gone.
pub fn receive_stream(
    audio: jktcp::handle::UdpSocketHandle,
    video: jktcp::handle::UdpSocketHandle,
    our_ssrc: u32,
    stop: std::sync::Arc<AtomicBool>,
    out: std::sync::mpsc::Sender<Vec<u8>>,
) -> tokio::task::JoinHandle<()> {
    tokio::spawn(async move {
        // The device's RTP port, only known once its first datagram arrives;
        // RTCP goes back there.
        let mut device_port = 0u16;
        let mut media_ssrc = 0u32;
        let mut first_seq = None::<u16>;
        let mut highest_seq = 0u16;
        let mut previous_seq = None::<u16>;
        let mut received = 0u16;
        let mut fir_seq = 0u8;
        let mut last_keyframe_ask = None::<Instant>;
        // The device encodes one keyframe when the stream starts and never
        // again (`KeyFrameInterval` is 0), so ask for a fresh one as soon as
        // its port is known: whatever the stream began with may have been
        // encoded before this receiver existed.
        let mut keyframe_wanted = true;
        let start = Instant::now();
        let mut rctl = tokio::time::interval(RCTL_EVERY);
        let mut report = tokio::time::interval(REPORT_EVERY);
        let mut stats = tokio::time::interval(Duration::from_secs(2));
        let mut datagrams = 0u64;
        let mut sent = 0u64;

        loop {
            tokio::select! {
                // Audio is drained and dropped: an unread jktcp socket queues
                // datagrams without bound, and the device sends audio for as
                // long as the session lives.
                datagram = audio.recv() => {
                    if let Err(e) = datagram {
                        log::warn!("ios: audio receiver ended: {e}");
                        break;
                    }
                }
                datagram = video.recv() => {
                    let Ok(datagram) = datagram else {
                        log::warn!("ios: video receiver ended");
                        break;
                    };
                    // Our own RTCP is echoed back through the tunnel.
                    if is_rtcp(&datagram.data) {
                        continue;
                    }
                    let Some(packet) = RtpPacket::parse(&datagram.data) else {
                        log::debug!(
                            "ios: {} bytes from port {} are not RTP",
                            datagram.data.len(),
                            datagram.source_port
                        );
                        continue;
                    };
                    if datagrams == 0 {
                        log::info!(
                            "ios: first video datagram from port {} ({} bytes, pt {}, marker {})",
                            datagram.source_port,
                            datagram.data.len(),
                            packet.payload_type,
                            packet.marker
                        );
                    }
                    device_port = datagram.source_port;
                    media_ssrc = packet.ssrc;
                    first_seq.get_or_insert(packet.sequence_number);
                    highest_seq = packet.sequence_number;
                    // A gap means a frame will not assemble: ask for a
                    // keyframe rather than wait for the picture to break.
                    if previous_seq.is_some_and(|p| packet.sequence_number != p.wrapping_add(1)) {
                        keyframe_wanted = true;
                    }
                    previous_seq = Some(packet.sequence_number);
                    if packet.marker {
                        received = received.wrapping_add(1);
                        let ack = build_frame_ack(our_ssrc, packet.timestamp);
                        let _ = video.send_to(device_port, ack).await;
                    }
                    datagrams += 1;
                    if out.send(datagram.data).is_err() {
                        log::warn!("ios: the video stage went away");
                        break;
                    }
                }
                _ = stats.tick() => {
                    log::debug!(
                        "ios: {datagrams} datagrams, {sent} RTCP sent, {received} frame(s) acked"
                    );
                }
                _ = rctl.tick() => {
                    if device_port != 0 {
                        let clock = (start.elapsed().as_millis() & 0xffff) as u16;
                        let relative = highest_seq.wrapping_sub(first_seq.unwrap_or(highest_seq));
                        let rctl = build_rctl(our_ssrc, clock, received, relative);
                        if video.send_to(device_port, rctl).await.is_ok() {
                            sent += 1;
                        }
                    }
                }
                _ = report.tick() => {
                    if device_port != 0 {
                        let report = build_liveness(our_ssrc, "pantul", &[]);
                        if video.send_to(device_port, report).await.is_ok() {
                            sent += 1;
                        }
                    }
                }
            }
            if keyframe_wanted
                && device_port != 0
                && last_keyframe_ask.is_none_or(|t| t.elapsed() >= KEYFRAME_EVERY)
            {
                keyframe_wanted = false;
                last_keyframe_ask = Some(Instant::now());
                fir_seq = fir_seq.wrapping_add(1);
                let ask = build_keyframe_request(our_ssrc, "pantul", media_ssrc, &[], fir_seq);
                let _ = video.send_to(device_port, ask).await;
            }
        }
        stop.store(true, Ordering::Relaxed);
    })
}

/// A frame source that runs the depacketizer over a channel (kept here so the
/// live path and the tests share one definition).
pub fn frame_source(
    rx: std::sync::mpsc::Receiver<Vec<u8>>,
    stop: std::sync::Arc<AtomicBool>,
) -> LiveFrameSource {
    crate::stream::HevcFrameSource::new(ChannelRtpSource::new(rx, stop.clone()), stop)
}
