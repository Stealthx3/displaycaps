#!/usr/bin/env bash
# SPDX-License-Identifier: LGPL-2.1-or-later
# gate-desktop.sh — the desktop part of a release gate, in the desktop guest only: the passive check with its
# controls, a capture searched for serials, and the Flatpak runs, on every desktop.
#   edid on|off     give the guest's monitor an invented serial (scripts/capture-search.py), or undo it;
#                   both restart the guest
#   run DESKTOP     gnome | plasma | sway | plasmax11; ends with "desktop gate: PASS" or FAIL
# RELEASE=<folder> is the unpacked release package to test (default ~/release); ~/portable holds the same
# files for the Flatpak runs (scripts/gate-sandbox.sh). Move old ~/sandbox-gate results away first.
set -uo pipefail
cd "$(dirname "$0")/.."
FW=/lib/firmware/edid/displaycaps-gate.bin CONF=/etc/modprobe.d/displaycaps-gate.conf O=Virtual-1
fail=0
bad() { echo "FAIL $*"; fail=1; }

cmd_edid() {
  case "${1:-}" in
    on) t="$(mktemp)"; python3 scripts/capture-search.py make-edid "$t" || exit 1
        sudo install -Dm644 "$t" "$FW"; rm -f "$t"
        echo "options drm edid_firmware=$O:edid/$(basename "$FW")" | sudo tee "$CONF" >/dev/null ;;
    off) sudo rm -f "$FW" "$CONF" ;;
    *) echo "usage: edid on|off" >&2; exit 2 ;;
  esac
  sync; echo "edid $1: restarting"; sudo systemd-run -q --on-active=2 systemctl reboot
}

passive() { # $1 = the command; prints the verdict, returns its exit code
  local out rc; out="$(PASSIVE_CMD="$1" bash scripts/check-passive.sh 2>&1)"; rc=$?
  grep -m1 -iE 'passive check' <<<"$out" | cut -c1-200; return $rc
}

controls() { # the check must fail for these, each by its own rule, and pass for a harmless command
  local d; d="$(mktemp -d)"
  printf '#!/bin/sh\ncat /dev/i2c-0 >/dev/null 2>&1; exit 0\n' > "$d/i2c"
  printf '#!/bin/sh\nmodetest -c >/dev/null 2>&1; exit 0\n' > "$d/probe"; chmod +x "$d"/*
  local want c
  while IFS='|' read -r c want; do
    out="$(PASSIVE_CMD="$c" bash scripts/check-passive.sh 2>&1)" && { bad "control passed: $c"; continue; }
    grep -q "$want" <<<"$out" && echo "ok   control: $(basename "$c")" || bad "control $c failed for another reason"
  done <<LIST
/nonexistent/displaycaps probe|the traced command exited
false|the traced command exited
displaycaps probe --no-such-option|the traced command exited
$d/i2c|opened I2C/CEC node
$d/probe|forced connector probe
LIST
  passive "ls /sys/class/drm" >/dev/null && echo "ok   control: harmless command" || bad "harmless command"
  rm -rf "$d"
}

change() { # $1 = desktop, $2 = there | back
  case "$1:$2" in
    gnome:there) gdctl set --logical-monitor --primary --scale 1.25 --monitor $O --mode "$mode" ;;
    gnome:back) gdctl set --logical-monitor --primary --scale 1 --monitor $O --mode "$mode" ;;
    plasma:there) kscreen-doctor output.$O.scale.1.5 ;;
    plasma:back) kscreen-doctor output.$O.scale.1 ;;
    sway:there) swaymsg output $O scale 1.5 ;;
    sway:back) swaymsg output $O scale 1 ;;
    plasmax11:there) xrandr --output $O --mode 1920x1080 ;;
    plasmax11:back) xrandr --output $O --auto ;;
  esac >/dev/null 2>&1
}

cmd_run() {
  local d="${1:?gnome|plasma|sway|plasmax11}" line x mode=""
  line="$(bash scripts/desktop-session.sh "$d")" || { echo "desktop gate: FAIL (no $d session)"; exit 1; }
  eval "$line"; export PATH="${RELEASE:-$HOME/release}/bin:$PATH"
  [ "$d" = sway ] && { SWAYSOCK="$(ls "$XDG_RUNTIME_DIR"/sway-ipc.*.sock | head -1)"; export SWAYSOCK; }
  [ "$d" = gnome ] && mode="$(gdctl show | grep -oE '[0-9]+x[0-9]+@[0-9.]+' | head -1)"
  echo "== $d: $(command -v displaycaps), $(displaycaps --version)"
  controls
  x="$(mktemp -d)"
  { gdctl show -v; xrandr --verbose; wayland-info; wlr-randr; } > "$x/tools.txt" 2>/dev/null
  python3 scripts/capture-search.py control "$x/tools.txt"
  passive "displaycaps probe" || bad probe
  (sleep 7; change "$d" there) &
  passive "displaycaps watch --events 1 --seconds 40 --kms-poll 500" || bad "watch (or no change arrived)"
  wait; change "$d" back
  CAPTURE_OUT="$x/out" bash scripts/check-passive.sh "lab-$d" >"$x/log" 2>&1 || bad "capture: $(tail -1 "$x/log")"
  mkdir "$x/lab-$d"; tar -xzf "$x"/out/*.tar.gz -C "$x/lab-$d" || bad "no capture"
  python3 scripts/capture-search.py search "$x/lab-$d" || bad "capture search"
  rm -rf "$x"
  if [ "$d" != plasmax11 ]; then
    bash scripts/gate-sandbox.sh flatpak "$d" || bad flatpak
    bash scripts/gate-sandbox.sh check || bad "sandbox check"
  fi
  [ $fail = 0 ] && echo "desktop gate: PASS ($d)" || echo "desktop gate: FAIL ($d)"
  exit $fail
}

cmd="${1:?edid|run}"; shift
case "$cmd" in edid|run) "cmd_$cmd" "$@" ;; *) echo "edid|run" >&2; exit 2 ;; esac
