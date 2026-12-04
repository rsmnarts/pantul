# AirPlay receiver notes (Phase 5)

Mirroring for iPhones/iPads **without Developer Mode**: Control Center → Screen
Mirroring → "Pantul".

## How it is put together

`rust-airplay` 0.3.2 (GPL-3.0) owns the protocol — mDNS, RTSP, FairPlay/SRP
pairing, the RTP sockets, decryption and framing. `crates/airplay` is only the
seam:

```
rust-airplay ──Renderer──► StageRenderer ──FrameBridge──► AirPlaySource
                                                              │
                                                       FrameSource trait
                                                              ▼
                                                    the same video stage
                                                     Android already uses
```

`VideoFrame.data` arrives as Annex B — byte-for-byte the format `FrameSource`
already expects — so AirPlay needs no second decode or render path.

## Verified

- The receiver advertises as **"Pantul"** on `_airplay._tcp` (seen by
  `dns-sd -B`), so it appears in the iPhone's Screen Mirroring menu.
- Starting it from the app works: the iOS tab's AirPlay button opens a mirror
  window and the crate logs its listeners
  (`timing 52841 control 60298 data 50028 mirror 56802`).
- Frame handoff is unit-tested: frames reach the stage in order with PTS deltas,
  the announced shape is reported, closing the stream ends the source, and a
  refused audio stream is the documented non-fatal error.

## The black-screen bug (found on hardware)

The first real mirror session produced a window that stayed black while the
receiver's own log showed the stream was healthy — `670 video frames received,
670 written, 0 dropped`.

Cause: the render loop polls its source with a 1 s timeout and treated the
first `None` as "the source ended". A mirror session is silent until the phone
actually connects (14 s in that session), so the decode thread exited long
before the first frame and never came back.

Fix: `FrameSource::is_live` distinguishes "nothing yet" from "over". The stages
retry while a source reports live, and both the AirPlay and iOS sources answer
from their own session state. File-backed sources keep the default (`true`),
which preserves the old behaviour for fixtures.

The regression is covered by a test that reproduces it: silence first, then
frames, then close.

## What the rail offers

AirPlay is **receive-only**: the client streams to us and opens no channel
back, so nothing that sends input can work. The rail therefore shows only what
is real, driven by a capability set per source:

| Source | Buttons |
|---|---|
| Android (scrcpy) | all: close, rotate, fullscreen, record, screenshot, clipboard, sound, volume, power, back/home/recents |
| iOS (CoreDevice) | close, fullscreen, screenshot, clipboard — HID input is not wired yet, so navigation/volume/power are hidden |
| AirPlay | close, fullscreen, screenshot, auto-screenshot |

AirPlay is receive-only for **input**, not for capture: the sender streams to
us, but the frames are decoded by our own stage, which publishes each one into a
`FrameTap` exactly as it does for Android. A screenshot is therefore a copy and
an encode, and screen-change capture reuses the same worker.

The button set is driven by two separate flags now, because one `capture` flag
used to mean both "grab a frame" and "remux the bitstream":

| Flag | Android | iOS | AirPlay |
|---|---|---|---|
| `capture` (screenshot) | yes | yes | yes |
| `record` (remux to MP4) | yes | no | **no** |

That is what kept the screenshot button hidden on AirPlay for so long: the whole
group was gated on a flag whose value was false only because recording is
impossible.

Verified without a casting phone: a real `FrameTap` publish followed by the same
`save_png` the rail calls produced a 320x200 PNG. The button itself needs a real
AirPlay cast to press.

The AirPlay rail also used to dispatch into Android's action handler, where
every button silently did nothing because no Android session existed; it now
has its own handler.

## Not verified

- **A real iPhone connecting and its frames reaching the stage.** No device was
  used for the receive path.
- **Audio.** `StageRenderer::open_audio` refuses, which the crate's contract
  says continues the session without sound. Adding sound means implementing
  `AudioStream` and decoding AAC-ELD.
- **Port 7000.** macOS gives that port to its own AirPlay receiver
  (ControlCenter), so `run_receiver_on(..., port)` lets the caller choose; the UI
  currently asks for an ephemeral one. Clients discover the real port over mDNS,
  but this has not been exercised end to end.

## Reaching a device outside the LAN

The receiver binds every interface by default, which is what a home network
wants. A receiver that should only serve this machine can set `config.bind` to
`127.0.0.1`.
