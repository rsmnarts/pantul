#!/usr/bin/env bash
# Wireless ADB helper.
#
# Finds adb (Pantul data dir, Android SDK, or PATH), scans for Android 11+
# wireless-debugging services over mDNS, pairs with the on-screen code,
# connects, and waits until the device is ready.
#
# Usage:
#   scripts/adb-wireless.sh              interactive wizard
#   scripts/adb-wireless.sh pair         scan, pair, connect  (Android 11+)
#   scripts/adb-wireless.sh connect      scan and connect an already paired device
#   scripts/adb-wireless.sh connect IP:PORT
#   scripts/adb-wireless.sh usb          enable tcpip 5555 over USB, then connect
#   scripts/adb-wireless.sh status       list devices
#   scripts/adb-wireless.sh disconnect [IP:PORT]
#
# Env: SCAN_TIMEOUT (default 20s), ADB (explicit adb path)
set -uo pipefail

SCAN_TIMEOUT=${SCAN_TIMEOUT:-20}

if [ -t 1 ]; then
  C_OK=$'\033[1;32m'; C_INFO=$'\033[1;36m'; C_WARN=$'\033[1;33m'; C_ERR=$'\033[1;31m'; C_OFF=$'\033[0m'
else
  C_OK=; C_INFO=; C_WARN=; C_ERR=; C_OFF=
fi

say()  { printf '%s%s%s\n' "$C_INFO" "$*" "$C_OFF"; }
ok()   { printf '%s%s%s\n' "$C_OK" "$*" "$C_OFF"; }
warn() { printf '%s%s%s\n' "$C_WARN" "$*" "$C_OFF"; }
die()  { printf '%s%s%s\n' "$C_ERR" "$*" "$C_OFF" >&2; exit 1; }

find_adb() {
  local candidates=(
    "${ADB:-}"
    "$HOME/Library/Application Support/pantul/platform-tools/adb"
    "${ANDROID_HOME:-}/platform-tools/adb"
    "${ANDROID_SDK_ROOT:-}/platform-tools/adb"
    "$HOME/Library/Android/sdk/platform-tools/adb"
    "$HOME/Android/Sdk/platform-tools/adb"
  )
  local cand
  for cand in "${candidates[@]}"; do
    [ -n "$cand" ] && [ -x "$cand" ] && { printf '%s\n' "$cand"; return 0; }
  done
  if command -v adb >/dev/null 2>&1; then command -v adb; return 0; fi
  return 1
}

mdns_services() {
  "$ADB" mdns services 2>/dev/null || true
}

mdns_port() {  # $1 = extended regex matched against the service type
  mdns_services | awk -v re="$1" '$2 ~ re { print $3; exit }'
}

pair_port()    { mdns_port '_adb-tls-pairing\._tcp'; }
connect_port() { mdns_port '_adb-tls-connect\._tcp|_adb\._tcp'; }

scan_for() {  # $1 = pair|connect, $2 = timeout seconds
  local kind=$1 limit=$2 i val
  for ((i = 0; i < limit; i++)); do
    if [ "$kind" = pair ]; then val=$(pair_port); else val=$(connect_port); fi
    [ -n "$val" ] && { printf '%s\n' "$val"; return 0; }
    sleep 1
  done
  return 1
}

device_state() {  # $1 = serial
  "$ADB" devices | awk -v s="$1" '$1 == s { print $2 }'
}

wait_ready() {  # $1 = serial, $2 = timeout seconds
  local i state
  for ((i = 0; i < $2; i++)); do
    state=$(device_state "$1")
    case "$state" in
      device) return 0 ;;
      unauthorized) warn "unauthorized: accept the 'Allow USB debugging' prompt on the phone"; return 1 ;;
    esac
    sleep 1
  done
  return 1
}

show_device() {  # $1 = serial
  local model sdk
  model=$("$ADB" -s "$1" shell getprop ro.product.model 2>/dev/null | tr -d '\r')
  sdk=$("$ADB" -s "$1" shell getprop ro.build.version.sdk 2>/dev/null | tr -d '\r')
  printf '  %s  %s  (Android SDK %s)\n' "$1" "${model:-unknown}" "${sdk:-?}"
}

do_status() {
  say "Devices:"
  "$ADB" devices -l | sed '1d' | while read -r line; do
    [ -n "$line" ] && printf '  %s\n' "$line"
  done
  local serial
  for serial in $("$ADB" devices | awk '$2 == "device" { print $1 }'); do
    show_device "$serial"
  done
  "$ADB" mdns services 2>/dev/null | sed '1d'
}

do_connect_ip() {  # $1 = IP:PORT
  local addr=$1 out
  say "Connecting to $addr ..."
  out=$("$ADB" connect "$addr" 2>&1)
  printf '%s\n' "$out"
  case "$out" in
    *"connected to"*) ;;
    *) return 1 ;;
  esac
  if wait_ready "$addr" 10; then
    ok "Ready: $addr"
    show_device "$addr"
  else
    warn "Connected but device not ready yet ($(device_state "$addr" || true))"
    return 1
  fi
}

