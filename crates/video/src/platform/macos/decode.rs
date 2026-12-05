//! The macOS decoder: `VTDecompressionSession` in synchronous mode.
//!
//! The output callback fires before `decode_frame` returns, so frames come
//! straight out of [`VideoDecoder::push`] and nothing crosses threads. Output
//! pixel buffers are BGRA; `Frame` copies them out. Parameter sets arrive as
//! Annex B; the OS parses them (`CMVideoFormatDescriptionCreateFromH264...`),
//! so no Rust-side SPS parsing is needed.

use crate::bitstream::split_annex_b;

use std::ffi::c_void;
use std::ptr::NonNull;
use std::time::Duration;

use objc2_core_foundation::CFRetained;
use objc2_core_media::{
    kCMTimeInvalid, CMBlockBuffer, CMFormatDescription, CMSampleBuffer, CMSampleTimingInfo, CMTime,
    CMVideoFormatDescriptionCreateFromH264ParameterSets,
    CMVideoFormatDescriptionCreateFromHEVCParameterSets, CMVideoFormatDescriptionGetDimensions,
};
use objc2_core_video::{
    CVPixelBuffer, CVPixelBufferGetBaseAddress, CVPixelBufferGetBytesPerRow,
    CVPixelBufferGetHeight, CVPixelBufferGetWidth, CVPixelBufferLockBaseAddress,
    CVPixelBufferLockFlags, CVPixelBufferUnlockBaseAddress,
};
use objc2_video_toolbox::{
    kVTVideoDecoderSpecification_EnableHardwareAcceleratedVideoDecoder, VTDecodeFrameFlags,
    VTDecompressionOutputCallbackRecord, VTDecompressionSession,
};

use crate::codec::{Codec, ConfigData, Frame};
use crate::decoder::VideoDecoder;
use crate::source::EncodedFrame;

type Result<T> = std::result::Result<T, String>;

fn status(st: i32, what: &str) -> Result<()> {
    if st == 0 {
        Ok(())
    } else {
        Err(format!("{what} failed (OSStatus {st})"))
    }
}

/// The NAL unit type, for either codec's header layout.
///
/// H.264 keeps the type in the low 5 bits of the first byte. HEVC splits it
/// across the top of the first byte (`forbidden_zero_bit` then 6 type bits), so
/// a single mask cannot serve both — reading HEVC with the H.264 mask turns SPS
/// (33) into type 1, a picture.
fn nal_type(codec: Codec, nal: &[u8]) -> u8 {
    let Some(&first) = nal.first() else { return 0 };
    match codec {
        Codec::H264 => first & 0x1f,
        Codec::H265 => (first >> 1) & 0x3f,
    }
}

/// NAL unit types that carry parameter sets, per codec.
fn is_sps(codec: Codec, kind: u8) -> bool {
    matches!((codec, kind), (Codec::H264, 7) | (Codec::H265, 33))
}

fn is_pps(codec: Codec, kind: u8) -> bool {
    matches!((codec, kind), (Codec::H264, 8) | (Codec::H265, 34))
}

fn is_vps(codec: Codec, kind: u8) -> bool {
    matches!((codec, kind), (Codec::H265, 32))
}

/// Whether a NAL carries picture data. H.264: non-IDR and IDR slices. HEVC:
/// every VCL type (0..=31), which includes the IRAP pictures 16..=23.
fn is_picture(codec: Codec, kind: u8) -> bool {
    match codec {
        Codec::H264 => matches!(kind, 1 | 5),
        Codec::H265 => kind <= 31,
    }
}

// ---------------------------------------------------------------------------
// The decoder
// ---------------------------------------------------------------------------

/// Where the synchronous output callback deposits its pixel buffer.
#[derive(Default)]
struct DecodeSlot {
    buffer: Option<CFRetained<CVPixelBuffer>>,
}

/// `DecodeSlot` holds a CV pixel buffer, whose type is not marked Send; it is
/// only touched from the thread running the (synchronous) decode.
struct SendSlot(DecodeSlot);
unsafe impl Send for SendSlot {}

