//! Screen mirroring with the scrcpy server (v5.0.1).
//!
//! Wire format (scrcpy `doc/develop.md`, pinned version):
//!
//! 1. push the server to [`crate::scrcpy::DEVICE_PATH`];
//! 2. tunnel `localabstract:scrcpy_<scid>`: `adb reverse` (the device connects
//!    to us), or `adb forward` when reverse is unavailable (we connect to it);
//! 3. start it with `app_process` and the client version as first argument;
//! 4. read the device meta (64-byte name) and the codec id, then packets:
//!    session packets (new capture size) and media packets (config or frame).
//!
//! The packets are raw `MediaCodec` output (Annex B for H.264/H.265), parsed
//! in portable `std` Rust according to `scrcpy` v5.0.1's wire specification.

use std::io::{self, Read, Write};
use std::net::{Shutdown, TcpListener, TcpStream};
use std::sync::atomic::{AtomicBool, Ordering::Relaxed};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use crate::client::{AdbClient, Serial};
use crate::scrcpy::{DEVICE_PATH, SCRCPY_VERSION};

/// Video codec ids (`u32` big-endian, the codec's FourCC-like name).
pub const CODEC_H264: u32 = 0x6832_3634;
pub const CODEC_H265: u32 = 0x6832_3635;

/// Audio codec ids (scrcpy `AudioCodec.java`).
/// PCM s16le, 48 kHz, stereo (`AudioConfig.java`): no decoder needed.
pub const CODEC_RAW: u32 = 0x0072_6177;

/// Codec ids that are not codecs (`Streamer.writeDisableStream`): the device
/// disabled the stream (e.g. audio capture not possible), or a
/// configuration error happened.
pub const STREAM_DISABLED: u32 = 0;
pub const STREAM_ERROR: u32 = 1;

/// Size of the device meta (the device name, NUL-padded UTF-8).
pub const DEVICE_NAME_LEN: usize = 64;

const FLAG_SESSION: u64 = 1 << 63;
const FLAG_CONFIG: u64 = 1 << 62;
const FLAG_KEY_FRAME: u64 = 1 << 61;
const PTS_MASK: u64 = FLAG_KEY_FRAME - 1;

/// Largest packet accepted. A 4K keyframe is a few MB at most.
const MAX_PACKET: usize = 32 << 20;

/// Name of a codec id, for logs.
pub fn codec_name(id: u32) -> &'static str {
    match id {
        CODEC_H264 => "h264",
        CODEC_H265 => "h265",
        CODEC_RAW => "raw",
        STREAM_DISABLED => "disabled",
        STREAM_ERROR => "error",
        _ => "unknown",
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Packet {
    /// A new capture session (start, rotation, display resize).
    Session {
        width: u32,
        height: u32,
        client_resized: bool,
    },
    /// Codec configuration (SPS/PPS for H.264), Annex B.
    Config(Vec<u8>),
    /// One encoded frame, Annex B. `pts` is in microseconds.
    Media { pts: u64, key: bool, data: Vec<u8> },
}

/// Reads the device name sent first on the first socket.
pub fn read_device_meta<R: Read>(r: &mut R) -> io::Result<String> {
    let mut name = [0u8; DEVICE_NAME_LEN];
    r.read_exact(&mut name)?;
    let end = name.iter().position(|&b| b == 0).unwrap_or(DEVICE_NAME_LEN);
    Ok(String::from_utf8_lossy(&name[..end]).trim().to_string())
}

/// Writes a device meta block (tests).
pub fn write_device_meta<W: Write>(w: &mut W, name: &str) -> io::Result<()> {
    let mut block = [0u8; DEVICE_NAME_LEN];
    // Keep it NUL-terminated and cut on a character boundary.
    let mut n = name.len().min(DEVICE_NAME_LEN - 1);
    while !name.is_char_boundary(n) {
        n -= 1;
    }
    block[..n].copy_from_slice(&name.as_bytes()[..n]);
    w.write_all(&block)
}

/// The video/audio socket after the device meta: codec id, then packets.
pub struct StreamReader<R> {
    r: R,
    pub codec: u32,
}

impl<R: Read> StreamReader<R> {
    /// Reads the codec id. `0` means the device could not stream it (scrcpy
    /// sends it when the stream is disabled or the encoder failed).
    pub fn new(mut r: R) -> io::Result<Self> {
        let mut id = [0u8; 4];
        r.read_exact(&mut id)?;
        Ok(Self {
            r,
            codec: u32::from_be_bytes(id),
        })
    }

    /// Next packet. An error (including EOF) ends the stream.
    pub fn next_packet(&mut self) -> io::Result<Packet> {
        let mut head = [0u8; 12];
        self.r.read_exact(&mut head)?;
        let word = |i: usize| u32::from_be_bytes([head[i], head[i + 1], head[i + 2], head[i + 3]]);
        if head[0] & 0x80 != 0 {
            return Ok(Packet::Session {
                width: word(4),
                height: word(8),
                client_resized: head[3] & 1 != 0,
            });
        }
        let flags = u64::from_be_bytes(head[..8].try_into().unwrap());
        let len = word(8) as usize;
        if len == 0 || len > MAX_PACKET {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                format!("bad packet size {len}"),
            ));
        }
        let mut data = vec![0u8; len];
        self.r.read_exact(&mut data)?;
        if flags & FLAG_CONFIG != 0 {
            return Ok(Packet::Config(data));
        }
        Ok(Packet::Media {
            pts: flags & PTS_MASK,
            key: flags & FLAG_KEY_FRAME != 0,
            data,
        })
    }
}

