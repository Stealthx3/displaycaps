// SPDX-License-Identifier: LGPL-2.1-or-later
// Adapted from AudioCaps v1.0.0 (commit 24ef6cd) examples/cpp/probe.cpp: display queries instead
// of audio ones.
// DisplayCaps from C++: the C API with RAII handles.
// Build: c++ -std=c++17 -Iinclude examples/cpp/probe.cpp -Ltarget/release -ldisplaycaps -o probe-cpp
#include <poll.h>

#include <cstdio>
#include <cstring>
#include <memory>
#include <stdexcept>
#include <string>

#include "displaycaps.h"

namespace dc {
struct ContextFree { void operator()(dc_context *c) const { dc_context_free(c); } };
struct SnapshotFree { void operator()(dc_snapshot *s) const { dc_snapshot_free(s); } };
struct WatchFree { void operator()(dc_watch *w) const { dc_watch_free(w); } };
struct StringFree { void operator()(char *s) const { dc_string_free(s); } };
using Context = std::unique_ptr<dc_context, ContextFree>;
using Snapshot = std::unique_ptr<dc_snapshot, SnapshotFree>;
using Watch = std::unique_ptr<dc_watch, WatchFree>;
using String = std::unique_ptr<char, StringFree>;

template <typename T> T check(T h, const char *what) {
    if (!h) throw std::runtime_error(std::string(what) + ": " + dc_last_error());
    return h;
}
}  // namespace dc

int main(int argc, char **argv) try {
    // nullptr first: the endpoint's preferred path.
    static const char *paths[] = {nullptr, "wayland_color_managed", "wayland", "x11", "direct_kms"};
    static const char *film =
        R"({"codec":"hevc","bit_depth":10,"width":3840,"height":2160,"frame_rate_millihz":23976,"hdr":"hdr10"})";

    std::printf("abi %u\nschema %s\n", dc_abi_version(), dc_schema_version());
    dc::Context ctx = dc::check(dc::Context(argc > 1 ? dc_context_new_fixture(argv[1]) : dc_context_new()), "context");
    {
        dc::Snapshot snap = dc::check(dc::Snapshot(dc_probe(ctx.get(), nullptr, R"({"deadline_ms":0})")), "probe");
        size_t n = dc_snapshot_endpoint_count(snap.get());
        std::printf("generation %llu\nendpoints %zu\n", (unsigned long long)dc_snapshot_generation(snap.get()), n);
        for (size_t i = 0; i < n; i++) {
            const char *id = dc_snapshot_endpoint_id(snap.get(), i);
            for (const char *path : paths) {
                dc::String answer(dc_snapshot_can_show(snap.get(), id, path, film));
                std::printf("%s can_show %s %s\n", id, path ? path : "preferred",
                            answer ? answer.get() : dc_last_error());
            }
            dc::String mode(dc_snapshot_best_mode(snap.get(), id, nullptr, film));
            std::printf("%s best_mode %s\n", id, mode ? mode.get() : dc_last_error());
        }
        dc::String findings(dc_snapshot_findings_json(snap.get()));
        std::printf("findings_bytes %zu\n", findings ? std::strlen(findings.get()) : 0);
    }
    auto on_update = [](void *, const dc_snapshot *s, const char *diff) {
        std::printf("watch generation %llu endpoints %zu diff_bytes %zu\n",
                    (unsigned long long)dc_snapshot_generation(s), dc_snapshot_endpoint_count(s), std::strlen(diff));
    };
    dc::Watch w = dc::check(
        dc::Watch(dc_watch_new(ctx.get(), nullptr, R"({"deadline_ms":0})", DC_WATCH_DISPATCH, on_update, nullptr)),
        "watch");
    pollfd pfd{dc_watch_fd(w.get()), POLLIN, 0};
    if (poll(&pfd, 1, 10000) > 0) dc_watch_dispatch(w.get());
    return 0;
} catch (const std::exception &e) {
    std::fprintf(stderr, "%s\n", e.what());
    return 1;
}