extern "C-unwind" fn vt_output(
    refcon: *mut c_void,
    _source_refcon: *mut c_void,
    status: i32,
    _flags: objc2_video_toolbox::VTDecodeInfoFlags,
    image: *mut CVPixelBuffer,
    _pts: CMTime,
    _dur: CMTime,
) {
    if status != 0 || image.is_null() {
        return;
    }
    // SAFETY: the refcon points at the DecodeSlot that owns the session, and
    // the (synchronous) decode is in flight.
    let slot = unsafe { &mut *(refcon as *mut DecodeSlot) };
    unsafe {
        // SAFETY: the callback's image buffer is borrowed (+0); retaining it
        // lets the slot keep it past the callback.
        slot.buffer = Some(CFRetained::retain(NonNull::new_unchecked(image)));
    }
}

struct Session {
    session: SendSafe<CFRetained<VTDecompressionSession>>,
    format: SendSafe<CFRetained<CMFormatDescription>>,
    slot: Box<SendSlot>,
}

/// VT objects are not marked Send, but a session is used from one thread at a
/// time (the stage's decode thread); `VideoDecoder` requires Send.
struct SendSafe<T>(T);
unsafe impl<T> Send for SendSafe<T> {}

pub struct MacDecoder {
    codec: Codec,
    sess: Option<Session>,
    /// The parameter sets the current session was built from.
    params: Vec<u8>,
    /// Parameter sets seen so far (they may arrive in separate packets).
    pending_vps: Option<Vec<u8>>,
    pending_sps: Option<Vec<u8>>,
    pending_pps: Option<Vec<u8>>,
}

impl MacDecoder {
    pub(crate) fn new(codec: Codec) -> Self {
        Self {
            codec,
            sess: None,
            params: Vec::new(),
            pending_vps: None,
            pending_sps: None,
            pending_pps: None,
        }
    }

    /// The parameter sets in the order the format description wants them.
    fn parameter_sets(&self) -> Vec<Vec<u8>> {
        let mut sets = Vec::with_capacity(3);
        if self.codec == Codec::H265 {
            if let Some(vps) = &self.pending_vps {
                sets.push(vps.clone());
            }
        }
        if let Some(sps) = &self.pending_sps {
            sets.push(sps.clone());
        }
        if let Some(pps) = &self.pending_pps {
            sets.push(pps.clone());
        }
        sets
    }

    /// Whether the pending parameter sets differ from the session's.
    fn params_changed(&self) -> bool {
        let mut key = Vec::new();
        for set in self.parameter_sets() {
            key.extend_from_slice(&(set.len() as u32).to_be_bytes());
            key.extend_from_slice(&set);
        }
        self.sess.is_some() && self.params != key
    }

