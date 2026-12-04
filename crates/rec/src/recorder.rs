//! MP4 recording by remuxing the device bitstream — never a re-encode.

use std::path::{Path, PathBuf};

use pantul_video::bitstream::annex_b_to_length_prefixed;
use pantul_video::{Codec, ConfigData};

use mp4::{AvcConfig, Bytes, MediaConfig, Mp4Config, Mp4Sample, Mp4Writer, TrackConfig, TrackType};

/// Timescale of the video track: microseconds, so PTS values map 1:1.
const TIMESCALE: u32 = 1_000_000;

#[derive(Clone, Debug)]
pub struct RecorderConfig {
    /// Where recordings land.
    pub dir: PathBuf,
    /// Fixed base name; default is `pantul-<unix_ms>`.
    pub name: Option<String>,
}

impl Default for RecorderConfig {
    fn default() -> Self {
        Self {
            dir: std::env::temp_dir(),
            name: None,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RecorderState {
    Idle,
    Recording,
    Finished,
    Failed,
}

/// Remuxes Annex B access units into an `.mp4` (avcC/hvcC + length-prefixed
/// samples). The bitstream is copied verbatim; only the framing changes.
pub trait Recorder: Send {
    fn state(&self) -> RecorderState;

    /// The codec configuration must be known before the first sample.
    fn start(
        &mut self,
        codec: Codec,
        config: &ConfigData,
        width: u32,
        height: u32,
    ) -> Result<(), String>;

    /// One access unit (Annex B). Keyframes begin a new chunk.
    fn push(&mut self, annex_b: &[u8], pts_us: Option<u64>, keyframe: bool);

    /// Finalizes the file and returns its path.
    fn finish(self: Box<Self>) -> Result<PathBuf, String>;
}

/// Builds the MP4 remux recorder (pure Rust — same code on every platform).
pub fn create_recorder(config: RecorderConfig) -> Result<Box<dyn Recorder>, String> {
    let path = match config.name {
        Some(name) => config.dir.join(format!("{name}.mp4")),
        None => default_name(&config.dir, now_ms()),
    };
    Ok(Box::new(Mp4Recorder::new(path)))
}

/// Suggested recording file name inside `dir`.
pub fn default_name(dir: &Path, now_ms: u128) -> PathBuf {
    dir.join(format!("pantul-{now_ms}.mp4"))
}

fn now_ms() -> u128 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_millis())
        .unwrap_or(0)
}

struct Mp4Recorder {
    path: PathBuf,
    state: RecorderState,
    config: Option<ConfigData>,
    codec: Option<Codec>,
    writer: Option<Mp4Writer<std::io::BufWriter<std::fs::File>>>,
    track: u32,
    /// Last sample's PTS, so each sample's duration is the gap to the next.
    last_pts: u64,
}

impl Mp4Recorder {
    fn new(path: PathBuf) -> Self {
        Self {
            path,
            state: RecorderState::Idle,
            config: None,
            codec: None,
            writer: None,
            track: 0,
            last_pts: 0,
        }
    }
}

impl Recorder for Mp4Recorder {
    fn state(&self) -> RecorderState {
        self.state
    }

    fn start(
        &mut self,
        codec: Codec,
        config: &ConfigData,
        width: u32,
        height: u32,
    ) -> Result<(), String> {
        if self.state == RecorderState::Recording {
            return Err("recording already started".into());
        }
        let file = std::fs::File::create(&self.path)
            .map_err(|e| format!("recording {}: {e}", self.path.display()))?;
        let out = std::io::BufWriter::new(file);
        let mp4_config = Mp4Config {
            major_brand: str::parse::<mp4::FourCC>("isom").map_err(|e| e.to_string())?,
            minor_version: 512,
            compatible_brands: vec![
                str::parse::<mp4::FourCC>("isom").map_err(|e| e.to_string())?,
                str::parse::<mp4::FourCC>("iso2").map_err(|e| e.to_string())?,
                str::parse::<mp4::FourCC>("avc1").map_err(|e| e.to_string())?,
                str::parse::<mp4::FourCC>("mp41").map_err(|e| e.to_string())?,
            ],
            timescale: TIMESCALE,
        };
        let mut writer = Mp4Writer::write_start(out, &mp4_config).map_err(|e| e.to_string())?;

        // Widths above 65535 cannot be expressed in avcC; scrcpy never does
        // this, but clamp rather than panic.
        let media = match config {
            ConfigData::Avc { sps, pps } => MediaConfig::AvcConfig(AvcConfig {
                width: width.min(u16::MAX as u32) as u16,
                height: height.min(u16::MAX as u32) as u16,
                seq_param_set: nal_bytes(sps),
                pic_param_set: nal_bytes(pps),
            }),
            // The `mp4` crate cannot carry HEVC parameter sets yet, and the
            // server is asked for H.264 (see android::mirror Options).
            ConfigData::Hevc { .. } => {
                return Err("HeVC recording is not supported yet; ask for H.264".into())
            }
        };
        writer
            .add_track(&TrackConfig {
                track_type: TrackType::Video,
                // Must equal the movie timescale: `Mp4Sample::start_time` is
                // written in these units.
                timescale: TIMESCALE,
                language: "und".into(),
                media_conf: media,
            })
            .map_err(|e| e.to_string())?;
        // Track ids are assigned in order, starting at 1.
        self.track = 1;
        self.codec = Some(codec);
        self.config = Some(config.clone());
        self.writer = Some(writer);
        self.last_pts = 0;
        self.state = RecorderState::Recording;
        Ok(())
    }

    fn push(&mut self, annex_b: &[u8], pts_us: Option<u64>, keyframe: bool) {
        if self.state != RecorderState::Recording {
            return;
        }
        let Some(writer) = self.writer.as_mut() else {
            return;
        };
        let mut bytes = Vec::with_capacity(annex_b.len() + 16);
        if annex_b_to_length_prefixed(annex_b, &mut bytes).is_none() {
            return;
        }
        let pts = pts_us.unwrap_or(self.last_pts);
        // Duration is only known for the next sample; use the gap and patch
        // the last write by keeping it one sample behind. A 30 fps fallback
        // keeps the first sample sane.
        let duration = if self.last_pts == 0 {
            33_333
        } else {
            pts.saturating_sub(self.last_pts).clamp(1, 1_000_000) as u32
        };
        let sample = Mp4Sample {
            start_time: pts,
            duration,
            rendering_offset: 0,
            is_sync: keyframe,
            bytes: Bytes::from(bytes),
        };
        if writer.write_sample(self.track, &sample).is_err() {
            self.state = RecorderState::Failed;
            return;
        }
        self.last_pts = pts;
    }

    fn finish(mut self: Box<Self>) -> Result<PathBuf, String> {
        if let Some(mut writer) = self.writer.take() {
            writer.write_end().map_err(|e| e.to_string())?;
        }
        self.state = if self.state == RecorderState::Failed {
            RecorderState::Failed
        } else {
            RecorderState::Finished
        };
        Ok(self.path.clone())
    }
}

/// The config's parameter sets are raw NAL units (start code already
/// stripped by [`pantul_video::bitstream::config_from_annex_b`]); `avcC`
/// stores them verbatim, header byte included.
fn nal_bytes(nal: &[u8]) -> Vec<u8> {
    nal.to_vec()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn name_has_mp4_suffix() {
        let p = default_name(Path::new("/tmp/out"), 1234);
        assert_eq!(p, PathBuf::from("/tmp/out/pantul-1234.mp4"));
    }
}
