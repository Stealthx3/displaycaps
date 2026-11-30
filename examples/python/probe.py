#!/usr/bin/env python3
# SPDX-License-Identifier: LGPL-2.1-or-later
# Adapted from AudioCaps v1.0.0 (commit 24ef6cd) examples/python/probe.py: display queries instead
# of audio ones.
"""DisplayCaps from Python with ctypes (no binding package; bundle libdisplaycaps.so.1 with the app).

Run: DISPLAYCAPS_LIB=target/release/libdisplaycaps.so python3 examples/python/probe.py [fixture-dir]
"""
import ctypes as C
import json
import os
import select
import sys

lib = C.CDLL(os.environ.get("DISPLAYCAPS_LIB", "libdisplaycaps.so.1"))
lib.dc_abi_version.restype = C.c_uint32
lib.dc_schema_version.restype = C.c_char_p
lib.dc_last_error.restype = C.c_char_p
lib.dc_context_new.restype = C.c_void_p
lib.dc_context_new_fixture.restype = C.c_void_p
lib.dc_context_new_fixture.argtypes = [C.c_char_p]
lib.dc_context_free.argtypes = [C.c_void_p]
lib.dc_probe.restype = C.c_void_p
lib.dc_probe.argtypes = [C.c_void_p, C.c_char_p, C.c_char_p]
lib.dc_snapshot_free.argtypes = [C.c_void_p]
lib.dc_snapshot_generation.restype = C.c_uint64
lib.dc_snapshot_generation.argtypes = [C.c_void_p]
lib.dc_snapshot_endpoint_count.restype = C.c_size_t
lib.dc_snapshot_endpoint_count.argtypes = [C.c_void_p]
lib.dc_snapshot_endpoint_id.restype = C.c_char_p
lib.dc_snapshot_endpoint_id.argtypes = [C.c_void_p, C.c_size_t]
# Owned strings come back as c_void_p so they can be freed with dc_string_free.
for f in ("dc_snapshot_json", "dc_snapshot_findings_json"):
    getattr(lib, f).restype = C.c_void_p
    getattr(lib, f).argtypes = [C.c_void_p]
for f in ("dc_snapshot_can_show", "dc_snapshot_best_mode"):
    getattr(lib, f).restype = C.c_void_p
    getattr(lib, f).argtypes = [C.c_void_p, C.c_char_p, C.c_char_p, C.c_char_p]
lib.dc_string_free.argtypes = [C.c_void_p]
CALLBACK = C.CFUNCTYPE(None, C.c_void_p, C.c_void_p, C.c_char_p)
lib.dc_watch_new.restype = C.c_void_p
lib.dc_watch_new.argtypes = [C.c_void_p, C.c_char_p, C.c_char_p, C.c_uint32, CALLBACK, C.c_void_p]
lib.dc_watch_fd.argtypes = [C.c_void_p]
lib.dc_watch_dispatch.argtypes = [C.c_void_p]
lib.dc_watch_free.argtypes = [C.c_void_p]
DC_WATCH_DISPATCH = 0


def take(ptr):
    """Copies an owned string and frees it; on NULL, the library's error message."""
    if not ptr:
        return lib.dc_last_error().decode()
    try:
        return C.string_at(ptr).decode()
    finally:
        lib.dc_string_free(ptr)


def check(handle, what):
    if not handle:
        raise RuntimeError(f"{what}: {lib.dc_last_error().decode()}")
    return handle


# None first: the endpoint's preferred path.
PATHS = [None, "wayland_color_managed", "wayland", "x11", "direct_kms"]
FILM = json.dumps({"codec": "hevc", "bit_depth": 10, "width": 3840, "height": 2160,
                   "frame_rate_millihz": 23976, "hdr": "hdr10"}).encode()
OPTIONS = json.dumps({"deadline_ms": 0}).encode()


def main():
    sys.stdout.reconfigure(encoding="utf-8")
    print(f"abi {lib.dc_abi_version()}\nschema {lib.dc_schema_version().decode()}")
    ctx = check(lib.dc_context_new_fixture(sys.argv[1].encode()) if len(sys.argv) > 1
                else lib.dc_context_new(), "context")
    snap = check(lib.dc_probe(ctx, None, OPTIONS), "probe")
    n = lib.dc_snapshot_endpoint_count(snap)
    print(f"generation {lib.dc_snapshot_generation(snap)}\nendpoints {n}")
    for i in range(n):
        eid = lib.dc_snapshot_endpoint_id(snap, i)
        for path in PATHS:
            answer = take(lib.dc_snapshot_can_show(snap, eid, path and path.encode(), FILM))
            print(f"{eid.decode()} can_show {path or 'preferred'} {answer}")
        print(f"{eid.decode()} best_mode {take(lib.dc_snapshot_best_mode(snap, eid, None, FILM))}")
    findings = take(lib.dc_snapshot_findings_json(snap))
    print(f"findings_bytes {len(findings.encode())}")
    lib.dc_snapshot_free(snap)

    @CALLBACK
    def on_update(_user, s, diff):
        print(f"watch generation {lib.dc_snapshot_generation(s)} "
              f"endpoints {lib.dc_snapshot_endpoint_count(s)} diff_bytes {len(diff)}")

    w = check(lib.dc_watch_new(ctx, None, OPTIONS, DC_WATCH_DISPATCH, on_update, None), "watch")
    if select.select([lib.dc_watch_fd(w)], [], [], 10)[0]:
        lib.dc_watch_dispatch(w)
    lib.dc_watch_free(w)
    lib.dc_context_free(ctx)


if __name__ == "__main__":
    main()