    /// Builds a decompression session from the parameter sets collected so far.
    ///
    /// HEVC needs VPS, SPS and PPS; H.264 needs SPS and PPS.
    fn ensure_session(&mut self, sets: &[Vec<u8>]) -> Result<()> {
        let needed = if self.codec == Codec::H265 { 3 } else { 2 };
        if sets.len() < needed {
            return Err(format!(
                "{} parameter sets, {needed} are required",
                sets.len()
            ));
        }
        let mut key = Vec::new();
        for set in sets {
            key.extend_from_slice(&(set.len() as u32).to_be_bytes());
            key.extend_from_slice(set);
        }
        if self.params == key {
            return Ok(());
        }
        let mut ptrs: Vec<NonNull<u8>> = sets.iter().map(|s| NonNull::from(&s[0])).collect();
        let mut sizes: Vec<usize> = sets.iter().map(Vec::len).collect();

        // SAFETY: the pointers/sizes describe live NAL data; the out pointer is
        // valid. The H.264 variant parses the dimensions itself.
        let mut format: *const CMFormatDescription = std::ptr::null();
        let st = match self.codec {
            Codec::H264 => unsafe {
                CMVideoFormatDescriptionCreateFromH264ParameterSets(
                    None,
                    2,
                    NonNull::new_unchecked(ptrs.as_mut_ptr()),
                    NonNull::new_unchecked(sizes.as_mut_ptr()),
                    4, // H.264 NAL header length (the AVCC sizes we build)
                    NonNull::from(&mut format),
                )
            },
            Codec::H265 => unsafe {
                CMVideoFormatDescriptionCreateFromHEVCParameterSets(
                    None,
                    sets.len(),
                    NonNull::new_unchecked(ptrs.as_mut_ptr()),
                    NonNull::new_unchecked(sizes.as_mut_ptr()),
                    4, // NAL header length: the AVCC layout built below
                    None,
                    NonNull::from(&mut format),
                )
            },
        };
        status(st, "CMVideoFormatDescriptionCreateFrom*ParameterSets")?;
        let format =
            SendSafe(unsafe { CFRetained::from_raw(NonNull::new_unchecked(format.cast_mut())) });
        let (w, h) = unsafe {
            let d = CMVideoFormatDescriptionGetDimensions(&format.0);
            (d.width, d.height)
        };
        log::info!("video: format {w}x{h}");

        let bgra_key = objc2_core_foundation::CFString::from_str("PixelFormatType");
        let bgra_val = objc2_core_foundation::CFNumber::new_i32(0x42475241); // 'BGRA'
        let attrs = objc2_core_foundation::CFDictionary::from_slices(&[&*bgra_key], &[&*bgra_val]);
        let attrs_any =
            unsafe { CFRetained::cast_unchecked::<objc2_core_foundation::CFDictionary>(attrs) };
        let slot = Box::new(SendSlot(DecodeSlot::default()));
        let record = VTDecompressionOutputCallbackRecord {
            decompressionOutputCallback: Some(vt_output),
            decompressionOutputRefCon: (&slot.0 as *const DecodeSlot).cast_mut().cast::<c_void>(),
        };

        // `EnableHardwareAcceleratedVideoDecoder = 1` makes VideoToolbox refuse
        // to fall back: a stream the hardware decoder rejects fails every frame
        // with `kVTVideoDecoderBadDataErr` (-12909) and the stage stays blank
        // forever, with no error anywhere. Forcing it to 0 lets VideoToolbox
        // use the software decoder, which accepts the same parameter sets and
        // decodes the same access units. The parameter sets are untouched, so
        // this does not paper over a malformed stream — the hardware path
        // itself rejects the frames.
        let hw_key = unsafe { kVTVideoDecoderSpecification_EnableHardwareAcceleratedVideoDecoder };
        let hw_val = objc2_core_foundation::CFNumber::new_i32(0);
        let spec = objc2_core_foundation::CFDictionary::from_slices(&[hw_key], &[&*hw_val]);
        let spec_any =
            unsafe { CFRetained::cast_unchecked::<objc2_core_foundation::CFDictionary>(spec) };
        let mut sess: *mut VTDecompressionSession = std::ptr::null_mut();
        // SAFETY: valid pointers; the slot outlives the session (dropped first).
        let st = unsafe {
            VTDecompressionSession::create(
                None,
                &format.0,
                Some(&spec_any),
                Some(&attrs_any),
                &record,
                NonNull::from(&mut sess),
            )
        };
        status(st, "VTDecompressionSessionCreate")?;
        let session = SendSafe(unsafe { CFRetained::from_raw(NonNull::new_unchecked(sess)) });
        self.params = key;
        self.sess = Some(Session {
            session,
            format,
            slot,
        });
        Ok(())
    }

