//! Codecs, parameter sets, and decoded frames.

/// Video codec of a device stream.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Codec {
    H264,
    H265,
}

/// Codec configuration pulled from the stream start (Annex B parameter sets).
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ConfigData {
    /// H.264: SPS + PPS, in transmission order.
    Avc { sps: Vec<u8>, pps: Vec<u8> },
    /// HEVC: VPS + SPS + PPS, in transmission order.
    Hevc {
        vps: Vec<u8>,
        sps: Vec<u8>,
        pps: Vec<u8>,
    },
}

impl ConfigData {
    pub fn codec(&self) -> Codec {
        match self {
            ConfigData::Avc { .. } => Codec::H264,
            ConfigData::Hevc { .. } => Codec::H265,
        }
    }
}

/// One decoded picture: 32-bit BGRA rows, top row first.
#[derive(Clone, Debug, Default)]
pub struct Frame {
    pub bgra: Vec<u8>,
    pub width: u32,
    pub height: u32,
}
