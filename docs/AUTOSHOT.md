# Auto-screenshots

Turn on **Auto-shot** in the rail and Pantul saves a PNG every time the
mirrored screen changes. Files land on the computer, never on the phone.

```
~/Library/Application Support/pantul/captures/
  2026-11-23_23-39-33_POCO-2311DRK48G/
    frame-00000.png
    frame-00001.png
```

One folder per time you press the button, named in local time and the device
label, so a folder sorts chronologically and is easy to recognise.

## A folder is required first

Auto-screenshots, manual screenshots and recording all write files, so all three
refuse to start until an output folder is chosen in **Preferences**. The rail
buttons are dimmed while none is set, and pressing one opens Preferences rather
than failing silently.

There is no fallback folder on purpose: writing into the app's data directory
hid files where no user would look.

The `output_dir` setting is stored in `settings.json`. A settings file written
before this option existed still loads — a missing field means "not chosen yet",
not a parse error.

## Why this is cheap

The stage already decodes a frame roughly 60 times a second to show it. A second
capture path — a screen-record stream, a second decoder, a device-side capture —
would double the work for a picture that is already in memory.

Instead the stage publishes the frame it just presented into a `FrameTap`
(`crates/video/src/tap.rs`), and the watcher reads from there:

| Stage | Cost |
|---|---|
| Mode off | one relaxed atomic load per presented frame |
| Mode on, no change | a memcpy of the current frame + a 32×32 downsample |
| Mode on, screen changed | the above, plus one PNG encode on the worker thread |

Nothing is decoded twice, and nothing is encoded on the UI or decode thread.

## How a change is detected

Each poll turns the frame into a `Signature`: a 32×32 grid of mean luminance,
sampled on a stride so a 4K picture costs the same as a small one. Two pictures
are "different" when the mean absolute difference across the grid reaches the
threshold (3/255 by default) — high enough to ignore codec noise and dithering,
low enough to notice a new screen or a dialog.

### A screen is captured only after it stops moving

The first version saved the first frame that differed, which meant a menu
sliding in was captured halfway across the screen — a user hit exactly that.
The detector now waits for the picture to hold still across a poll before
writing it, so the file is the screen the user actually ends up looking at.

A picture that never holds still (a playing video) is captured anyway once
`settle_timeout` passes, because a screenshot of moving content is still what
was asked for.

| Field | Default | Meaning |
|---|---|---|
| `settle` | 450 ms | how long a new picture must hold still |
| `settle_timeout` | 2 s | capture a never-resting picture after this long |

Two guards keep a busy screen from flooding the disk:

- **Cooldown** (1.2 s default): a change right after a save is dropped. Playing
  video therefore produces one file, not sixty per second.
- **Generation counter**: the stage presents ~60 frames a second but the
  watcher only looks at what is new since its last poll, so an idle screen costs
  no signature work at all.

The first picture in a session is the baseline, not a capture — otherwise every
folder would start with an identical "before" file.

## Tuning

`AutoShotConfig` in `crates/rec/src/autoshot.rs`:

| Field | Default | Meaning |
|---|---|---|
| `poll` | 500 ms | how often the tap is sampled |
| `threshold` | 3 / 255 | mean luminance change that counts as a new screen |
| `cooldown` | 1200 ms | minimum gap between files |

## Where it works

| Source | Auto-shot | How |
|---|---|---|
| Android (scrcpy) | yes | frame tap, one memcpy per presented frame |
| Fixture playback | yes | same path, used for verification |
| iPhone / iPad | **yes** | small JPEG captures compared over CoreDevice |
| AirPlay | yes | same stage as Android: the tap is attached before `start()` |

### The iPhone case

iOS refuses to send video on iOS 26 (see `docs/IOS.md`), but its screenshot
service still works. So the iPhone takes a different route
(`crates/ios/src/autoshot.rs`): the screen is captured as a **small JPEG** on
each poll and compared byte-for-byte with the previous one. A screen that has
not changed produces essentially identical bytes; a new screen changes most of
them.

Only the captures that are actually kept are re-taken at full quality as PNG, so
polling costs a fraction of a full screenshot per tick instead of a PNG.

The same settle rule applies — a change must hold still before it is written, so
a menu animation is not captured mid-slide.

Verified: the detector (8 tests, including a three-frame slide and a
never-resting screen). Not verified: a real capture loop on a phone, because the
test device was offline while this was written.

The rail only shows the button where a tap exists, so the mode is never
offered where it would silently do nothing.

## Verified

- Unit: signature distance, threshold, cooldown, baseline, folder naming and
  path safety, frame ordering — 14 tests in `autoshot`.
- End to end: a real tap, a real PNG encoder and a real folder, asserting one
  file per change, a valid PNG header, and that the tap is released on exit.
- On the running app with the fixture stream: one folder per session, one PNG
  per screen change, and a 640×360 file matching the stream (checked by eye —
  the frame shows the test pattern, not a blank screen).

A bug this caught: folder names were first built from UTC, so a session at
23:39 local was filed under `16:39`. They now use local time.
