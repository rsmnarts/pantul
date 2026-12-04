//! The Media Foundation decoder: Annex B in, BGRA frames out.
//!
//! A synchronous (software) MFT decodes to NV12 in system memory; the NV12 →
//! BGRA conversion runs on the CPU through `yuvutils` (SIMD). Portions of the
//! MFT plumbing are adapted under GPL-3.0 (see `docs/THIRD_PARTY.md`).

use std::mem::ManuallyDrop;
use std::time::Duration;

use windows::core::{Interface, Result as WResult, GUID};
use windows::Win32::Foundation::RECT;
use windows::Win32::Media::MediaFoundation::*;
use windows::Win32::System::Com::{CoInitializeEx, CoTaskMemFree, COINIT_MULTITHREADED};

use crate::codec::{Codec, ConfigData, Frame};
use crate::decoder::VideoDecoder;
use crate::source::EncodedFrame;

const MF_VERSION: u32 = 0x0002_0070;
const FRAME_100NS: i64 = 166_667;

pub fn startup() {
    unsafe {
        let _ = CoInitializeEx(None, COINIT_MULTITHREADED);
        let _ = MFStartup(MF_VERSION, MFSTARTUP_NOSOCKET);
    }
}

fn subtype(codec: Codec) -> GUID {
    match codec {
        Codec::H264 => MFVideoFormat_H264,
        Codec::H265 => MFVideoFormat_HEVC,
    }
}

/// Whether Windows has Media Foundation (`mfplat.dll`). Windows 10/11 "N"
/// editions ship without it until the Media Feature Pack is installed.
pub fn media_foundation_present() -> bool {
    use windows::Win32::Foundation::FreeLibrary;
    use windows::Win32::System::LibraryLoader::{LoadLibraryExW, LOAD_LIBRARY_SEARCH_SYSTEM32};
    static PRESENT: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *PRESENT.get_or_init(|| unsafe {
        match LoadLibraryExW(windows::core::w!("mfplat.dll"), None, LOAD_LIBRARY_SEARCH_SYSTEM32) {
            Ok(h) => {
                let _ = FreeLibrary(h);
                true
            }
            Err(e) => {
                log::warn!("mfplat.dll not found ({e}): no Media Foundation (Windows N without the Media Feature Pack?)");
                false
            }
        }
    })
}

/// Whether Windows has a decoder for `codec`.
pub fn decoder_available(codec: Codec) -> bool {
    if !media_foundation_present() {
        return false;
    }
    startup();
    unsafe {
        let input = MFT_REGISTER_TYPE_INFO {
            guidMajorType: MFMediaType_Video,
            guidSubtype: subtype(codec),
        };
        let mut list: *mut Option<IMFActivate> = std::ptr::null_mut();
        let mut count = 0u32;
        if MFTEnumEx(
            MFT_CATEGORY_VIDEO_DECODER,
            MFT_ENUM_FLAG_SYNCMFT | MFT_ENUM_FLAG_LOCALMFT | MFT_ENUM_FLAG_SORTANDFILTER,
            Some(&input),
            None,
            &mut list,
            &mut count,
        )
        .is_err()
        {
            return false;
        }
        if list.is_null() {
            return false;
        }
        for a in std::slice::from_raw_parts_mut(list, count as usize) {
            drop(a.take());
        }
        CoTaskMemFree(Some(list as _));
        count > 0
    }
}

/// COM interface pointers are not marked Send, but the decoder is only used
/// from one thread (the stage's decode thread); `VideoDecoder` needs Send.
struct SendCom<T>(T);
unsafe impl<T> Send for SendCom<T> {}

pub struct MfDecoder {
    t: SendCom<IMFTransform>,
    codec: Codec,
    provides_samples: bool,
    out_size: u32,
    width: u32,
    height: u32,
    /// Display aperture cut off from the padded NV12 picture.
    src: RECT,
    ts: i64,
}