/// Writes one packet in the server's wire format (tests).
pub fn write_packet<W: Write>(w: &mut W, p: &Packet) -> io::Result<()> {
    match p {
        Packet::Session {
            width,
            height,
            client_resized,
        } => {
            let flags = (FLAG_SESSION >> 32) as u32 | u32::from(*client_resized);
            w.write_all(&flags.to_be_bytes())?;
            w.write_all(&width.to_be_bytes())?;
            w.write_all(&height.to_be_bytes())
        }
        Packet::Config(d) => {
            w.write_all(&FLAG_CONFIG.to_be_bytes())?;
            w.write_all(&(d.len() as u32).to_be_bytes())?;
            w.write_all(d)
        }
        Packet::Media { pts, key, data } => {
            let flags = (pts & PTS_MASK) | if *key { FLAG_KEY_FRAME } else { 0 };
            w.write_all(&flags.to_be_bytes())?;
            w.write_all(&(data.len() as u32).to_be_bytes())?;
            w.write_all(data)
        }
    }
}

/// A random 31-bit session id; it names the device socket `scrcpy_<scid>`.
pub fn random_scid() -> u32 {
    use std::hash::{BuildHasher, Hasher};
    let mut h = std::collections::hash_map::RandomState::new().build_hasher();
    h.write_u128(
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(0, |d| d.as_nanos()),
    );
    (h.finish() as u32) & 0x7fff_ffff
}

/// Device socket name for a session id (the server formats it with `%08x`).
pub fn socket_name(scid: u32) -> String {
    format!("scrcpy_{scid:08x}")
}

/// Server options (fase 1: video + audio raw + control).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Options {
    /// Longest side in pixels, 0 = native.
    pub max_size: u32,
    /// Bits per second, 0 = server default (8 Mbps).
    pub bit_rate: u32,
    /// Frames per second cap, 0 = no cap.
    pub max_fps: u32,
    /// `h264` or `h265` (h265 only when the desktop decodes it too).
    pub codec: &'static str,
    /// Device sound as raw PCM (Android 11+): no decoder on the PC.
    pub audio: bool,
    /// Control socket (touch, keys, scroll from the PC).
    pub control: bool,
    /// Keep Android device awake while plugged in.
    pub stay_awake: bool,
    /// Turn off physical phone display once the control socket opens.
    pub turn_screen_off: bool,
    /// Show visual touch taps on the Android display.
    pub show_touches: bool,
    /// Turn off / lock device screen when mirror closes.
    pub power_off_on_close: bool,
}

impl Default for Options {
    fn default() -> Self {
        Self {
            max_size: 1920,
            bit_rate: 8_000_000,
            max_fps: 60,
            codec: "h264",
            audio: true,
            control: true,
            stay_awake: false,
            turn_screen_off: false,
            show_touches: false,
            power_off_on_close: false,
        }
    }
}

