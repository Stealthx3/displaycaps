#!/usr/bin/env bash
# SPDX-License-Identifier: LGPL-2.1-or-later
# gate-x11.sh — the X11 connection against real servers: a release reads the same as the one before it,
# which still asked libXau for the cookie. Runs in a lab guest.
#   scripts/gate-x11.sh session OLD NEW  in a desktop session: its X server, or Xwayland; with the right,
#                                        a wrong and no cookie, the whole snapshot, and RUNS processes of
#                                        8 threads and the app's own connect
#   scripts/gate-x11.sh ssh OLD NEW      a display forwarded by SSH from this guest to itself, over an sshd
#                                        of its own on a free port, with its own keys: the guest's settings
#                                        stay as they are. In a session, or else with its own Xvfb
#   scripts/gate-x11.sh server OLD NEW   starts an Xvfb that wants a cookie, and reaches it locally, over
#                                        TCP at the guest's own IPv4 address and, with sudo, over IPv6
#   scripts/gate-x11.sh flatpak NEW      in a session, after gate-sandbox.sh flatpak: the test app with the
#                                        X11 socket only reads what the host reads
#   scripts/gate-x11.sh snap NEW         after gate-sandbox.sh snap: the same for the strict snap, with an
#                                        Xvfb that wants a cookie
# OLD and NEW are unpacked release folders (bin/displaycaps). Needs Xvfb for
# `server` and `snap`, python3, and cc with libxcb's headers for `session`.
set -uo pipefail
part="${1:?session|ssh|server|flatpak|snap}"; shift
case "$part" in session|ssh|server) OLD="$(cd "$1" && pwd)"; NEW="$(cd "$2" && pwd)" ;; *) NEW="$(cd "$1" && pwd)"; OLD="$NEW" ;; esac
here="$(cd "$(dirname "$0")/.." && pwd)"
T="$(mktemp -d)"; x=; v6=; hosts=; d=
trap '[ -n "$hosts" ] && DISPLAY="$d" xhost $hosts >/dev/null; [ -n "$x" ] && kill "$x" 2>/dev/null; [ -f "$T/sshd.pid" ] && kill "$(cat "$T/sshd.pid")"; [ -n "$v6" ] && sudo -n ip addr del "$v6/128" dev lo; rm -rf "$T"' EXIT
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
# The whole snapshot, without the times, the same from both versions. A newer schema version is named
# and isn't a difference; a changed or added fact is.
whole() { # label, then environment settings
  local label="$1" v n; shift
  for v in old new; do
    [ $v = old ] && n="$OLD" || n="$NEW"
    env "$@" "$n/bin/displaycaps" probe --unbounded >"$T/$v" 2>"$T/$v.err" || { echo "FAIL $label: $v ended with $? $(head -c 300 "$T/$v.err")"; fail=1; return; }
  done
  python3 - "$T/old" "$T/new" "$label" <<'P' || fail=1
import json, sys
def strip(v):
    if isinstance(v, dict): return {k: strip(x) for k, x in v.items() if k not in ("taken_at_ms", "read_at_ms")}
    return [strip(x) for x in v] if isinstance(v, list) else v
def walk(a, b, at=""):
    if type(a) is type(b) is dict:
        for k in sorted(a.keys() | b.keys()): yield from walk(a.get(k), b.get(k), f"{at}.{k}")
    elif type(a) is type(b) is list and len(a) == len(b):
        for i, (x, y) in enumerate(zip(a, b)): yield from walk(x, y, f"{at}[{i}]")
    elif a != b: yield f"{at}: {json.dumps(a)[:100]} -> {json.dumps(b)[:100]}"
old, new = (strip(json.load(open(p))) for p in sys.argv[1:3])
schema = [s.pop("schema_version", None) for s in (old, new)]
d = list(walk(old, new)); n = len(json.dumps(new))
print(("FAIL" if d or n < 500 else "ok  "), f"{sys.argv[3]}: the whole snapshot, {n} characters,", "the same" if not d else "; ".join(d[:5]),
      *([f"(schema {schema[0]} -> {schema[1]})"] if schema[0] != schema[1] else []))
sys.exit(bool(d) or n < 500)
P
}
# A home with this session's entries, and one where every cookie is another.
homes() {
  mkdir -p "$T/h" "$T/wrong"; : >"$T/h/.Xauthority"
  [ -n "${XAUTHORITY:-}" ] && cp "$XAUTHORITY" "$T/h/.Xauthority"
  python3 - "$T/h/.Xauthority" "$T/wrong/.Xauthority" <<'P'
import sys
b = open(sys.argv[1], "rb").read(); out = b""; i = 0
while i < len(b):
    out += b[i:i+2]; i += 2
    for field in range(4):
        n = int.from_bytes(b[i:i+2], "big"); v = b[i+2:i+2+n]; i += 2 + n
        out += n.to_bytes(2, "big") + (bytes(c ^ 0x55 for c in v) if field == 3 else v)
open(sys.argv[2], "wb").write(out)
P
}
cookies() { # with the right, a wrong and no cookie; $1: what the last two must give
  both "the cookie from HOME" read -u XAUTHORITY HOME="$T/h"
  both "a wrong cookie" "$1" -u XAUTHORITY HOME="$T/wrong"
  both "no cookie" "$1" -u XAUTHORITY HOME="$T"
}
threads() { # RUNS processes of 8 threads and the app's own connect, without XAUTHORITY
  local i runs="${RUNS:-300}"
  cc -std=gnu11 -O1 -I"$here/include" "$here/tests/x11/first-use.c" -o "$T/first-use" -L"$NEW/lib" -ldisplaycaps -lxcb -lpthread || exit 2
  : >"$T/rc"
  for ((i = 0; i < runs; i++)); do
    (APP_DELAY_US=$((i % 50 * 100)) GLIBC_TUNABLES=glibc.malloc.tcache_count=0 LD_LIBRARY_PATH="$NEW/lib" \
      env "${only_x11[@]}" env -u XAUTHORITY HOME="$T/h" timeout 60 "$T/first-use" 8 1; echo $? >>"$T/rc") 2>/dev/null
  done
  # 3: first-use looks for Xvfb's output, which a desktop doesn't have.
  i="$(grep -cxE '0|3' "$T/rc")"
  [ "$i" = "$runs" ] && echo "ok   $runs processes of 8 threads and the app's connect: none died" || { echo "FAIL $((runs - i)) of $runs processes died: $(sort "$T/rc" | uniq -c | tr '\n' ';')"; fail=1; }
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
  homes
  # Where the server lets this user in without a cookie, that is taken back for the test.
  want=read; d="$DISPLAY"
  if [ -n "${XAUTHORITY:-}" ]; then
    want=refused
    hosts="$(xhost | grep -i '^SI:localuser:' | sed 's/^/+/' | tr '\n' ' ')"
    for h in $hosts; do xhost "-${h#+}" >/dev/null; done
  else echo "     this server asks for no cookie"; fi
  cookies "$want"
  [ -n "$hosts" ] && { xhost $hosts >/dev/null; hosts=; }
  whole "the session as it is"
  # On Wayland, what the compositor says itself: its protocols and, on GNOME, Mutter over D-Bus.
  if [ -n "${WAYLAND_DISPLAY:-}" ]; then
    for v in old new; do [ $v = old ] && b="$OLD" || b="$NEW"; "$b/bin/displaycaps" compositor-facts >"$T/$v" 2>"$T/$v.err"; done
    python3 - "$T/new" "${XDG_CURRENT_DESKTOP:-}" <<'P' || fail=1
import json, sys
f = json.load(open(sys.argv[1])); need = ["wayland"] + (["mutter"] if "gnome" in sys.argv[2].lower() else [])
bad = [k for k in need if "ok" not in (f.get(k) or {})]
print(("FAIL" if bad else "ok  "), "the compositor's own sources:", ", ".join(k for k in f if f[k]), *(["- not read:", *bad] if bad else []))
sys.exit(bool(bad))
P
    cmp -s "$T/old" "$T/new" && echo "ok   the compositor's own facts: the same" || { echo "FAIL the compositor's own facts: $(diff "$T/old" "$T/new" | head -n 6 | tr '\n' ' ')"; fail=1; }
  fi
  whole "X11 alone" "${only_x11[@]}"
  threads
  ;;
ssh)
  if [ -z "${DISPLAY:-}" ]; then
    serve -nolisten tcp; entry "$T/local" ":$n"; export DISPLAY=":$n" XAUTHORITY="$T/local"
  fi
  ssh-keygen -q -t ed25519 -N '' -f "$T/host"; ssh-keygen -q -t ed25519 -N '' -f "$T/key"
  port=$((20000 + $$ % 10000))
  cat >"$T/sshd_config" <<C
