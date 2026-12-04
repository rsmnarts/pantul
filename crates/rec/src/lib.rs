//! Pantul recording: remux the device's own H.264/HEVC bitstream into MP4
//! (no re-encode — CPU ≈ 0, quality identical to the source) and PNG screenshots
//! from decoded frames.

pub mod autoshot;
pub mod recorder;
pub mod screenshot;

pub use autoshot::{frame_name, session_dir, AutoShot, AutoShotConfig, Signature, Step, GRID};
pub use recorder::{
    create_recorder, default_name as default_mp4_name, Recorder, RecorderConfig, RecorderState,
};
pub use screenshot::{default_name as default_png_name, save_png};
