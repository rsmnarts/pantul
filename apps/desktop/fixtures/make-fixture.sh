#!/bin/sh
# Regenerates the synthetic scrcpy wire fixture (no Android device needed).
# Output: synthetic-640x360.scrcpy next to this script.
#
# Wire format (see crates/android/src/mirror.rs): 64-byte device meta, video
# codec id, then 12-byte-header packets — one session packet (640x360) and
# one media packet per access unit, PTS in microseconds. Audio goes to a
# sibling .pcm file (s16le stereo 48 kHz), fed separately.

set -eu
cd "$(dirname "$0")"
TMP="$(mktemp -d)"
trap 'rm -rf "$TMP"' EXIT

ffmpeg -y -loglevel error -f lavfi -i "testsrc2=size=640x360:rate=30" \
  -f lavfi -i "sine=frequency=440:sample_rate=48000" -t 2 \
  -c:v libx264 -profile:v baseline -pix_fmt yuv420p \
  -x264-params "keyint=30:min-keyint=30" -an -f h264 "$TMP/video.h264"
ffmpeg -y -loglevel error -f lavfi -i "sine=frequency=440:sample_rate=48000" \
  -t 2 -c:a pcm_s16le -ac 2 -f s16le "$TMP/audio.pcm"

python3 - "$TMP/video.h264" synthetic-640x360.scrcpy <<'PY'
import struct, sys

annexb = open(sys.argv[1], "rb").read()

# Split Annex B into NAL units (3- and 4-byte start codes).
nals = []
i = 0
while i + 3 <= len(annexb):
    hdr = 3 if annexb[i:i+3] == b"\x00\x00\x01" else (4 if annexb[i:i+4] == b"\x00\x00\x00\x01" else 0)
    if not hdr:
        i += 1
        continue
    start = i + hdr
    j = start
    while j + 2 < len(annexb):
        if annexb[j:j+3] == b"\x00\x00\x01" or (j + 3 < len(annexb) and annexb[j:j+4] == b"\x00\x00\x00\x01"):
            k = j
            while k > start and annexb[k-1] == 0:
                k -= 1
            break
        j += 1
    else:
        k = len(annexb)
    if k > start:
        nals.append(annexb[start:k])
    i = j if j > start else start

FLAG_KEY = 1 << 61
pts_us = 33_333  # 30 fps

out = bytearray()
out += b"Pantul Synthetic".ljust(64, b"\x00")       # device meta
out += struct.pack(">I", 0x68323634)                   # 'h264'
# Session packet: 640x360 (flag_session >> 32 = 0x80000000 | 0).
out += struct.pack(">III", 0x80000000, 640, 360)

def media(data, pts, key):
    flags = (pts & ((1 << 61) - 1)) | (FLAG_KEY if key else 0)
    return struct.pack(">QI", flags, len(data)) + data

for nal in nals:
    t = nal[0] & 0x1f
    # Proper Annex B: 4-byte start code before each NAL.
    out += media(b"\x00\x00\x00\x01" + bytes(nal), pts_us, t == 5)
    if t in (1, 5):  # a slice: one frame passed
        pts_us += 33_333

open(sys.argv[2], "wb").write(out)
print(f"fixture: {len(out)} bytes, {len(nals)} NALs")
PY
cp "$TMP/audio.pcm" synthetic-640x360.pcm
ls -la synthetic-640x360.*