    fn decode_one(&mut self, annex_b: &[u8], pts_us: Option<u64>) -> Result<Option<Frame>> {
        let Some(sess) = &mut self.sess else {
            return Ok(None); // waiting for parameter sets
        };
        // Annex B -> AVCC: 4-byte big-endian lengths before each NAL.
        let nals = split_annex_b(annex_b);
        if nals.is_empty() {
            return Ok(None);
        }
        let mut avcc = Vec::with_capacity(annex_b.len() + 4 * nals.len());
        for nal in &nals {
            avcc.extend_from_slice(&(nal.len() as u32).to_be_bytes());
            avcc.extend_from_slice(nal);
        }

        // SAFETY: valid allocation + replace; the block buffer owns its copy.
        let mut bb: *mut CMBlockBuffer = std::ptr::null_mut();
        // SAFETY: no memory block: the buffer allocates its own copy of the
        // data that `replace_data_bytes` writes in.
        let st = unsafe {
            CMBlockBuffer::create_with_memory_block(
                None,
                std::ptr::null_mut(),
                avcc.len(),
                None,
                std::ptr::null(),
                0,
                avcc.len(),
                0,
                NonNull::from(&mut bb),
            )
        };
        status(st, "CMBlockBufferCreateWithMemoryBlock")?;
        let bb = unsafe { CFRetained::from_raw(NonNull::new_unchecked(bb)) };
        // SAFETY: the buffer was created with this length and no custom source.
        let st = unsafe {
            CMBlockBuffer::replace_data_bytes(
                NonNull::new_unchecked(avcc.as_mut_ptr().cast::<c_void>()),
                &bb,
                0,
                avcc.len(),
            )
        };
        status(st, "CMBlockBufferReplaceDataBytes")?;

        let pts = pts_us.unwrap_or(0).min(i64::MAX as u64) as i64;
        // SAFETY: extern statics are addresses; CMTime::new is a plain call.
        let timing = CMSampleTimingInfo {
            duration: unsafe { kCMTimeInvalid },
            presentationTimeStamp: unsafe { CMTime::new(pts, 1_000_000) },
            decodeTimeStamp: unsafe { kCMTimeInvalid },
        };
        let size = avcc.len();
        let mut sample: *mut CMSampleBuffer = std::ptr::null_mut();
        // SAFETY: one sample, one timing entry, one size entry; all pointers valid.
        let st = unsafe {
            CMSampleBuffer::create_ready(
                None,
                Some(&bb),
                Some(&sess.format.0),
                1,
                1,
                &timing,
                1,
                &size,
                NonNull::from(&mut sample),
            )
        };
        status(st, "CMSampleBufferCreateReady")?;
        let sample = unsafe { CFRetained::from_raw(NonNull::new_unchecked(sample)) };

        sess.slot.0.buffer = None;
        // SAFETY: the session outlives the call; the callback only touches the slot.
        let st = unsafe {
            sess.session.0.decode_frame(
                &sample,
                VTDecodeFrameFlags(0),
                std::ptr::null_mut(),
                std::ptr::null_mut(),
            )
        };
        if st != 0 {
            return Err(format!("decode failed (OSStatus {st})"));
        }
        Ok(sess.slot.0.buffer.take().map(|pb| bgra_copy(&pb)))
    }
}

impl VideoDecoder for MacDecoder {
    fn codec(&self) -> Codec {
        self.codec
    }

    fn push(&mut self, frame: &EncodedFrame) -> Vec<Frame> {
        // Parameter sets: (re)build the session when they change.
        let nals = split_annex_b(&frame.annex_b);
        // Sets may arrive in one packet or in separate ones; remember each and
        // build the session as soon as the codec's are all known.
        for nal in &nals {
            let kind = nal_type(self.codec, nal);
            if is_vps(self.codec, kind) {
                self.pending_vps = Some(nal.to_vec());
            } else if is_sps(self.codec, kind) {
                self.pending_sps = Some(nal.to_vec());
            } else if is_pps(self.codec, kind) {
                self.pending_pps = Some(nal.to_vec());
            }
        }
        if self.sess.is_none() || self.params_changed() {
            let sets = self.parameter_sets();
            let needed = if self.codec == Codec::H265 { 3 } else { 2 };
            if sets.len() >= needed {
                if let Err(e) = self.ensure_session(&sets) {
                    log::warn!("video: {e}");
                    return vec![];
                }
            }
        }
        // A frame with no picture NALs (only parameter sets) makes no picture.
        let has_picture = nals
            .iter()
            .any(|n| is_picture(self.codec, nal_type(self.codec, n)));
        if !has_picture {
            return vec![];
        }
        match self.decode_one(&frame.annex_b, frame.pts_us) {
            Ok(Some(f)) => vec![f],
            Ok(None) => vec![],
            Err(e) => {
                // The stream recovers at the next keyframe, but a decoder that
                // never produces a frame is otherwise completely silent — that
                // is how a blank stage goes unexplained.
                log::warn!("video: decode: {e}");
                vec![]
            }
        }
    }

