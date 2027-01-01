#!/usr/bin/env bash
# SPDX-License-Identifier: LGPL-2.1-or-later
# gate-x11.sh — the X11 connection against real servers: a release reads the same as the one before it,
# which still asked libXau for the cookie. Runs in a lab guest.
#   scripts/gate-x11.sh session OLD NEW  in a desktop session: its X server, or Xwayland
#   scripts/gate-x11.sh server OLD NEW   starts an Xvfb that wants a cookie, and reaches it locally, over
#                                        TCP at the guest's own IPv4 address and, with sudo, over IPv6
#   scripts/gate-x11.sh flatpak NEW      in a session, after gate-sandbox.sh flatpak: the test app with the
#                                        X11 socket only reads what the host reads
#   scripts/gate-x11.sh snap NEW         after gate-sandbox.sh snap: the same for the strict snap, with an
#                                        Xvfb that wants a cookie
# OLD and NEW are unpacked release folders (bin/displaycaps). Needs Xvfb for `server` and `snap`.
set -uo pipefail
part="${1:?session|server|flatpak|snap}"; shift
case "$part" in session|server) OLD="$(cd "$1" && pwd)"; NEW="$(cd "$2" && pwd)" ;; *) NEW="$(cd "$1" && pwd)"; OLD="$NEW" ;; esac
T="$(mktemp -d)"; x=; v6=
trap '[ -n "$x" ] && kill "$x" 2>/dev/null; [ -n "$v6" ] && sudo -n ip addr del "$v6/128" dev lo; rm -rf "$T"' EXIT
fail=0
# RandR alone: no Wayland, no Mutter.
only_x11=(-u WAYLAND_DISPLAY -u XDG_CURRENT_DESKTOP XDG_SESSION_TYPE=x11)
facts() { # output file, then env's arguments and the command
  local out="$1"; shift
  env "${only_x11[@]}" env "$@" compositor-facts >"$out" 2>"$out.err"
}
# Inside a sandbox the other sources can differ, which isn't this gate's question.
randr_only() { # file...
  python3 - "$@" <<'P'
import json, sys
for p in sys.argv[1:]:
    try: d = json.load(open(p)).get("randr")
    except ValueError: d = "no facts: " + open(p + ".err").read()[:300]
    json.dump(d, open(p, "w"), indent=1, sort_keys=True)
P
}
reached() { grep -q '"vendor"' "$1"; }
report() { # label, read|refused, file A, file B
  local is=refused; reached "$3" && reached "$4" && is=read
  if [ "$is" = "$2" ] && cmp -s "$3" "$4"; then echo "ok   $1: $2, the same"
  else echo "FAIL $1: $is, $2 expected; $(diff "$3" "$4" | head -n 4 | tr '\n' ' ')$(head -c 300 "$4")"; fail=1; fi
}
both() { # label, read|refused, then environment settings
  local label="$1" want="$2"; shift 2
  facts "$T/old" "$@" "$OLD/bin/displaycaps"; facts "$T/new" "$@" "$NEW/bin/displaycaps"
  report "$label" "$want" "$T/old" "$T/new"
}
serve() { # Xvfb options; sets n (display number) and cookie
  cookie="$(od -An -tx1 -N16 /dev/urandom | tr -d ' \n')"
  : >"$T/server"; xauth -q -f "$T/server" add ":0" . "$cookie" || exit 2
  # The server takes any entry of its file, whatever display it names.
  mkfifo "$T/display"
  Xvfb -displayfd 3 -screen 0 1280x720x24 -noreset -auth "$T/server" "$@" 3>"$T/display" 2>"$T/xvfb.err" & x=$!
  read -r n <"$T/display" || { cat "$T/xvfb.err"; echo "Xvfb did not start"; exit 2; }
}
entry() { # file, display: a file with this one entry
  : >"$1"; xauth -q -f "$1" add "$2" . "$cookie"
}
no_cookie_in_output() {
  grep -rqi "$cookie" "$T"/old* "$T"/new* 2>/dev/null && { echo "FAIL the cookie is in the output"; fail=1; } || echo "ok   the cookie is not in the output"
}

case "$part" in
session)
  : "${DISPLAY:?run inside a session (scripts/desktop-session.sh)}"
  [ -n "${XAUTHORITY:-}" ] && echo "XAUTHORITY is set" || echo "XAUTHORITY is not set"
  both "the session as it is" read
  mkdir "$T/h"
  if [ -n "${XAUTHORITY:-}" ]; then cp "$XAUTHORITY" "$T/h/.Xauthority"; fi
  both "the file in HOME instead" read -u XAUTHORITY HOME="$T/h"
  ;;
server)
  serve -listen tcp
  entry "$T/local" ":$n"
  both "local" read DISPLAY=":$n" XAUTHORITY="$T/local"
  both "local, no cookie" refused DISPLAY=":$n" XAUTHORITY=/dev/null
  both "localhost over TCP" read DISPLAY="localhost:$n" XAUTHORITY="$T/local"
  ip="$(ip -4 -o addr show scope global | awk '{sub("/.*", "", $4); print $4; exit}')"
  if [ -n "$ip" ]; then
    entry "$T/remote" "$ip:$n"
    both "IPv4, not loopback" read DISPLAY="$ip:$n" XAUTHORITY="$T/remote"
    both "IPv4, only the local entry" refused DISPLAY="$ip:$n" XAUTHORITY="$T/local"
  else echo "FAIL no IPv4 address"; fail=1; fi
  # An address of the documentation range on lo: not the loopback address, so it counts as remote.
  if sudo -n ip addr add 2001:db8::7/128 dev lo nodad 2>/dev/null; then
    v6=2001:db8::7
    entry "$T/remote6" "[$v6]:$n"
    both "IPv6, not loopback" read DISPLAY="[$v6]:$n" XAUTHORITY="$T/remote6"
    both "IPv6, only the local entry" refused DISPLAY="[$v6]:$n" XAUTHORITY="$T/local"
  else echo "skip IPv6: no address could be added"; fi
  no_cookie_in_output
  ;;
flatpak)
  : "${DISPLAY:?run inside a session (scripts/desktop-session.sh)}"
  facts "$T/old" "$NEW/bin/displaycaps"
  facts "$T/new" flatpak run --command=displaycaps --nosocket=wayland --nosocket=fallback-x11 --socket=x11 \
    --env=XDG_SESSION_TYPE=x11 --unset-env=WAYLAND_DISPLAY --unset-env=XDG_CURRENT_DESKTOP io.github.stealthx3.DisplayCapsProbe
  randr_only "$T/old" "$T/new"
  report "Flatpak with the X11 socket only, against the host" read "$T/old" "$T/new"
  ;;
snap)
  serve -nolisten tcp
  # snapd hands the file on to the snap only from a place it can read.
  mine="$XDG_RUNTIME_DIR/gate-x11.auth"; entry "$mine" ":$n"
  export DISPLAY=":$n" XAUTHORITY="$mine"
  facts "$T/old" "$NEW/bin/displaycaps"; facts "$T/new" displaycaps-probe
  randr_only "$T/old" "$T/new"
  report "strict snap on X11, against the host" read "$T/old" "$T/new"
  no_cookie_in_output; rm -f "$mine"
  ;;
*) sed -n '4,14p' "$0"; exit 2 ;;
esac
[ $fail = 0 ] && echo "gate-x11 $part: PASS" || { echo "gate-x11 $part: FAIL"; exit 1; }