impl MfDecoder {
    pub(crate) fn new(codec: Codec) -> WResult<Self> {
        unsafe {
            let input = MFT_REGISTER_TYPE_INFO {
                guidMajorType: MFMediaType_Video,
                guidSubtype: subtype(codec),
            };
            let mut list: *mut Option<IMFActivate> = std::ptr::null_mut();
            let mut count = 0u32;
            MFTEnumEx(
                MFT_CATEGORY_VIDEO_DECODER,
                MFT_ENUM_FLAG_SYNCMFT | MFT_ENUM_FLAG_LOCALMFT | MFT_ENUM_FLAG_SORTANDFILTER,
                Some(&input),
                None,
                &mut list,
                &mut count,
            )?;
            if list.is_null() || count == 0 {
                if !list.is_null() {
                    CoTaskMemFree(Some(list as _));
                }
                return Err(windows::core::Error::from(MF_E_TOPO_CODEC_NOT_FOUND));
            }
            let acts = std::slice::from_raw_parts_mut(list, count as usize);
            let mut found = None;
            for a in acts.iter_mut() {
                if let Some(a) = a.take() {
                    if found.is_none() {
                        if let Ok(t) = a.ActivateObject::<IMFTransform>() {
                            found = Some(t);
                        }
                    }
                }
            }
            CoTaskMemFree(Some(list as _));
            let t = found.ok_or_else(|| windows::core::Error::from(MF_E_TOPO_CODEC_NOT_FOUND))?;

            if let Ok(attrs) = t.GetAttributes() {
                let _ = attrs.SetUINT32(&MF_LOW_LATENCY, 1);
            }

            let mt = MFCreateMediaType()?;
            mt.SetGUID(&MF_MT_MAJOR_TYPE, &MFMediaType_Video)?;
            mt.SetGUID(&MF_MT_SUBTYPE, &subtype(codec))?;
            // Any frame size works: the real one arrives with the first frame
            // as MF_E_TRANSFORM_STREAM_CHANGE.
            mt.SetUINT64(&MF_MT_FRAME_SIZE, (1920u64 << 32) | 1080)?;
            mt.SetUINT32(&MF_MT_INTERLACE_MODE, MFVideoInterlace_Progressive.0 as u32)?;
            t.SetInputType(0, &mt, 0)?;

            let mut me = Self {
                t: SendCom(t),
                codec,
                provides_samples: false,
                out_size: 0,
                width: 0,
                height: 0,
                src: RECT::default(),
                ts: 0,
            };
            // Some decoders list no complete output type until the first
            // frame; they then signal MF_E_TRANSFORM_STREAM_CHANGE.
            if let Err(e) = me.pick_output() {
                log::info!("video: output type after the first frame ({e})");
            }
            me.t.0
                .ProcessMessage(MFT_MESSAGE_NOTIFY_BEGIN_STREAMING, 0)
                .inspect_err(|e| log::warn!("video: begin streaming: {e}"))?;
            me.t.0
                .ProcessMessage(MFT_MESSAGE_NOTIFY_START_OF_STREAM, 0)?;
            Ok(me)
        }
    }

    /// Choose NV12 output and read the picture size (again after a stream change).
    fn pick_output(&mut self) -> WResult<()> {
        unsafe {
            let mut i = 0;
            loop {
                let mt = self.t.0.GetOutputAvailableType(0, i)?;
                i += 1;
                if mt.GetGUID(&MF_MT_SUBTYPE)? != MFVideoFormat_NV12 {
                    continue;
                }
                self.t.0.SetOutputType(0, &mt, 0)?;
                let size = mt.GetUINT64(&MF_MT_FRAME_SIZE).unwrap_or(0);
                self.width = (size >> 32) as u32;
                self.height = (size & 0xffff_ffff) as u32;
                self.src = RECT {
                    left: 0,
                    top: 0,
                    right: self.width as i32,
                    bottom: self.height as i32,
                };
                let mut area = MFVideoArea::default();
                let mut got = 0u32;
                if mt
                    .GetBlob(
                        &MF_MT_MINIMUM_DISPLAY_APERTURE,
                        std::slice::from_raw_parts_mut(
                            &mut area as *mut _ as *mut u8,
                            std::mem::size_of::<MFVideoArea>(),
                        ),
                        Some(&mut got),
                    )
                    .is_ok()
                    && area.Area.cx > 0
                    && area.Area.cy > 0
                {
                    let x = area.OffsetX.value as i32;
                    let y = area.OffsetY.value as i32;
                    self.src = RECT {
                        left: x,
                        top: y,
                        right: x + area.Area.cx,
                        bottom: y + area.Area.cy,
                    };
                }
                let info = self.t.0.GetOutputStreamInfo(0)?;
                self.provides_samples =
                    info.dwFlags & (MFT_OUTPUT_STREAM_PROVIDES_SAMPLES.0 as u32) != 0;
                self.out_size = info.cbSize;
                log::info!(
                    "video: decoder output {}x{}, shown {}x{}",
                    self.width,
                    self.height,
                    self.src.right - self.src.left,
                    self.src.bottom - self.src.top
                );
                return Ok(());
            }
        }
    }

    pub fn flush(&self) {
        unsafe {
            let _ = self.t.0.ProcessMessage(MFT_MESSAGE_COMMAND_FLUSH, 0);
        }
    }

    /// Feed one Annex B access unit; calls `sink` with every NV12 sample out.
    fn input(&mut self, data: &[u8], sink: &mut dyn FnMut(&mut Self, &IMFSample)) -> WResult<()> {
        unsafe {
            let buf = MFCreateMemoryBuffer(data.len() as u32)?;
            let mut p = std::ptr::null_mut();
            buf.Lock(&mut p, None, None)?;
            std::ptr::copy_nonoverlapping(data.as_ptr(), p, data.len());
            buf.Unlock()?;
            buf.SetCurrentLength(data.len() as u32)?;
            let sample = MFCreateSample()?;
            sample.AddBuffer(&buf)?;
            sample.SetSampleTime(self.ts)?;
            sample.SetSampleDuration(FRAME_100NS)?;
            for _ in 0..4 {
                match self.t.0.ProcessInput(0, &sample, 0) {
                    Ok(()) => {
                        self.drain(sink)?;
                        return Ok(());
                    }
                    Err(e) if e.code() == MF_E_NOTACCEPTING => self.drain(sink)?,
                    Err(e) => return Err(e),
                }
            }
            Ok(())
        }
    }

