#!/usr/bin/env bash
# SPDX-License-Identifier: LGPL-2.1-or-later
# x11-first-use.sh — DisplayCaps never enters libXau, so it can't crash an app there.
#
# libXau keeps the path of .Xauthority in a static buffer without a lock. Two threads that open their
# first X11 connection at once (ours, or ours and the app's) free and write it together. This runs
#   1. one probe and one watch with libXau replaced by a stub that ends the process when it's asked,
#   2. RUNS processes of 8 probing threads, first use, and
#   3. RUNS processes of the same with a thread of the app that connects to X11 at the same time,
# the last two with glibc's per-thread cache off, which makes the damage show more often (before the
# fix about 3 % of the processes of step 2 died).
#   scripts/x11-first-use.sh [LIBDIR]     # holds libdisplaycaps.so; default target/debug
# Needs cc, Xvfb and libxcb's headers. In the lab: scripts/lab.sh run 'bash scripts/x11-first-use.sh'
set -uo pipefail
cd "$(dirname "$0")/.."
lib="$(cd "${1:-target/debug}" && pwd)"; runs="${RUNS:-400}"
T="$(mktemp -d)"; x=; trap '[ -n "$x" ] && kill "$x"; rm -rf "$T"' EXIT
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
# The stub works: an app's own connect does ask libXau.
env LD_PRELOAD="$T/no-libxau.so" "$T/first-use" 1 1 2>/dev/null
[ $? = 99 ] && echo "the stub catches a plain xcb_connect: ok" || { echo "the stub catches a plain xcb_connect: FAIL"; fail=1; }

many() { # label, app thread, threads
  local i; : >"$T/rc"
  for ((i = 0; i < runs; i++)); do
    (GLIBC_TUNABLES=glibc.malloc.tcache_count=0 timeout 60 "$T/first-use" "$3" "$2"; echo $? >>"$T/rc") 2>/dev/null
  done
  echo "$1: $(sort -n "$T/rc" | uniq -c | awk '{printf "%s runs rc %s; ", $1, $2}')"
  [ "$(grep -cvx 0 "$T/rc")" = 0 ] && [ "$(wc -l <"$T/rc")" = "$runs" ] || fail=1
}
for t in ${THREADS:-8}; do
  many "$t threads" 0 "$t" 2>/dev/null
  many "$t threads and the app's own connect" 1 "$t" 2>/dev/null
done
[ $fail = 0 ] && echo "x11-first-use: PASS" || { echo "x11-first-use: FAIL"; exit 1; }
