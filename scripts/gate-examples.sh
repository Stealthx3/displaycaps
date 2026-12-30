#!/usr/bin/env bash
# SPDX-License-Identifier: LGPL-2.1-or-later
# Adapted from AudioCaps v1.0.0 (commit 24ef6cd) scripts/gate-examples.sh: DisplayCaps library,
# fixtures and queries.
# Phase 9 gate: the consumer examples (C, C++, Python, .NET) build against the generated header and
# the shared library, run on fixtures, and print identical output. Also checks the header is current,
# the soname and the exported symbols. Run in the build VM: scripts/lab.sh run 'bash scripts/gate-examples.sh'
set -euo pipefail
cd "$(dirname "$0")/.."
. ~/.cargo/env 2>/dev/null || true
out="target/examples-gate"; rm -rf "$out"; mkdir -p "$out"
fail=0; say() { printf '%-48s %s\n' "$1" "$2"; }

# Every tool the gate needs must be there: a missing one is a failure, never a skipped check
# (scripts/provision.sh installs them all).
missing=""
for t in cc c++ python3 readelf nm mcs mono valgrind; do command -v "$t" >/dev/null || missing="$missing $t"; done
if [ -n "$missing" ]; then say "tools" "FAIL (not installed:$missing)"; echo "examples gate: FAIL"; exit 1; fi
say "tools" ok

cargo build --release -q -p displaycaps-ffi
lib=target/release/libdisplaycaps.so
soname="$(readelf -d "$lib" | sed -n 's/.*SONAME.*\[\(.*\)\]/\1/p')"
[ "$soname" = libdisplaycaps.so.1 ] && say "soname" "ok ($soname)" || { say soname "FAIL ($soname)"; fail=1; }
ln -sf libdisplaycaps.so "target/release/libdisplaycaps.so.1"

# A library that links displaycaps-ffi into its own cdylib with default-features = false must not
# get our soname (refinement C-01: Cargo passes rustc-cdylib-link-arg on to dependents).
consumer="$out/soname-consumer"; mkdir -p "$consumer/src"
cat > "$consumer/Cargo.toml" <<TOML
[package]
name = "soname-consumer"
version = "0.0.0"
edition = "2024"
publish = false
[lib]
crate-type = ["cdylib"]
[dependencies]
displaycaps-ffi = { path = "$PWD/crates/displaycaps-ffi", default-features = false }
[workspace]
TOML
echo 'pub use displaycaps::dc_abi_version;' > "$consumer/src/lib.rs"
cp Cargo.lock "$consumer/"
if cargo build -q --offline --release --manifest-path "$consumer/Cargo.toml" --target-dir "$out/soname-target"; then
  c_soname="$(readelf -d "$out/soname-target/release/libsoname_consumer.so" | sed -n 's/.*SONAME.*\[\(.*\)\]/\1/p')"
  [ -z "$c_soname" ] && say "soname off without the feature" ok || { say "soname off without the feature" "FAIL ($c_soname)"; fail=1; }
else
  say "soname off without the feature" "FAIL (consumer build)"; fail=1
fi
if bash scripts/gen-header.sh --check >/dev/null; then say "header current" ok; else say "header current" FAIL; fail=1; fi

# Only dc_* symbols are exported.
extra="$(nm -D --defined-only "$lib" | awk '$2 ~ /^[A-Z]$/ && $2 != "U" {print $3}' | grep -v '^dc_' || true)"
[ -z "$extra" ] && say "exports dc_* only" ok || { say "exports dc_* only" "FAIL: $(echo $extra | head -c 200)"; fail=1; }

cc -std=c11 -Wall -Wextra -Werror -Iinclude examples/c/probe.c -Ltarget/release -ldisplaycaps -o "$out/probe-c"
c++ -std=c++17 -Wall -Wextra -Werror -Iinclude examples/cpp/probe.cpp -Ltarget/release -ldisplaycaps -o "$out/probe-cpp"
# The header must also compile on its own as strict C99 and as C++11.
echo '#include "displaycaps.h"' | cc -std=c99 -pedantic -Werror -Iinclude -x c -c - -o /dev/null
echo '#include "displaycaps.h"' | c++ -std=c++11 -pedantic -Werror -Iinclude -x c++ -c - -o /dev/null
say "C and C++ build (-Werror, header c99/c++11)" ok
mcs -nologo -out:"$out/probe-cs.exe" examples/dotnet/Probe.cs