    fn drain(&mut self, sink: &mut dyn FnMut(&mut Self, &IMFSample)) -> WResult<()> {
        unsafe {
            loop {
                let own = if self.provides_samples {
                    None
                } else {
                    let s = MFCreateSample()?;
                    s.AddBuffer(&MFCreateMemoryBuffer(self.out_size.max(1))?)?;
                    Some(s)
                };
                let mut out = [MFT_OUTPUT_DATA_BUFFER {
                    dwStreamID: 0,
                    pSample: ManuallyDrop::new(own),
                    dwStatus: 0,
                    pEvents: ManuallyDrop::new(None),
                }];
                let mut status = 0u32;
                let r = self.t.0.ProcessOutput(0, &mut out, &mut status);
                let sample = ManuallyDrop::take(&mut out[0].pSample);
                drop(ManuallyDrop::take(&mut out[0].pEvents));
                match r {
                    Ok(()) => {
                        if let Some(s) = sample {
                            sink(self, &s);
                        }
                    }
                    Err(e) if e.code() == MF_E_TRANSFORM_NEED_MORE_INPUT => return Ok(()),
                    Err(e) if e.code() == MF_E_TRANSFORM_STREAM_CHANGE => self.pick_output()?,
                    Err(e) => return Err(e),
                }
            }
        }
    }

    /// Copies the sample's NV12 buffer out and converts it to BGRA.
    fn sample_to_frame(&self, sample: &IMFSample) -> Option<Frame> {
        let (w, h) = (
            (self.src.right - self.src.left) as u32,
            (self.src.bottom - self.src.top) as u32,
        );
        if w == 0 || h == 0 {
            return None;
        }
        unsafe {
            let buffer = sample.GetBufferByIndex(0).ok()?;
            let b2: IMF2DBuffer = buffer.cast().ok()?;
            let mut src = std::ptr::null_mut();
            let mut pitch = 0i32;
            b2.Lock2D(&mut src, &mut pitch).ok()?;
            let full_h = self.height as usize;
            let (l, t) = (self.src.left as usize, self.src.top as usize);
            // Copy the aperture's Y and UV planes contiguously for yuvutils.
            let mut y = vec![0u8; w as usize * h as usize];
            let mut uv = vec![0u8; (w as usize / 2) * (h as usize / 2) * 2];
            for row in 0..h as usize {
                let src_row = src.add((t + row) * pitch as usize + l);
                y[row * w as usize..(row + 1) * w as usize]
                    .copy_from_slice(std::slice::from_raw_parts(src_row, w as usize));
            }
            let uv_start = full_h * pitch as usize + t / 2 * pitch as usize + l;
            for row in 0..h as usize / 2 {
                let src_row = src.add(uv_start + row * pitch as usize);
                let dst = &mut uv[row * w as usize..(row + 1) * w as usize];
                dst.copy_from_slice(std::slice::from_raw_parts(src_row, w as usize));
            }
            b2.Unlock2D().ok()?;

            let mut bgra = vec![0u8; w as usize * h as usize * 4];
            let image = yuvutils_rs::YuvBiPlanarImage {
                y_plane: &y,
                y_stride: w as u32,
                uv_plane: &uv,
                uv_stride: w as u32,
                width: w,
                height: h,
            };
            let r = yuvutils_rs::yuv_nv12_to_bgra(
                &image,
                &mut bgra,
                w,
                yuvutils_rs::YuvRange::Limited,
                yuvutils_rs::YuvStandardMatrix::Bt601,
                yuvutils_rs::YuvConversionMode::Balanced,
            );
            if r.is_err() {
                return None;
            }
            Some(Frame {
                bgra,
                width: w,
                height: h,
            })
        }
    }
}

impl VideoDecoder for MfDecoder {
    fn codec(&self) -> Codec {
        self.codec
    }

    fn push(&mut self, frame: &EncodedFrame) -> Vec<Frame> {
        self.ts += FRAME_100NS;
        let mut out = Vec::new();
        let mut sink = |me: &mut Self, s: &IMFSample| {
            if let Some(f) = me.sample_to_frame(s) {
                out.push(f);
            }
        };
        if let Err(e) = self.input(&frame.annex_b, &mut sink) {
            log::warn!("video: decode: {e}");
            self.flush();
            return out;
        }
        out
    }

    fn codec_data(&self) -> Option<ConfigData> {
        None // the recorder (Phase 2) reads the Annex B parameter sets directly
    }

    fn next_frame(&mut self, _timeout: Duration) -> Option<Frame> {
        None // push() is synchronous on Windows too
    }
}
