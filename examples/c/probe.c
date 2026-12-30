/* SPDX-License-Identifier: LGPL-2.1-or-later */
/* Adapted from AudioCaps v1.0.0 (commit 24ef6cd) examples/c/probe.c: display queries instead of
 * audio ones.
 * DisplayCaps from C: probe, ask "can it show this film?" and "which mode?", watch with a
 * pollable fd.
 * Build: cc -Iinclude examples/c/probe.c -Ltarget/release -ldisplaycaps -o probe-c
 * Run:   LD_LIBRARY_PATH=target/release ./probe-c [fixture-dir]   (no argument: the live system)
 * Windows (MSVC): cl /Iinclude examples\c\probe.c /link lib\displaycaps.lib, with displaycaps.dll next
 * to the program. There the watch fd is an event handle. */
#ifdef _WIN32
#include <stdint.h>
#include <windows.h>
#else
#include <poll.h>
#endif
#include <stdio.h>
#include <string.h>

#include "displaycaps.h"

/* NULL first: the endpoint's preferred path. */
static const char *PATHS[] = {NULL, "wayland_color_managed", "wayland", "x11", "direct_kms"};
static const char *FILM = "{\"codec\":\"hevc\",\"bit_depth\":10,\"width\":3840,\"height\":2160,"
                          "\"frame_rate_millihz\":23976,\"hdr\":\"hdr10\"}";

static void on_update(void *user, const dc_snapshot *snap, const char *diff_json) {
    (void)user;
    printf("watch generation %llu endpoints %zu diff_bytes %zu\n",
           (unsigned long long)dc_snapshot_generation(snap), dc_snapshot_endpoint_count(snap),
           strlen(diff_json));
}

int main(int argc, char **argv) {
    printf("abi %u\nschema %s\n", dc_abi_version(), dc_schema_version());
    dc_context *ctx = argc > 1 ? dc_context_new_fixture(argv[1]) : dc_context_new();
    if (!ctx) {
        fprintf(stderr, "context: %s\n", dc_last_error());
        return 1;
    }
    /* NULL scope: everything. deadline_ms 0: wait for every backend (deterministic output). */
    dc_snapshot *snap = dc_probe(ctx, NULL, "{\"deadline_ms\":0}");
    if (!snap) {
        fprintf(stderr, "probe: %s\n", dc_last_error());
        dc_context_free(ctx);
        return 1;
    }
    size_t n = dc_snapshot_endpoint_count(snap);
    printf("generation %llu\nendpoints %zu\n", (unsigned long long)dc_snapshot_generation(snap), n);
    for (size_t i = 0; i < n; i++) {
        const char *id = dc_snapshot_endpoint_id(snap, i);
        for (size_t p = 0; p < sizeof PATHS / sizeof *PATHS; p++) {
            char *answer = dc_snapshot_can_show(snap, id, PATHS[p], FILM);
            printf("%s can_show %s %s\n", id, PATHS[p] ? PATHS[p] : "preferred",
                   answer ? answer : dc_last_error());
            dc_string_free(answer);
        }
        char *mode = dc_snapshot_best_mode(snap, id, NULL, FILM);
        printf("%s best_mode %s\n", id, mode ? mode : dc_last_error());
        dc_string_free(mode);
    }
    char *findings = dc_snapshot_findings_json(snap);
    printf("findings_bytes %zu\n", findings ? strlen(findings) : 0);
    dc_string_free(findings);
    dc_snapshot_free(snap);

    /* Watch in dispatch mode: poll the fd from your own loop, then dispatch on your thread. */
    dc_watch *w = dc_watch_new(ctx, NULL, "{\"deadline_ms\":0}", DC_WATCH_DISPATCH, on_update, NULL);
    if (!w) {
        fprintf(stderr, "watch: %s\n", dc_last_error());
        dc_context_free(ctx);
        return 1;
    }
#ifdef _WIN32
    /* An auto-reset event handle, cast to int. */
    HANDLE h = (HANDLE)(intptr_t)dc_watch_fd(w);
    if (WaitForSingleObject(h, 10000) == WAIT_OBJECT_0)
        dc_watch_dispatch(w);
#else
    struct pollfd pfd = {.fd = dc_watch_fd(w), .events = POLLIN};
    if (poll(&pfd, 1, 10000) > 0)
        dc_watch_dispatch(w);
#endif
    dc_watch_free(w);
    dc_context_free(ctx);
    return 0;
}
