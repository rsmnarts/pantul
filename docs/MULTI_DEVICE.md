# Several devices at once

An Android phone and an iPhone can mirror side by side, each in its own window
with its own rail.

## What had to change

The app assumed one session in two separate ways:

| Before | Why it broke | Now |
|---|---|---|
| `IOS_SESSION` held the only iPhone | a second iPhone replaced the first | the session lives in `MIRRORS`, a UDID static only answers "which one" |
| the rail used `current_mirror()` = the **last** mirror | a button in window A controlled session B | each rail captures the id of the window it belongs to |
| `close_active` always showed the launcher | the launcher covered the other device | the launcher appears only when nothing is mirroring |
| one `IOS_AUTO_SHOT` slot | a second iPhone stopped the first worker | one worker per mirror id, like Android |

`ActiveMirror` now holds a `MirrorSource`:

```rust
enum MirrorSource {
    Android(Arc<Mutex<AndroidSession>>),
    Ios { session: Arc<Mutex<SessionHandle>>, label: String },
}
```

so one registry holds both platforms, and `mirror_action(id, name)` decides what
applies to which: window controls for both, key codes and rotation for Android
only, capture and clipboard for both by their own path.

## Why the id, not the window handle

Slint gives no way to compare two component handles for identity, so the id is
created before the window and captured by that window's rail callback:

```rust
let id = next_mirror_id();
let (mirror, panel) = open_mirror_window_bound(id, label, caps)?;  // panel → mirror_action(id, ..)
```

A button can therefore only ever reach its own session, and an id is never
reused, so a closed window's button matches nothing.

## Verified

`PANTUL_FIXTURE` now takes a `:`-separated list, which is how this is tested
without hardware:

```sh
PANTUL_FIXTURE="phone-a.scrcpy:phone-b.scrcpy" ./pantul
```

Two windows opened and **two independent decoders** started and finished:

```
video: format 640x360
video: format 640x360
stream ended
stream ended
```

Routing itself is covered by pure tests (`route_mirror`, `launcher_should_show`):
an id reaches only its own mirror, a closed id reaches none, and the launcher
returns only when the last device closes.

## Not verified

- A real Android phone and a real iPhone at the same time — only two fixtures
  were available. Nothing in the code distinguishes them beyond
  `MirrorSource`, but that pairing has not been run.

## Window placement & launcher

- The launcher (`AppWindow`) stays visible when an Android or iOS mirror opens,
  so a second device can be selected and connected right away.
- With one mirror open, its window + rail centres at **50%** of the screen.
- When a second mirror opens, both mirrors automatically arrange side by side
  at **25%** and **75%** (centred in each 50:50 half of the monitor), and the
  `autosize` rail button snaps any resized window back to its device's native
  screen proportions.