Port $port
ListenAddress 127.0.0.1
HostKey $T/host
AuthorizedKeysFile $T/key.pub
PidFile $T/sshd.pid
StrictModes no
UsePAM no
PasswordAuthentication no
X11Forwarding yes
XAuthLocation $(command -v xauth)
C
  "$(PATH="$PATH:/usr/sbin" command -v sshd)" -f "$T/sshd_config" -E "$T/sshd.log"
  for _ in $(seq 1 50); do [ -f "$T/sshd.pid" ] && break; sleep 0.1; done
  self=(ssh -F none -i "$T/key" -p "$port" -o StrictHostKeyChecking=no -o UserKnownHostsFile=/dev/null -o LogLevel=ERROR 127.0.0.1)
  # HOME on the far side is the guest's own, where sshd's xauth puts the entry, for one connection's time.
  remote="env -u WAYLAND_DISPLAY -u XDG_CURRENT_DESKTOP -u XAUTHORITY XDG_SESSION_TYPE=x11"
  for v in old new; do
    [ $v = old ] && b="$OLD" || b="$NEW"
    "${self[@]}" -Y "$remote $b/bin/displaycaps compositor-facts" >"$T/$v" 2>"$T/$v.err"
  done
  randr_only "$T/old" "$T/new"
  report "a display over SSH" read "$T/old" "$T/new"
  "${self[@]}" -Y "$remote XAUTHORITY=/dev/null $NEW/bin/displaycaps compositor-facts" >"$T/new" 2>&1
  reached "$T/new" && { echo "FAIL over SSH without the cookie: read"; fail=1; } || echo "ok   over SSH without the cookie: refused"
  # An untrusted client (ssh -X) isn't offered RandR.
  "${self[@]}" -X "$remote $NEW/bin/displaycaps compositor-facts" >"$T/new" 2>&1; r=$?
  ! grep -q panicked "$T/new" && [ $r -lt 128 ] && echo "ok   over SSH, untrusted: rc $r, $(reached "$T/new" && echo read || grep -o '"detail": *"[^"]*"' "$T/new" | tail -n 1)" || { echo "FAIL over SSH, untrusted: rc $r $(head -c 300 "$T/new")"; fail=1; }
  [ $fail = 0 ] || tail -n 5 "$T/sshd.log"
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
  # snapd copies the file to where a snap may read it only if it's in /tmp (migrateXauthority).
  mine="$(mktemp /tmp/gate-x11.XXXXXX)"; entry "$mine" ":$n"
  export DISPLAY=":$n" XAUTHORITY="$mine"
  # The control: a file that snapd leaves alone and its X11 profile doesn't allow.
  kept="$XDG_RUNTIME_DIR/gate-x11.auth"; entry "$kept" ":$n"
  facts "$T/old-kept" XAUTHORITY="$kept" "$NEW/bin/displaycaps"; facts "$T/new-kept" XAUTHORITY="$kept" displaycaps-probe
  if reached "$T/old-kept" && ! reached "$T/new-kept"; then echo "ok   control: a cookie file the snap may not read is refused, the host reads it"
  else echo "FAIL control: a cookie file the snap may not read"; fail=1; fi
  facts "$T/old" "$NEW/bin/displaycaps"; facts "$T/new" displaycaps-probe
  randr_only "$T/old" "$T/new"
  report "strict snap on X11, against the host" read "$T/old" "$T/new"
  no_cookie_in_output; rm -f "$mine" "$kept"
  ;;
*) sed -n '4,22p' "$0"; exit 2 ;;
esac
[ $fail = 0 ] && echo "gate-x11 $part: PASS" || { echo "gate-x11 $part: FAIL"; exit 1; }