/// The `adb shell` command that starts the server.
pub fn server_command(scid: u32, tunnel_forward: bool, o: &Options) -> String {
    let mut cmd = format!(
        "CLASSPATH={DEVICE_PATH} app_process / com.genymobile.scrcpy.Server {SCRCPY_VERSION} \
         scid={scid:08x} log_level=info video_codec={}",
        o.codec
    );
    cmd.push_str(if o.audio {
        " audio=true audio_codec=raw"
    } else {
        " audio=false"
    });
    // No automatic clipboard sync: the device sends its clipboard only when
    // the PC asks or the user presses copy (Phase 2 wires it up).
    if o.control {
        cmd.push_str(" control=true clipboard_autosync=false");
        if o.stay_awake {
            cmd.push_str(" stay_awake=true");
        }
        if o.show_touches {
            cmd.push_str(" show_touches=true");
        }
        if o.power_off_on_close {
            cmd.push_str(" power_off_on_close=true");
        }
    } else {
        cmd.push_str(" control=false");
    }
    if tunnel_forward {
        cmd.push_str(" tunnel_forward=true");
    }
    if o.max_size > 0 {
        cmd.push_str(&format!(" max_size={}", o.max_size));
    }
    if o.bit_rate > 0 {
        cmd.push_str(&format!(" video_bit_rate={}", o.bit_rate));
    }
    if o.max_fps > 0 {
        cmd.push_str(&format!(" max_fps={}", o.max_fps));
    }
    cmd
}

/// How long the server gets to connect after it was started.
const CONNECT_TIMEOUT: Duration = Duration::from_secs(10);

/// A running mirror session: the media sockets and the server's shell.
/// Dropping the session ends the server on the device.
pub struct Mirror {
    pub device_name: String,
    pub video: StreamReader<TcpStream>,
    /// Raw PCM packets; `None` when audio was not asked for, or the device
    /// disabled it (video-only fallback).
    pub audio: Option<StreamReader<TcpStream>>,
    /// Write end of the control socket (`None` without `control`).
    pub control: Option<TcpStream>,
    /// Text the device copied, waiting to be read by the UI.
    pub clipboard_in: ClipboardInbox,
    session: Session,
}

/// The server's shell and handles on the media sockets. Keeping it alive
/// keeps the server running; dropping it ends the session.
pub struct Session {
    /// Closing the shell socket ends `app_process` on the device.
    shell: TcpStream,
    sockets: Vec<TcpStream>,
}

/// Ends a [`Mirror`] from another thread: blocked reads return.
pub struct Stopper {
    shell: TcpStream,
    sockets: Vec<TcpStream>,
}

impl Stopper {
    pub fn stop(&self) {
        for s in &self.sockets {
            let _ = s.shutdown(Shutdown::Both);
        }
        let _ = self.shell.shutdown(Shutdown::Both);
    }
}

impl Session {
    pub fn stopper(&self) -> io::Result<Stopper> {
        Ok(Stopper {
            shell: self.shell.try_clone()?,
            sockets: self
                .sockets
                .iter()
                .map(TcpStream::try_clone)
                .collect::<io::Result<_>>()?,
        })
    }
}

impl Drop for Session {
    fn drop(&mut self) {
        for s in &self.sockets {
            let _ = s.shutdown(Shutdown::Both);
        }
        let _ = self.shell.shutdown(Shutdown::Both);
    }
}

