//! End-to-end: a real H.264 fixture remuxed into MP4, then read back.
//!
//! Uses the synthetic Annex B stream checked into the repo (the same one the
//! fixture player feeds the stage), so the recorder is exercised on a real
//! bitstream rather than hand-built NALs.

use std::path::PathBuf;

use pantul_rec::{create_recorder, RecorderConfig};
use pantul_video::bitstream::{config_from_annex_b, split_annex_b};
use pantul_video::{Codec, ConfigData};

fn fixture() -> Vec<u8> {
    let manifest_dir = std::env::var_os("CARGO_MANIFEST_DIR")
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from(env!("CARGO_MANIFEST_DIR")));
    let path = manifest_dir.join("../../apps/desktop/fixtures/synthetic-640x360.scrcpy");
    let data = std::fs::read(&path).expect("read fixture");
    // 64-byte device meta + 4-byte codec id, then 12-byte-header packets:
    // session packet(s) and media packets (Annex B payloads).
    let mut pos = 64 + 4;
    let mut out = Vec::new();
    while pos + 12 <= data.len() {
        let head = &data[pos..pos + 12];
        if head[0] & 0x80 != 0 {
            pos += 12; // session packet
            continue;
        }
        let len = u32::from_be_bytes([head[8], head[9], head[10], head[11]]) as usize;
        if pos + 12 + len > data.len() {
            break;
        }
        out.extend_from_slice(&data[pos + 12..pos + 12 + len]);
        pos += 12 + len;
    }
    out
}

#[test]
fn remuxes_a_real_h264_stream() {
    let annex_b = fixture();
    let config = config_from_annex_b(Codec::H264, &annex_b).expect("parameter sets");
    let ConfigData::Avc { .. } = config else {
        panic!("fixture must be H.264");
    };

    let dir = std::env::temp_dir().join("pantul-rec-test");
    std::fs::create_dir_all(&dir).unwrap();
    let mut rec = create_recorder(RecorderConfig {
        dir: dir.clone(),
        name: Some(format!("fixture-{}", std::process::id())),
    })
    .unwrap();

    rec.start(Codec::H264, &config, 640, 360).unwrap();

    // One access unit = the parameter sets (if any) plus one VCL picture.
    // That is exactly what the device delivers: pushing a bare SPS as its
    // own sample makes the file invalid for every real decoder.
    let mut pts = 0u64;
    let mut unit: Vec<u8> = Vec::new();
    for nal in split_annex_b(&annex_b) {
        let kind = nal.first().copied().unwrap_or(0) & 0x1f;
        let is_picture = matches!(kind, 1 | 5);
        unit.extend_from_slice(&[0, 0, 0, 1]);
        unit.extend_from_slice(nal);
        if is_picture {
            rec.push(&unit, Some(pts), kind == 5);
            unit.clear();
            pts += 33_333;
        }
    }

    let path = rec.finish().unwrap();
    let bytes = std::fs::read(&path).unwrap();
    assert!(bytes.len() > 10_000, "recorded file is too small");
    assert_eq!(&bytes[4..8], b"ftyp", "not an MP4 (no ftyp box)");
    assert!(bytes.windows(4).any(|w| w == b"moov"), "moov box missing");
    assert!(
        bytes.windows(4).any(|w| w == b"avcC"),
        "avcC box missing (parameter sets not written)"
    );
    // Keep the file when PANTUL_KEEP_MP4 is set, so an external decoder
    // (ffprobe/QuickTime) can confirm the container is really playable.
    if std::env::var("PANTUL_KEEP_MP4").is_ok() {
        println!("kept: {}", path.display());
    } else {
        std::fs::remove_file(&path).ok();
    }
}