    fn codec_data(&self) -> Option<ConfigData> {
        None // the recorder (Phase 2) reads the Annex B parameter sets directly
    }

    fn next_frame(&mut self, _timeout: Duration) -> Option<Frame> {
        None // push() is synchronous on macOS
    }
}

/// Copies a BGRA pixel buffer into a `Frame`.
fn bgra_copy(pb: &CFRetained<CVPixelBuffer>) -> Frame {
    // SAFETY: the buffer is locked for the duration of the copy.
    unsafe {
        let w = CVPixelBufferGetWidth(pb) as u32;
        let h = CVPixelBufferGetHeight(pb) as u32;
        let stride = CVPixelBufferGetBytesPerRow(pb) as usize;
        let mut frame = Frame {
            bgra: Vec::with_capacity(w as usize * h as usize * 4),
            width: w,
            height: h,
        };
        let st = CVPixelBufferLockBaseAddress(pb, CVPixelBufferLockFlags::empty());
        if st != 0 {
            return frame;
        }
        let base = CVPixelBufferGetBaseAddress(pb) as *const u8;
        if !base.is_null() {
            for row in 0..h as usize {
                let src = base.add(row * stride);
                frame
                    .bgra
                    .extend_from_slice(std::slice::from_raw_parts(src, w as usize * 4));
            }
        }
        CVPixelBufferUnlockBaseAddress(pb, CVPixelBufferLockFlags::empty());
        frame
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn splits_annex_b_nals() {
        let data = [
            0u8, 0, 0, 1, 0x67, 1, 2, 3, // SPS
            0, 0, 1, 0x68, 4, 5, // PPS
            0, 0, 0, 1, 0x65, 6, 7, // IDR (4-byte code)
        ];
        let nals = split_annex_b(&data);
        assert_eq!(nals.len(), 3);
        assert_eq!(nals[0], &[0x67, 1, 2, 3]);
        assert_eq!(nals[1], &[0x68, 4, 5]);
        assert_eq!(nals[2], &[0x65, 6, 7]);
    }

    #[test]
    fn nal_types() {
        assert_eq!(nal_type(Codec::H264, &[0x67, 0]), 7);
        assert_eq!(nal_type(Codec::H264, &[0x68]), 8);
        assert_eq!(nal_type(Codec::H264, &[0x65]), 5);
        assert_eq!(nal_type(Codec::H264, &[0x41, 9]), 1);
        assert_eq!(nal_type(Codec::H264, &[0]), 0);
    }

    #[test]
    fn hevc_parameter_sets_are_not_mistaken_for_pictures() {
        // Regression: the decoder used the H.264 mask (`& 0x1f`) for every
        // codec. HEVC SPS is 0x42, which that mask reads as type 2 — a VCL
        // picture type. The result was an HEVC stream that looked like it had
        // picture data while the SPS it carried was silently dropped as a
        // frame, so no session was ever built and the stage stayed blank.
        // 0x40 = VPS (32), 0x42 = SPS (33), 0x44 = PPS (34), 0x26 = IDR (19).
        assert_eq!(nal_type(Codec::H265, &[0x40, 1]), 32);
        assert_eq!(nal_type(Codec::H265, &[0x42, 1]), 33);
        assert_eq!(nal_type(Codec::H265, &[0x44, 1]), 34);
        assert_eq!(nal_type(Codec::H265, &[0x26, 1]), 19);

        let vps = [0x40u8, 1];
        let sps = [0x42u8, 1];
        let pps = [0x44u8, 1];
        let idr = [0x26u8, 1];
        assert!(is_vps(Codec::H265, nal_type(Codec::H265, &vps)));
        assert!(is_sps(Codec::H265, nal_type(Codec::H265, &sps)));
        assert!(is_pps(Codec::H265, nal_type(Codec::H265, &pps)));
        // Parameter sets must not count as picture data...
        for set in [&vps, &sps, &pps] {
            assert!(
                !is_picture(Codec::H265, nal_type(Codec::H265, set)),
                "a parameter set is not a picture"
            );
        }
        // ...and the IDR slice must.
        assert!(is_picture(Codec::H265, nal_type(Codec::H265, &idr)));
        // The H.264 mask would have misread the SPS, which is what broke it.
        assert_eq!(sps[0] & 0x1f, 2, "the old mask reports SPS as a VCL type");
    }

    #[test]
    fn h264_classification_is_unchanged() {
        // The fix must not disturb the codec that already worked.
        assert!(is_sps(Codec::H264, nal_type(Codec::H264, &[0x67])));
        assert!(is_pps(Codec::H264, nal_type(Codec::H264, &[0x68])));
        assert!(is_picture(Codec::H264, nal_type(Codec::H264, &[0x65])));
        assert!(is_picture(Codec::H264, nal_type(Codec::H264, &[0x41])));
        assert!(!is_vps(Codec::H264, 32), "H.264 has no VPS");
    }

    /// Decodes the committed synthetic fixture through VideoToolbox: the
    /// end-to-end proof that parameter sets, Annex B and the sync decode
    /// path work, without an Android device.
    #[test]
    fn decodes_the_synthetic_fixture() {
        use std::io::Read as _;
        let manifest_dir = std::env::var_os("CARGO_MANIFEST_DIR")
            .map(std::path::PathBuf::from)
            .unwrap_or_else(|| std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR")));
        let path = manifest_dir.join("../../apps/desktop/fixtures/synthetic-640x360.scrcpy");
        let mut data = Vec::new();
        std::fs::File::open(&path)
            .and_then(|mut f| f.read_to_end(&mut data))
            .expect("fixture file");
        assert!(data.len() > 64 + 4, "fixture too short");

        // Walk the wire packets (device meta + codec id skipped).
        let mut pos = 64 + 4;
        let mut decoder = MacDecoder::new(Codec::H264);
        let mut decoded = Vec::new();
        while pos + 12 <= data.len() {
            let head = &data[pos..pos + 12];
            let word =
                |i: usize| u32::from_be_bytes([head[i], head[i + 1], head[i + 2], head[i + 3]]);
            if head[0] & 0x80 != 0 {
                pos += 12; // session packet
                continue;
            }
            let len = word(8) as usize;
            if pos + 12 + len > data.len() {
                break;
            }
            let pts = u64::from_be_bytes(head[..8].try_into().unwrap()) & ((1 << 61) - 1);
            let flags = u64::from_be_bytes(head[..8].try_into().unwrap());
            let frame = EncodedFrame {
                annex_b: data[pos + 12..pos + 12 + len].to_vec(),
                pts_us: Some(pts),
                keyframe: flags & (1 << 61) != 0,
            };
            pos += 12 + len;
            let got = decoder.push(&frame);
            decoded.extend(got);
            if decoded.len() >= 3 {
                break; // a few frames are enough to prove the path
            }
        }
        assert!(!decoded.is_empty(), "VideoToolbox produced no frames");
        let f = &decoded[0];
        assert_eq!((f.width, f.height), (640, 360), "decoded size");
        // The test pattern is colourful: not everything is black.
        assert!(
            f.bgra
                .as_chunks::<4>()
                .0
                .iter()
                .any(|px| u32::from(px[0]) + u32::from(px[1]) + u32::from(px[2]) > 30),
            "decoded picture is all black"
        );
    }

    #[test]
    fn picture_nals_are_detected() {
        let data = [0, 0, 0, 1, 0x67, 9, 0, 0, 0, 1, 0x68, 9];
        let nals = split_annex_b(&data);
        let has_picture = nals
            .iter()
            .any(|n| is_picture(Codec::H264, nal_type(Codec::H264, n)));
        assert!(!has_picture, "only parameter sets");
        let data = [0, 0, 0, 1, 0x67, 9, 0, 0, 0, 1, 0x65, 9];
        let nals = split_annex_b(&data);
        assert!(nals
            .iter()
            .any(|n| is_picture(Codec::H264, nal_type(Codec::H264, n))));
    }

    /// The HEVC path end to end through VideoToolbox on a real access unit:
    /// parameter sets build a session and the IDR slice decodes to a picture.
    ///
    /// This is the test that would have caught the H.264-mask bug without a
    /// phone attached: with the old mask the SPS was read as a picture type and
    /// the session was never built.
    #[test]
    fn hevc_session_accepts_vps_sps_pps_then_decodes() {
        // A minimal but valid HEVC access unit is hardware-specific; build one
        // with ffmpeg if it is available, and skip cleanly if it is not.
        let dir = std::env::temp_dir().join("pantul-hevc-decode-test");
        let _ = std::fs::create_dir_all(&dir);
        let src = dir.join("in.h265");
        let made = std::process::Command::new("ffmpeg")
            .args([
                "-y",
                "-loglevel",
                "error",
                "-f",
                "lavfi",
                "-i",
                "testsrc2=size=320x180:rate=5",
                "-t",
                "0.4",
                "-c:v",
                "libx265",
                "-x265-params",
                "keyint=5:log-level=none",
                "-f",
                "hevc",
            ])
            .arg(&src)
            .status();
        if !matches!(made, Ok(s) if s.success()) {
            println!("skipped: ffmpeg with libx265 is not available");
            return;
        }
        let data = std::fs::read(&src).expect("the encoded stream");
        let _ = std::fs::remove_file(&src);
        assert!(!data.is_empty(), "ffmpeg produced nothing");

        let mut decoder = MacDecoder::new(Codec::H265);
        let mut frames = Vec::new();
        for unit in hevc_access_units(&data) {
            frames.extend(decoder.push(&EncodedFrame {
                annex_b: unit,
                pts_us: Some(0),
                keyframe: true,
            }));
            if !frames.is_empty() {
                break;
            }
        }
        assert!(
            !frames.is_empty(),
            "VideoToolbox decoded no HEVC frame (session built: {}, units: {})",
            decoder.sess.is_some(),
            hevc_access_units(&data).len()
        );
        let f = &frames[0];
        assert_eq!((f.width, f.height), (320, 180), "decoded size");
        assert!(!f.bgra.is_empty(), "empty picture");
    }

    /// Splits an Annex B HEVC stream into the units the decoder is fed: the
    /// parameter sets (and SEI) form one unit, then every VCL picture its own.
    ///
    /// That is the shape the phone's stream has, and the shape the decoder
    /// handles: the first unit builds the session, the picture units decode.
    fn hevc_access_units(data: &[u8]) -> Vec<Vec<u8>> {
        let nals = split_annex_b(data);
        let mut units: Vec<Vec<u8>> = Vec::new();
        let mut config: Vec<u8> = Vec::new();
        for nal in nals {
            let kind = nal_type(Codec::H265, nal);
            let mut unit = Vec::with_capacity(nal.len() + 4);
            unit.extend_from_slice(&[0, 0, 0, 1]);
            unit.extend_from_slice(nal);
            if is_vps(Codec::H265, kind) || is_sps(Codec::H265, kind) || is_pps(Codec::H265, kind) {
                config.extend_from_slice(&unit);
            } else if is_picture(Codec::H265, kind) {
                if !config.is_empty() {
                    units.push(std::mem::take(&mut config));
                }
                units.push(unit);
            } else {
                config.extend_from_slice(&unit); // SEI, AUD: ride with the config
            }
        }
        units
    }
}