impl Mirror {
    /// Pushes `server` (the bundled jar), starts it and connects the sockets.
    /// Blocks for at most a few seconds.
    pub fn start(
        client: &AdbClient,
        serial: &Serial,
        server: &[u8],
        opts: &Options,
    ) -> Result<Self, String> {
        client
            .push(serial, server, DEVICE_PATH, 0o100644)
            .map_err(|e| format!("push scrcpy server: {e}"))?;
        let scid = random_scid();
        let remote = format!("localabstract:{}", socket_name(scid));

        // Prefer reverse: no port has to be free on the device side, and the
        // server does not need to send a dummy byte.
        let listener = TcpListener::bind("127.0.0.1:0").map_err(|e| format!("tunnel: {e}"))?;
        let local = format!(
            "tcp:{}",
            listener.local_addr().map_err(|e| e.to_string())?.port()
        );
        let forward = match client.reverse(serial, &remote, &local) {
            Ok(()) => None,
            Err(e) => {
                log::info!("android: adb reverse failed ({e}), using forward");
                let port = TcpListener::bind("127.0.0.1:0")
                    .map_err(|e| format!("tunnel: {e}"))?
                    .local_addr()
                    .map_err(|e| e.to_string())?
                    .port();
                let local = format!("tcp:{port}");
                client
                    .forward(serial, &local, &remote)
                    .map_err(|e| format!("forward: {e}"))?;
                Some((port, local))
            }
        };

        let shell = client
            .open_service(
                serial,
                &format!("shell:{}", server_command(scid, forward.is_some(), opts)),
            )
            .map_err(|e| format!("start scrcpy server: {e}"))?;
        shell.set_read_timeout(None).ok();
        let ended = Arc::new(AtomicBool::new(false));
        log_shell(shell.try_clone().map_err(|e| e.to_string())?, ended.clone());

        // The server opens its sockets in order: video, audio, control.
        // The tunnel stays until all are connected.
        let count = 1 + usize::from(opts.audio) + usize::from(opts.control);
        let mut sockets = Vec::with_capacity(count);
        let mut failed = None;
        for n in 0..count {
            let r = match &forward {
                None => accept(&listener, &ended),
                // Only the first forward socket carries the dummy byte.
                Some((port, _)) if n == 0 => connect_forward(*port, &ended),
                Some((port, _)) => TcpStream::connect(("127.0.0.1", *port)),
            };
            match r {
                Ok(s) => sockets.push(s),
                Err(e) => {
                    failed = Some(e);
                    break;
                }
            }
        }
        match &forward {
            None => {
                let _ = client.reverse_remove(serial, &remote);
            }
            Some((_, local)) => {
                let _ = client.forward_remove(serial, local);
            }
        }
        if let Some(e) = failed {
            return Err(format!("scrcpy server did not connect: {e}"));
        }
        let mut handles = Vec::with_capacity(count);
        for s in &sockets {
            // Bounded until the headers arrived: a server that connects but
            // never writes them must not block the start.
            s.set_read_timeout(Some(Duration::from_secs(15))).ok();
            s.set_nodelay(true).ok();
            handles.push(s.try_clone().map_err(|e| e.to_string())?);
        }
        let session = Session {
            shell,
            sockets: handles,
        };
        let mut it = sockets.into_iter();
        let mut video = it.next().expect("one socket");
        let device_name = read_device_meta(&mut video).map_err(|e| format!("device meta: {e}"))?;
        let video = StreamReader::new(video).map_err(|e| format!("video stream: {e}"))?;
        let audio = match opts.audio {
            // No sound is better than no picture: a failed audio socket only
            // loses the sound.
            true => open_audio(it.next().expect("audio socket")).unwrap_or_else(|e| {
                log::warn!("android: audio did not open ({e}); mirroring without sound");
                None
            }),
            false => None,
        };
        for s in &session.sockets {
            s.set_read_timeout(None).ok();
        }
        let (control, clipboard_in) = match it.next() {
            Some(c) => {
                c.set_write_timeout(Some(Duration::from_millis(500))).ok();
                let inbox = drain_device_messages(c.try_clone().map_err(|e| e.to_string())?);
                (Some(c), inbox)
            }
            None => (None, ClipboardInbox::default()),
        };
        log::info!(
            "android: mirroring {device_name:?} video={} audio={}",
            codec_name(video.codec),
            audio.as_ref().map_or("off", |a| codec_name(a.codec))
        );
        Ok(Self {
            device_name,
            video,
            audio,
            control,
            clipboard_in,
            session,
        })
    }

    /// A handle that ends the session from another thread.
    pub fn stopper(&self) -> io::Result<Stopper> {
        self.session.stopper()
    }

    /// Takes the server's session (shell + socket handles). The caller must
    /// hold it for the server to keep running — dropping it ends the session.
    pub fn take_session(&mut self) -> Session {
        std::mem::replace(
            &mut self.session,
            Session {
                shell: dummy_stream(),
                sockets: Vec::new(),
            },
        )
    }
}

/// A dead placeholder for the shell socket after a `take_session`.
fn dummy_stream() -> TcpStream {
    // A connected loopback pair, immediately dropped on the other end:
    // writes fail and reads return EOF right away.
    let listener = std::net::TcpListener::bind("127.0.0.1:0").expect("bind loopback");
    let addr = listener.local_addr().expect("addr");
    let client = TcpStream::connect(addr).expect("connect loopback");
    let (server, _) = listener.accept().expect("accept loopback");
    drop((listener, client));
    server
}

