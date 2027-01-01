#!/usr/bin/env bash
# SPDX-License-Identifier: LGPL-2.1-or-later
# x11-first-use.sh — DisplayCaps never enters libXau, so it can't crash an app there.
#
# libXau keeps the path of .Xauthority in a static buffer without a lock. Two threads that open their
# first X11 connection at once (ours, or ours and the app's) free and write it together. Two kinds of
# check:
#   - certain: libXau is replaced by a stub that ends the process when DisplayCaps gets there, in a
#     probe, in a watch and next to a thread of the app that connects by itself; and a server that
#     wants a cookie is still reached;
#   - by chance, as it happened: RUNS processes of 8 threads in their first probe, without and with
#     the app's thread, with glibc's per-thread cache off, which makes the damage show more often.
#     Of 1000 processes on CI's machines 11 and 13 died before the fix, 6 next to the app's thread
#     and 3 with one thread and the app's.
#   scripts/x11-first-use.sh [LIBDIR]     # holds libdisplaycaps.so; default target/debug
# Needs cc, Xvfb and libxcb's headers. In the lab: scripts/lab.sh run 'bash scripts/x11-first-use.sh'
set -uo pipefail
cd "$(dirname "$0")/.."
lib="$(cd "${1:-target/debug}" && pwd)"; runs="${RUNS:-1000}"
T="$(mktemp -d)"; x=; trap '[ -n "$x" ] && kill $x; rm -rf "$T"' EXIT
[ -e "$lib/libdisplaycaps.so.1" ] || ln -s libdisplaycaps.so "$lib/libdisplaycaps.so.1"
cc -std=gnu11 -Wall -Werror -O1 -Iinclude tests/x11/first-use.c -o "$T/first-use" -L"$lib" -ldisplaycaps -lxcb -lpthread || exit 2
cc -std=gnu11 -Wall -Werror -shared -fPIC tests/x11/no-libxau.c -o "$T/no-libxau.so" || exit 2

mkfifo "$T/display"
# -noreset: without it the server starts over, and drops everyone, when the last client leaves.
Xvfb -displayfd 3 -screen 0 1280x720x24 -nolisten tcp -noreset 3>"$T/display" 2>/dev/null & x=$!
read -r n <"$T/display" || { echo "Xvfb did not start"; exit 2; }
# No XAUTHORITY: with it set libXau returns it and touches no buffer.
unset XAUTHORITY WAYLAND_DISPLAY
mkdir "$T/home"
export HOME="$T/home" DISPLAY=":$n" XDG_SESSION_TYPE=x11 LD_LIBRARY_PATH="$lib"
ulimit -c 0

fail=0
once() { # label, then the command: exit 0 expected
  local label="$1"; shift
  if "$@" 2>"$T/err"; then echo "$label: ok"; else echo "$label: FAIL (rc $?) $(head -n 3 "$T/err")"; fail=1; fi
}
once "a probe stays out of libXau" env LD_PRELOAD="$T/no-libxau.so" "$T/first-use" 1 0
once "a watch stays out of libXau" env LD_PRELOAD="$T/no-libxau.so" "$T/first-use" 1 0 watch
once "next to the app's own connect only the app enters libXau" \
  env LIBXAU_ONE_THREAD=1 LD_PRELOAD="$T/no-libxau.so" "$T/first-use" 8 1
# The stub works: an app's own connect does ask libXau.
env LD_PRELOAD="$T/no-libxau.so" "$T/first-use" 1 1 2>/dev/null
[ $? = 99 ] && echo "the stub catches a plain xcb_connect: ok" || { echo "the stub catches a plain xcb_connect: FAIL"; fail=1; }

# A server that wants a cookie: the right one lets DisplayCaps in, with NUL and other odd bytes in it;
# a wrong one or none doesn't, and the cookie is in nothing DisplayCaps prints.
cookie='\x00\xfe\x01\x00secretcookie'; hex=00fe0100736563726574636f6f6b6965
auth() { # cookie, for this host and any display
  local h; h="$(uname -n)"
  printf '\x01\x00'; printf "\\x00\\x$(printf %02x ${#h})"; printf '%s\x00\x00\x00\x12MIT-MAGIC-COOKIE-1\x00\x10' "$h"; printf "$1"
}
auth "$cookie" >"$T/server"; mkfifo "$T/locked"
Xvfb -displayfd 3 -screen 0 1280x720x24 -nolisten tcp -noreset -auth "$T/server" 3>"$T/locked" 2>/dev/null & x="$x $!"
read -r locked <"$T/locked" || { echo "Xvfb with a cookie did not start"; exit 2; }
try() { DISPLAY=":$locked" LD_PRELOAD="$T/no-libxau.so" "$T/first-use" 1 0 print >"$T/out" 2>&1; }
try; [ $? = 3 ] && echo "no cookie: refused, ok" || { echo "no cookie: FAIL"; fail=1; }
auth 'wrong cookie 16b' >"$HOME/.Xauthority"
try; [ $? = 3 ] && echo "a wrong cookie: refused, ok" || { echo "a wrong cookie: FAIL"; fail=1; }
cp "$T/server" "$HOME/.Xauthority"
try; r=$?
[ $r = 0 ] && echo "the right cookie: ok" || { echo "the right cookie: FAIL (rc $r)"; fail=1; }
grep -qaiE "secretcookie|$hex" "$T/out" && { echo "the cookie is in the output: FAIL"; fail=1; } || echo "the cookie is not in the output: ok"
rm "$HOME/.Xauthority"

# A server without RandR: DisplayCaps says so, and neither panics nor ends the app.
mkfifo "$T/plain"
Xvfb -displayfd 3 -screen 0 1280x720x24 -nolisten tcp -noreset -extension RANDR 3>"$T/plain" 2>/dev/null & x="$x $!"
read -r plain <"$T/plain" || { echo "Xvfb without RandR did not start"; exit 2; }
DISPLAY=":$plain" "$T/first-use" 1 0 print >"$T/out" 2>&1; r=$?
[ $r = 3 ] && ! grep -q panicked "$T/out" && echo "a server without RandR: ok" || { echo "a server without RandR: FAIL (rc $r) $(grep -m 1 panicked "$T/out")"; fail=1; }
DISPLAY=":$plain" "$T/first-use" 1 0 watch >"$T/out" 2>&1; r=$?
[ $r = 0 ] && ! grep -q panicked "$T/out" && echo "a watch of it: ok" || { echo "a watch of it: FAIL (rc $r) $(grep -m 1 panicked "$T/out")"; fail=1; }

many() { # label, app thread, threads
  local i; : >"$T/rc"
  for ((i = 0; i < runs; i++)); do # the app's delay sweeps 0 to 5 ms: a probe connects somewhere in there
    (APP_DELAY_US=$((i % 50 * 100)) GLIBC_TUNABLES=glibc.malloc.tcache_count=0 timeout 60 "$T/first-use" "$3" "$2"; echo $? >>"$T/rc") 2>/dev/null
  done
  echo "$1: $(sort -n "$T/rc" | uniq -c | awk '{printf "%s runs rc %s; ", $1, $2}')"
  [ "$(grep -cvx 0 "$T/rc")" = 0 ] && [ "$(wc -l <"$T/rc")" = "$runs" ] || fail=1
}
many "8 threads" 0 8 2>/dev/null
many "8 threads and the app's own connect" 1 8 2>/dev/null
many "1 thread and the app's own connect" 1 1 2>/dev/null
[ $fail = 0 ] && echo "x11-first-use: PASS" || { echo "x11-first-use: FAIL"; exit 1; }