do_pair() {
  say "Setup: phone -> Developer options -> Wireless debugging -> ON, same Wi-Fi as this Mac."
  say "Tap 'Pair device with pairing code' and keep that dialog open."
  say "Scanning mDNS for ${SCAN_TIMEOUT}s ..."

  local pair conn code ip i
  pair=$(scan_for pair "$SCAN_TIMEOUT")

  if [ -z "$pair" ]; then
    conn=$(connect_port)
    if [ -n "$conn" ]; then
      warn "No pairing service found, but found a connect service: $conn"
      do_connect_ip "$conn" && return 0
    fi
    cat <<'EOF'

Nothing found over mDNS. Most likely causes:
  - phone and Mac on different Wi-Fi, or AP/client isolation enabled
  - Wireless debugging toggle is off
  - pairing dialog not open

Manual options:
  - Enter IP:PORT of the connect service:  scripts/adb-wireless.sh connect IP:PORT
  - Android 10 or older (no Wireless debugging): plug USB, then:
      scripts/adb-wireless.sh usb
EOF
    return 1
  fi

  ip=${pair%:*}
  printf '%sPairing service: %s%s\n' "$C_INFO" "$pair" "$C_OFF"
  read -rp "Enter the 6-digit pairing code from the phone: " code
  [ -n "$code" ] || die "No pairing code given."

  if ! "$ADB" pair "$pair" "$code"; then
    warn "Pairing failed. Check the code and that the dialog is still open, then retry."
    return 1
  fi

  say "Paired. Waiting for the connect service ..."
  conn=$(scan_for connect 15)
  if [ -z "$conn" ]; then
    read -rp "Connect service not found. Enter IP:PORT from 'Wireless debugging': " conn
  fi
  [ -n "$conn" ] || die "No connect address given."
  do_connect_ip "$conn"
}

do_connect_scan() {
  local conn
  say "Scanning for already-paired devices ..."
  conn=$(scan_for connect 10)
  if [ -z "$conn" ]; then
    read -rp "No service found. Enter IP:PORT from 'Wireless debugging': " conn
  fi
  [ -n "$conn" ] || die "No connect address given."
  do_connect_ip "$conn"
}

do_usb() {
  say "Lookup device over USB ..."
  local serial ip
  serial=$("$ADB" devices | awk '$2 == "device" { print $1; exit }')
  [ -n "$serial" ] || die "No USB device in 'device' state. Enable USB debugging and accept the prompt."

  ip=$("$ADB" -s "$serial" shell ip route 2>/dev/null | awk '/wlan/ { for (i = 1; i <= NF; i++) if ($i ~ /^src$/) { print $(i+1); exit } }')
  [ -n "$ip" ] || ip=$("$ADB" -s "$serial" shell ip route 2>/dev/null | awk '{ print $NF; exit }')

  say "Switching $serial to TCP 5555 ..."
  "$ADB" -s "$serial" tcpip 5555 || die "tcpip failed"
  sleep 2

  if [ -n "$ip" ]; then
    do_connect_ip "$ip:5555" || true
  else
    warn "Could not read the phone's Wi-Fi IP. Run: adb connect $( "$ADB" -s "$serial" shell ip route 2>/dev/null | awk '{ print $NF; exit }' ):5555"
  fi
  warn "You can unplug USB now if the wireless connection is active."
}

do_disconnect() {
  local target=${1:-}
  if [ -n "$target" ]; then
    "$ADB" disconnect "$target"
  else
    "$ADB" disconnect
  fi
}

usage() { sed -n '3,17p' "$0" | sed 's/^# \{0,1\}//'; }

main() {
  ADB=$(find_adb) || die "adb not found. Install platform-tools or set ADB=/path/to/adb"
  export ADB
  "$ADB" start-server >/dev/null 2>&1

  local cmd=${1:-}
  case "$cmd" in
    pair)            do_pair ;;
    connect)         if [ -n "${2:-}" ]; then do_connect_ip "$2"; else do_connect_scan; fi ;;
    usb)             do_usb ;;
    status)          do_status ;;
    disconnect)      do_disconnect "${2:-}" ;;
    ""|wizard)       wizard ;;
    -h|--help|help)  usage ;;
    *)               die "Unknown command: $cmd (try --help)" ;;
  esac
}

wizard() {
  do_status
  cat <<EOF

1) Pair a new device over wireless debugging (Android 11+)
2) Connect an already paired device (Android 11+, scan)
3) Enable TCP mode over USB (Android 10 and older)
4) Just show status
EOF
  local choice
  read -rp "Choice [1]: " choice
  case "${choice:-1}" in
    1) do_pair ;;
    2) do_connect_scan ;;
    3) do_usb ;;
    4) : ;;
    *) do_pair ;;
  esac
}

main "$@"