/// Reads what the device writes on the control socket, so its buffer never
/// fills and blocks the server: its clipboard goes to the clipboard handler
/// (Phase 2), acks and UHID output are dropped. Ends when the socket closes.
fn drain_device_messages(s: TcpStream) -> ClipboardInbox {
    let inbox: ClipboardInbox = Arc::new(Mutex::new(None));
    let sink = inbox.clone();
    let _ = std::thread::Builder::new()
        .name("android-control-rx".into())
        .spawn(move || {
            let mut r = io::BufReader::new(s);
            loop {
                match crate::control::read_device_message(&mut r) {
                    Ok(Some(text)) => {
                        log::info!("scrcpy: device clipboard {} chars", text.chars().count());
                        if let Ok(mut slot) = sink.lock() {
                            *slot = Some(text);
                        }
                    }
                    Ok(None) => {}
                    Err(_) => return,
                }
            }
        });
    inbox
}

/// The newest clipboard text the device sent (the UI takes it when it polls).
pub type ClipboardInbox = Arc<Mutex<Option<String>>>;

/// Reads the audio codec id. A device that cannot capture sound (Android 10
/// or older, or capture refused) disables the stream: mirroring goes on
/// without sound.
fn open_audio(s: TcpStream) -> Result<Option<StreamReader<TcpStream>>, String> {
    // The server writes the id once its capture is set up.
    s.set_read_timeout(Some(Duration::from_secs(5))).ok();
    let r = StreamReader::new(s).map_err(|e| e.to_string())?;
    match r.codec {
        CODEC_RAW => {
            r.r.set_read_timeout(None).ok();
            Ok(Some(r))
        }
        STREAM_DISABLED => {
            log::info!("android: the device disabled audio; video only");
            Ok(None)
        }
        other => {
            log::warn!("android: audio stream {}; video only", codec_name(other));
            Ok(None)
        }
    }
}

/// Logs the server's output; sets `ended` when the shell closes.
fn log_shell(mut shell: TcpStream, ended: Arc<AtomicBool>) {
    let _ = std::thread::Builder::new()
        .name("scrcpy-server-log".into())
        .spawn(move || {
            let mut buf = [0u8; 2048];
            let mut line = Vec::new();
            loop {
                match shell.read(&mut buf) {
                    Ok(0) | Err(_) => break,
                    Ok(n) => {
                        for &b in &buf[..n] {
                            if b == b'\n' {
                                log::info!("scrcpy: {}", String::from_utf8_lossy(&line).trim_end());
                                line.clear();
                            } else if line.len() < 4096 {
                                line.push(b);
                            }
                        }
                    }
                }
            }
            if !line.is_empty() {
                log::info!("scrcpy: {}", String::from_utf8_lossy(&line).trim_end());
            }
            ended.store(true, Relaxed);
        });
}

fn accept(listener: &TcpListener, ended: &AtomicBool) -> io::Result<TcpStream> {
    listener.set_nonblocking(true)?;
    let deadline = Instant::now() + CONNECT_TIMEOUT;
    loop {
        match listener.accept() {
            Ok((s, _)) => {
                s.set_nonblocking(false)?;
                return Ok(s);
            }
            Err(e) if e.kind() == io::ErrorKind::WouldBlock => {}
            Err(e) => return Err(e),
        }
        if ended.load(Relaxed) {
            return Err(io::Error::other(
                "the scrcpy server exited before connecting",
            ));
        }
        if Instant::now() > deadline {
            return Err(io::Error::new(
                io::ErrorKind::TimedOut,
                "the scrcpy server did not connect",
            ));
        }
        std::thread::sleep(Duration::from_millis(20));
    }
}