export LD_LIBRARY_PATH="$PWD/target/release"
for fx in workstation lab-gnome lab-plasma lab-plasma-x11 lab-sway; do
  dir="tests/fixtures/$fx"
  "$out/probe-c" "$dir" > "$out/$fx.c.txt"
  "$out/probe-cpp" "$dir" > "$out/$fx.cpp.txt"
  DISPLAYCAPS_LIB="$lib" python3 examples/python/probe.py "$dir" > "$out/$fx.py.txt"
  mono "$out/probe-cs.exe" "$dir" > "$out/$fx.cs.txt"
  langs="c cpp py cs"
  lines="$(wc -l < "$out/$fx.c.txt")"
  grep -q '^watch generation 2 ' "$out/$fx.c.txt" || { say "$fx: watch event" FAIL; fail=1; }
  # The workstation has HDR monitors: a 4K HDR10 film gets an answer and a recommendation.
  if [ "$fx" = workstation ]; then
    grep -qE '^card1-DP-2 can_show preferred \{"path":"[a-z_]+","answer":"(yes|no|unknown)"' "$out/$fx.c.txt" \
      || { say "$fx: can_show answer" FAIL; fail=1; }
    grep -qE '^card1-DP-2 best_mode \{.*"mode":' "$out/$fx.c.txt" || { say "$fx: best_mode" FAIL; fail=1; }
  fi
  for l in $langs; do
    if cmp -s "$out/$fx.c.txt" "$out/$fx.$l.txt"; then :; else
      say "$fx: $l vs c" FAIL; diff "$out/$fx.c.txt" "$out/$fx.$l.txt" | head -10; fail=1
    fi
  done
  say "$fx ($lines lines)" "identical: $langs"
done

# Errors come back through dc_last_error, not crashes.
cat > "$out/errors.c" <<'C'
#include <stdio.h>
#include <string.h>
#include "displaycaps.h"
int main(void) {
    int bad = 0;
    const char *film = "{\"width\":3840,\"height\":2160,\"frame_rate_millihz\":24000}";
    if (dc_context_new_fixture("/nonexistent") || !*dc_last_error()) bad |= 1;
    dc_context *c = dc_context_new_fixture("tests/fixtures/workstation");
    if (dc_probe(c, "{\"layers\":\"some\"}", NULL) || !strstr(dc_last_error(), "scope")) bad |= 2;
    if (dc_probe(c, NULL, "{\"nope\":1}") || !strstr(dc_last_error(), "options")) bad |= 4;
    dc_snapshot *s = dc_probe(c, NULL, "{\"deadline_ms\":0}");
    if (dc_snapshot_can_show(s, "card1-DP-2", "warp_drive", film) || !strstr(dc_last_error(), "path")) bad |= 8;
    if (dc_snapshot_can_show(s, "nope", NULL, film) || !strstr(dc_last_error(), "nope")) bad |= 16;
    if (dc_snapshot_best_mode(s, "card1-DP-2", NULL, "{not json") || !strstr(dc_last_error(), "content")) bad |= 32;
    if (dc_snapshot_endpoint_id(s, 100000) || dc_snapshot_endpoint_json(s, "nope")) bad |= 64;
    dc_snapshot *s2 = dc_snapshot_clone(s);
    dc_snapshot_free(s);
    char *j = dc_snapshot_json(s2);
    if (!j || !strstr(j, "\"schema_version\"")) bad |= 128;
    dc_string_free(j);
    char *a = dc_snapshot_can_show(s2, "card1-DP-2", NULL, film);
    if (!a || !strstr(a, "\"answer\"")) bad |= 256;
    dc_string_free(a);
    dc_snapshot_free(s2);
    dc_snapshot_free(NULL); dc_string_free(NULL); dc_watch_free(NULL); dc_context_free(NULL);
    dc_context_free(c);
    printf("errors %d\n", bad);
    return bad;
}
C
cc -std=c11 -Wall -Werror -Iinclude "$out/errors.c" -Ltarget/release -ldisplaycaps -o "$out/errors"
valgrind -q --error-exitcode=9 --leak-check=full --show-possibly-lost=no --errors-for-leak-kinds=definite "$out/errors" >/dev/null \
  && say "error paths (valgrind)" ok || { say "error paths (valgrind)" FAIL; fail=1; }
valgrind -q --error-exitcode=9 --leak-check=full --show-possibly-lost=no --errors-for-leak-kinds=definite "$out/probe-c" tests/fixtures/workstation >/dev/null \
  && say "C example (valgrind)" ok || { say "C example (valgrind)" FAIL; fail=1; }
# An idle watch (live system, DRM and environment layers, C thread mode) stays under 10
# wake-ups a second across all its threads (refinement C-23).
cc -std=c11 -Wall -Werror -Iinclude tests/c/watch-idle.c -Ltarget/release -ldisplaycaps -o "$out/watch-idle"
if "$out/watch-idle" > "$out/watch-idle.txt"; then say "idle watch" "ok ($(tail -1 "$out/watch-idle.txt"))"
else say "idle watch" "FAIL ($(tail -1 "$out/watch-idle.txt"))"; cat "$out/watch-idle.txt"; fail=1; fi
[ "$fail" = 0 ] && echo "examples gate: PASS" || { echo "examples gate: FAIL"; exit 1; }
