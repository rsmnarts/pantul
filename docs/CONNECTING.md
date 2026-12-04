# Connecting a phone

The goal: open the app, and the phone is already there. Nobody should have to
run a script or know what `adb tcpip` means.

## Android

Every two seconds the launcher runs a plan. It is a pure decision function
(`crates/android/src/connect.rs`), so the behaviour is tested without a device:

| What it finds | What it does |
|---|---|
| A device already authorized over Wi-Fi | Ready — no cable needed |
| A device already authorized over USB | Ready, and switched to Wi-Fi in the background |
| A plugged-in phone that has not accepted the key | "Look at your phone and tap Allow." |
| A wireless address that dropped | Reconnects silently to the same address |
| Wireless debugging announcing a connect service | Connects, no code needed |
| Wireless debugging announcing a pairing service | Shows a six-digit code box |
| Nothing at all | Names both ways in, in plain language |

### Why the cable used to be needed again and again

A phone switched to TCP mode gets a new port each time wireless debugging
restarts, and the address is forgotten when the ADB server restarts. Both are
now handled:

- **The address is remembered.** `remembered-devices.json` beside
  `settings.json` keeps the last few working addresses, newest first, so a
  refresh retries them instead of asking the user.
- **A dead address is forgotten.** A reconnect gets 4 seconds; if it fails the
  address is dropped, so the next refresh is not slowed by a network that no
  longer exists.
- **A plugged-in phone is switched automatically.** The first time a phone is
  authorized over USB, `tcpip` runs and the app connects over Wi-Fi. It is
  recorded per serial, so the phone's `adbd` is not restarted on every refresh
  (that would drop the session).

### Never blocking the UI

Reconnecting to a dead address takes seconds at the TCP level. Auto-connect
therefore runs on a worker thread, at most one attempt at a time, and stores its
outcome for the next refresh to render. The launcher keeps drawing while it
waits.

Measured on this machine: with a stale remembered address seeded, the launcher
stayed responsive, the attempt failed, and the address was removed from the file
— which is exactly the "I had to replug the USB" complaint this fixes.

### Pairing without leaving the app

On Android 11+, wireless debugging announces a pairing service. The launcher
shows a six-digit box; typing the code pairs, and the phone appears in the list
without a cable ever being connected.

## iPhone / iPad

iOS discovery goes through usbmuxd, which macOS ships. A trusted device is
listed over USB and over Wi-Fi with no extra step; the launcher says so when the
list is empty ("plug in, tap Trust — it then also appears over Wi-Fi").

Developer Mode is not needed for screenshots, clipboard, or AirPlay.

## What is not handled

- **iOS pairing over RemotePairing.** A phone that never trusted this computer
  must be trusted once by cable. `idevice` has a `remote_pairing` module, but
  wiring it needs a trusted device to start from and was not verified here.
- **Android 10 and older** have no wireless debugging; the cable path (switch to
  TCP 5555) is the only one, and it is automatic once the phone is authorized.
- **A phone that changes networks** may be briefly unreachable until it
  announces itself over mDNS again.