/// Forward tunnel: adb accepts our connection even before the server
/// listens, so a connection only counts once the server's dummy byte arrives.
fn connect_forward(port: u16, ended: &AtomicBool) -> io::Result<TcpStream> {
    let deadline = Instant::now() + CONNECT_TIMEOUT;
    loop {
        if let Ok(mut s) = TcpStream::connect(("127.0.0.1", port)) {
            s.set_read_timeout(Some(Duration::from_secs(2))).ok();
            let mut dummy = [0u8; 1];
            if s.read_exact(&mut dummy).is_ok() {
                return Ok(s);
            }
        }
        if ended.load(Relaxed) {
            return Err(io::Error::other(
                "the scrcpy server exited before connecting",
            ));
        }
        if Instant::now() > deadline {
            return Err(io::Error::new(
                io::ErrorKind::TimedOut,
                "could not connect to the scrcpy server",
            ));
        }
        std::thread::sleep(Duration::from_millis(100));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    use crate::client::read_frame;
    use std::sync::Mutex;

    /// A stand-in for the adb server plus a device running the scrcpy server:
    /// takes the push, the reverse tunnel and the shell command, then
    /// connects back through the "tunnel" and streams `wire`.
    fn fake_device(wire: Vec<u8>) -> (u16, Arc<Mutex<Vec<String>>>) {
        fake_device_with_audio(wire, None)
    }

    fn fake_device_with_audio(
        wire: Vec<u8>,
        audio: Option<Vec<u8>>,
    ) -> (u16, Arc<Mutex<Vec<String>>>) {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        let log = Arc::new(Mutex::new(Vec::<String>::new()));
        let log2 = log.clone();
        std::thread::spawn(move || {
            let tunnel = Arc::new(Mutex::new(0u16));
            for conn in listener.incoming() {
                let Ok(mut c) = conn else { break };
                let (log, tunnel, wire) = (log2.clone(), tunnel.clone(), wire.clone());
                let audio = audio.clone();
                std::thread::spawn(move || {
                    let t = String::from_utf8(read_frame(&mut c).unwrap()).unwrap();
                    assert_eq!(t, "host:transport:SER");
                    c.write_all(b"OKAY").unwrap();
                    let svc = String::from_utf8(read_frame(&mut c).unwrap()).unwrap();
                    log.lock().unwrap().push(svc.clone());
                    c.write_all(b"OKAY").unwrap();
                    if svc == "sync:" {
                        let mut total = 0usize;
                        loop {
                            let mut h = [0u8; 8];
                            c.read_exact(&mut h).unwrap();
                            let n = u32::from_le_bytes(h[4..].try_into().unwrap()) as usize;
                            match &h[..4] {
                                b"SEND" | b"DATA" => {
                                    let mut b = vec![0u8; n];
                                    c.read_exact(&mut b).unwrap();
                                    if &h[..4] == b"DATA" {
                                        total += n;
                                    }
                                }
                                b"DONE" => break,
                                _ => panic!("sync"),
                            }
                        }
                        log.lock().unwrap().push(format!("pushed {total}"));
                        c.write_all(b"OKAY\0\0\0\0").unwrap();
                    } else if let Some(rest) = svc.strip_prefix("reverse:forward:") {
                        *tunnel.lock().unwrap() =
                            rest.rsplit("tcp:").next().unwrap().parse().unwrap();
                        c.write_all(b"OKAY").unwrap();
                    } else if svc.starts_with("reverse:killforward:") {
                        c.write_all(b"OKAY").unwrap();
                    } else if svc.starts_with("shell:") {
                        let p = *tunnel.lock().unwrap();
                        let mut v = TcpStream::connect(("127.0.0.1", p)).unwrap();
                        c.write_all(b"[server] INFO: Device: [Google] Pixel 9\n")
                            .unwrap();
                        v.write_all(&wire).unwrap();
                        let _a = svc.contains("audio=true").then(|| {
                            let mut a = TcpStream::connect(("127.0.0.1", p)).unwrap();
                            a.write_all(audio.as_deref().unwrap_or(&[])).unwrap();
                            a
                        });
                        let _c = svc
                            .contains("control=true")
                            .then(|| TcpStream::connect(("127.0.0.1", p)).unwrap());
                        // Keep the shell open until the client closes it.
                        let mut sink = [0u8; 64];
                        while matches!(c.read(&mut sink), Ok(n) if n > 0) {}
                        log.lock().unwrap().push("shell closed".into());
                    }
                });
            }
        });
        (port, log)
    }

    #[test]
    fn start_pushes_tunnels_and_reads_the_stream() {
        let mut wire = Vec::new();
        write_device_meta(&mut wire, "Pixel 9").unwrap();
        wire.extend_from_slice(&CODEC_H264.to_be_bytes());
        let first = Packet::Session {
            width: 1080,
            height: 2424,
            client_resized: false,
        };
        let config = Packet::Config(vec![0, 0, 0, 1, 0x67, 0x42, 0xc0, 0x1f]);
        write_packet(&mut wire, &first).unwrap();
        write_packet(&mut wire, &config).unwrap();
        let (port, log) = fake_device(wire);
        let mut client = AdbClient::new(port);
        client.timeout = Duration::from_secs(2);
        let jar = vec![1u8; 100_000];
        let mut m = Mirror::start(&client, &Serial("SER"), &jar, &Options::default()).unwrap();
        assert_eq!(m.device_name, "Pixel 9");
        assert_eq!(m.video.codec, CODEC_H264);
        assert_eq!(m.video.next_packet().unwrap(), first);
        assert_eq!(m.video.next_packet().unwrap(), config);
        m.stopper().unwrap().stop();
        assert!(m.video.next_packet().is_err(), "stop ends the stream");
        drop(m);
        let deadline = Instant::now() + Duration::from_secs(2);
        while !log.lock().unwrap().iter().any(|l| l == "shell closed") {
            assert!(
                Instant::now() < deadline,
                "shell not closed: {:?}",
                log.lock().unwrap()
            );
            std::thread::sleep(Duration::from_millis(10));
        }
        let log = log.lock().unwrap();
        assert_eq!(log[0], "sync:");
        assert_eq!(log[1], "pushed 100000");
        assert!(
            log[2].starts_with("reverse:forward:localabstract:scrcpy_"),
            "{}",
            log[2]
        );
        assert!(log[3].starts_with("shell:CLASSPATH=/data/local/tmp/pantul-scrcpy-server.jar"));
        assert!(log[4].starts_with("reverse:killforward:localabstract:scrcpy_"));
    }

    fn video_wire() -> Vec<u8> {
        let mut wire = Vec::new();
        write_device_meta(&mut wire, "Pixel 9").unwrap();
        wire.extend_from_slice(&CODEC_H264.to_be_bytes());
        write_packet(&mut wire, &Packet::Config(vec![0, 0, 0, 1, 0x67])).unwrap();
        wire
    }

    fn start_with(audio: Vec<u8>) -> Mirror {
        let (port, _log) = fake_device_with_audio(video_wire(), Some(audio));
        let mut client = AdbClient::new(port);
        client.timeout = Duration::from_secs(2);
        Mirror::start(&client, &Serial("SER"), &[1, 2, 3], &Options::default()).unwrap()
    }

    #[test]
    fn audio_socket_carries_raw_pcm() {
        let mut a = CODEC_RAW.to_be_bytes().to_vec();
        let pcm = Packet::Media {
            pts: 10_000,
            key: false,
            data: vec![1, 0, 2, 0, 3, 0, 4, 0],
        };
        write_packet(&mut a, &pcm).unwrap();
        let mut m = start_with(a);
        assert!(matches!(m.video.next_packet().unwrap(), Packet::Config(_)));
        let audio = m.audio.as_mut().expect("audio stream");
        assert_eq!(audio.codec, CODEC_RAW);
        assert_eq!(audio.next_packet().unwrap(), pcm);
        m.stopper().unwrap().stop();
        assert!(m.audio.as_mut().unwrap().next_packet().is_err());
    }

    #[test]
    fn device_without_audio_falls_back_to_video_only() {
        let m = start_with(STREAM_DISABLED.to_be_bytes().to_vec());
        assert!(m.audio.is_none());
        assert_eq!(m.device_name, "Pixel 9");
        let m = start_with(STREAM_ERROR.to_be_bytes().to_vec());
        assert!(m.audio.is_none());
    }

    #[test]
    fn packets_round_trip() {
        let packets = [
            Packet::Session {
                width: 1080,
                height: 2400,
                client_resized: false,
            },
            Packet::Config(vec![0, 0, 0, 1, 0x67, 1]),
            Packet::Media {
                pts: 33_333,
                key: true,
                data: vec![0, 0, 0, 1, 0x65, 2],
            },
            Packet::Media {
                pts: (1 << 61) - 1,
                key: false,
                data: vec![0, 0, 1, 0x41],
            },
            Packet::Session {
                width: 2400,
                height: 1080,
                client_resized: true,
            },
        ];
        let mut wire = Vec::new();
        write_device_meta(&mut wire, "Pixel 9").unwrap();
        wire.extend_from_slice(&CODEC_H264.to_be_bytes());
        for p in &packets {
            write_packet(&mut wire, p).unwrap();
        }
        let mut r = &wire[..];
        assert_eq!(read_device_meta(&mut r).unwrap(), "Pixel 9");
        let mut v = StreamReader::new(r).unwrap();
        assert_eq!(codec_name(v.codec), "h264");
        for p in &packets {
            assert_eq!(&v.next_packet().unwrap(), p);
        }
        assert!(v.next_packet().is_err(), "EOF ends the stream");
    }

    #[test]
    fn wire_layout_matches_the_server() {
        // Values from scrcpy's Streamer.java: config = 1<<62, key frame = 1<<61.
        let mut w = Vec::new();
        write_packet(&mut w, &Packet::Config(vec![9])).unwrap();
        assert_eq!(w, [0x40, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 1, 9]);
        let mut w = Vec::new();
        write_packet(
            &mut w,
            &Packet::Media {
                pts: 1,
                key: true,
                data: vec![7],
            },
        )
        .unwrap();
        assert_eq!(w, [0x20, 0, 0, 0, 0, 0, 0, 1, 0, 0, 0, 1, 7]);
        let mut w = Vec::new();
        write_packet(
            &mut w,
            &Packet::Session {
                width: 2,
                height: 3,
                client_resized: true,
            },
        )
        .unwrap();
        assert_eq!(w, [0x80, 0, 0, 1, 0, 0, 0, 2, 0, 0, 0, 3]);
    }

    #[test]
    fn rejects_bad_sizes() {
        let mut wire = CODEC_H264.to_be_bytes().to_vec();
        wire.extend_from_slice(&[0, 0, 0, 0, 0, 0, 0, 1, 0, 0, 0, 0]);
        let mut v = StreamReader::new(&wire[..]).unwrap();
        assert!(v.next_packet().is_err(), "zero-size packet");
    }

    #[test]
    fn device_meta_is_nul_padded_and_cut_safely() {
        let mut w = Vec::new();
        write_device_meta(&mut w, &"é".repeat(40)).unwrap();
        assert_eq!(w.len(), DEVICE_NAME_LEN);
        let name = read_device_meta(&mut &w[..]).unwrap();
        assert_eq!(name, "é".repeat(31));
    }

    #[test]
    fn server_command_has_version_scid_and_options() {
        let cmd = server_command(0xabcd, false, &Options::default());
        assert!(cmd.starts_with(
            "CLASSPATH=/data/local/tmp/pantul-scrcpy-server.jar app_process / com.genymobile.scrcpy.Server 5.0.1 "
        ));
        assert!(cmd.contains(" scid=0000abcd "), "{cmd}");
        assert!(cmd.contains(" audio=true audio_codec=raw"));
        assert!(cmd.contains(" control=true clipboard_autosync=false"));
        assert!(cmd.contains(" video_codec=h264"));
        assert!(cmd.contains(" max_size=1920 video_bit_rate=8000000 max_fps=60"));
        assert!(!cmd.contains("tunnel_forward"));
        let fwd = server_command(
            1,
            true,
            &Options {
                max_size: 0,
                bit_rate: 0,
                max_fps: 0,
                codec: "h264",
                audio: false,
                control: true,
                ..Options::default()
            },
        );
        assert!(
            fwd.ends_with(" audio=false control=true clipboard_autosync=false tunnel_forward=true"),
            "{fwd}"
        );

        let full_behav = server_command(
            2,
            false,
            &Options {
                stay_awake: true,
                show_touches: true,
                power_off_on_close: true,
                ..Options::default()
            },
        );
        assert!(full_behav.contains(" stay_awake=true show_touches=true power_off_on_close=true"));

        let read_only = server_command(
            3,
            false,
            &Options {
                control: false,
                stay_awake: true,
                show_touches: true,
                power_off_on_close: true,
                ..Options::default()
            },
        );
        assert!(read_only.contains(" control=false"));
        assert!(!read_only.contains("stay_awake"));
        assert!(!read_only.contains("show_touches"));
        assert!(!read_only.contains("power_off_on_close"));
    }

    #[test]
    fn scid_is_31_bit_and_named_like_the_server() {
        for _ in 0..50 {
            assert!(random_scid() <= 0x7fff_ffff);
        }
        assert_eq!(socket_name(0x1a2b), "scrcpy_00001a2b");
    }
}
