#!/usr/bin/env bash
# SPDX-License-Identifier: LGPL-2.1-or-later
# x11-sigpipe.sh — an X server that hangs up can't end the app.
#
# libxcb writes without MSG_NOSIGNAL, so a server that is gone sends the process SIGPIPE, which ends
# an app that doesn't handle it. Checks a probe and a watch against a server that closes every
# connection: with the write slowed so that it always meets a closed socket, and RUNS times as it
# comes. Also that an app keeps its handler, its mask and the signals meant for it.
#   scripts/x11-sigpipe.sh [LIBDIR]     # holds libdisplaycaps.so; default target/debug
# Needs cc. In the lab: scripts/lab.sh run 'bash scripts/x11-sigpipe.sh'
set -uo pipefail
cd "$(dirname "$0")/.."
lib="$(cd "${1:-target/debug}" && pwd)"; runs="${RUNS:-300}"
T="$(mktemp -d)"; n=$((40000 + $$ % 10000)); socket="/tmp/.X11-unix/X$n"; s=
trap '[ -n "$s" ] && kill "$s"; rm -rf "$T" "$socket"' EXIT
[ -e "$lib/libdisplaycaps.so.1" ] || ln -s libdisplaycaps.so "$lib/libdisplaycaps.so.1"
cc -std=gnu11 -Wall -Werror -O1 -Iinclude tests/x11/sigpipe.c -o "$T/sigpipe" -L"$lib" -ldisplaycaps -lpthread || exit 2
cc -std=gnu11 -Wall -Werror -shared -fPIC tests/x11/slow-write.c -o "$T/slow-write.so" || exit 2
mkdir -p "$T/home" /tmp/.X11-unix; mkfifo "$T/ready"
export LD_LIBRARY_PATH="$lib"
serve() { # milliseconds before it hangs up
  [ -n "$s" ] && { kill "$s"; wait "$s"; } 2>/dev/null
  rm -f "$socket"
  "$T/sigpipe" server "$socket" "$1" >"$T/ready" & s=$!
  read -r _ <"$T/ready" || { echo "the server did not start"; exit 2; }
}
unset XAUTHORITY WAYLAND_DISPLAY
export HOME="$T/home" DISPLAY=":$n" XDG_SESSION_TYPE=x11
ulimit -c 0

fail=0
serve 5
for mode in probe watch handler blocked; do
  # env: a child whose SIGPIPE is at its default, whatever this shell was started with.
  env --default-signal=PIPE LD_PRELOAD="$T/slow-write.so" timeout 60 "$T/sigpipe" "$mode" 2>"$T/err"; r=$?
  [ $r = 0 ] && echo "$mode: ok" || { echo "$mode: FAIL (rc $r) $(head -n 2 "$T/err")"; fail=1; }
done
serve 0
: >"$T/rc"
for ((i = 0; i < runs; i++)); do
  (env --default-signal=PIPE timeout 60 "$T/sigpipe" probe; echo $? >>"$T/rc") 2>/dev/null
done
echo "as it comes: $(sort -n "$T/rc" | uniq -c | awk '{printf "%s runs rc %s; ", $1, $2}')"
[ "$(grep -cx 0 "$T/rc")" = "$runs" ] || fail=1
[ $fail = 0 ] && echo "x11-sigpipe: PASS" || { echo "x11-sigpipe: FAIL"; exit 1; }
