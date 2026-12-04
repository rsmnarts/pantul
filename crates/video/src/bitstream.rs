//! NAL-unit helpers shared by the decoders and the recorder.
//!
//! The device's stream is Annex B (start-code separated); MP4 stores
//! length-prefixed NAL units and its `avcC`/`hvcC` box wants the parameter
//! sets raw. Both conversions live here so the decoders and the recorder
//! agree on the parsing.

use crate::ConfigData;

/// Splits an Annex B byte string (3- or 4-byte start codes) into NAL units.
pub fn split_annex_b(data: &[u8]) -> Vec<&[u8]> {
    let mut starts: Vec<(usize, usize)> = Vec::new(); // (payload_start, code_start)
    let mut i = 0;
    while i + 2 < data.len() {
        if data[i] == 0 && data[i + 1] == 0 && data[i + 2] == 1 {
            let code_start = if i > 0 && data[i - 1] == 0 { i - 1 } else { i };
            starts.push((i + 3, code_start));
            i += 3;
        } else {
            i += 1;
        }
    }
    let mut nals = Vec::with_capacity(starts.len());
    for (n, &(payload_start, code_start)) in starts.iter().enumerate() {
        let payload_end = if n + 1 < starts.len() {
            starts[n + 1].1
        } else {
            let _ = code_start;
            data.len()
        };
        // Trailing zero bytes belong to the next start code.
        let mut end = payload_end;
        while end > payload_start && data[end - 1] == 0 {
            end -= 1;
        }
        if end > payload_start {
            nals.push(&data[payload_start..end]);
        }
    }
    nals
}

/// Writes the NAL units of one Annex B access unit with 4-byte lengths (the
/// layout MP4 samples use). Returns `None` when the unit holds no NAL.
pub fn annex_b_to_length_prefixed(data: &[u8], out: &mut Vec<u8>) -> Option<()> {
    let nals = split_annex_b(data);
    if nals.is_empty() {
        return None;
    }
    out.clear();
    for nal in nals {
        out.extend_from_slice(&(nal.len() as u32).to_be_bytes());
        out.extend_from_slice(nal);
    }
    Some(())
}

/// H.264 NAL unit types that carry parameter sets.
const AVC_SPS: u8 = 7;
const AVC_PPS: u8 = 8;

/// HEVC NAL unit types (already shifted down by the 2-bit header).
const HEVC_VPS: u8 = 32;
const HEVC_SPS: u8 = 33;
const HEVC_PPS: u8 = 34;

/// Extracts the codec configuration from an Annex B keyframe/config unit.
///
/// The device sends SPS/PPS (and VPS for HEVC) ahead of the first picture —
/// sometimes in the same access unit, sometimes as a separate config packet.
/// Returns `None` while the set is still incomplete.
pub fn config_from_annex_b(codec: crate::Codec, data: &[u8]) -> Option<ConfigData> {
    let mut sps: Option<Vec<u8>> = None;
    let mut pps: Option<Vec<u8>> = None;
    let mut vps: Option<Vec<u8>> = None;
    for nal in split_annex_b(data) {
        let Some(&first) = nal.first() else { continue };
        let kind = match codec {
            crate::Codec::H264 => first & 0x1f,
            crate::Codec::H265 => (first >> 1) & 0x3f,
        };
        match (codec, kind) {
            (crate::Codec::H264, AVC_SPS) => sps = Some(nal.to_vec()),
            (crate::Codec::H264, AVC_PPS) => pps = Some(nal.to_vec()),
            (crate::Codec::H265, HEVC_VPS) => vps = Some(nal.to_vec()),
            (crate::Codec::H265, HEVC_SPS) => sps = Some(nal.to_vec()),
            (crate::Codec::H265, HEVC_PPS) => pps = Some(nal.to_vec()),
            _ => {}
        }
    }
    match codec {
        crate::Codec::H264 => Some(ConfigData::Avc {
            sps: sps?,
            pps: pps?,
        }),
        crate::Codec::H265 => Some(ConfigData::Hevc {
            vps: vps?,
            sps: sps?,
            pps: pps?,
        }),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn annex(nal: &[u8]) -> Vec<u8> {
        let mut v = vec![0, 0, 0, 1];
        v.extend_from_slice(nal);
        v
    }

    #[test]
    fn splits_three_and_four_byte_start_codes() {
        let mut data = annex(&[0x67, 1, 2]);
        data.extend_from_slice(&[0, 0, 1, 0x68, 3]);
        let nals = split_annex_b(&data);
        assert_eq!(nals.len(), 2);
        assert_eq!(nals[0], &[0x67, 1, 2]);
        assert_eq!(nals[1], &[0x68, 3]);
    }

    #[test]
    fn length_prefixes_every_nal() {
        let mut data = annex(&[0x65, 9, 9]);
        data.extend_from_slice(&annex(&[0x41, 7]));
        let mut out = Vec::new();
        annex_b_to_length_prefixed(&data, &mut out).unwrap();
        assert_eq!(out.len(), 4 + 3 + 4 + 2);
        assert_eq!(&out[..4], &3u32.to_be_bytes());
        assert_eq!(&out[7..11], &2u32.to_be_bytes());
    }

    #[test]
    fn finds_avc_parameter_sets() {
        let mut data = annex(&[0x67, 0xaa]);
        data.extend_from_slice(&annex(&[0x68, 0xbb]));
        data.extend_from_slice(&annex(&[0x65, 0xcc]));
        assert_eq!(
            config_from_annex_b(crate::Codec::H264, &data),
            Some(ConfigData::Avc {
                sps: vec![0x67, 0xaa],
                pps: vec![0x68, 0xbb],
            })
        );
    }

    #[test]
    fn incomplete_set_yields_none() {
        let data = annex(&[0x67, 0xaa]);
        assert_eq!(config_from_annex_b(crate::Codec::H264, &data), None);
    }
}
