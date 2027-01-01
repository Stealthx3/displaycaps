# DisplayCaps — Roadmap to Linux 1.0

Public task list for the nine gated phases. The full design lives in the development plan (kept
outside git); this file only tracks progress. Each phase ends at a gate that the maintainer reviews before the
next phase starts. Ticks land in the same commit as the work.

Open items (not phase tasks):

- The HTPC is out of scope (lab-simulated tests only). Gates that name it (2.7 TV and receiver, 4.3 HTPC 4K fallbacks) need a simulated equivalent, agreed at those gates.

- Plan the combined library: name, repo, API shape, and what it adds beyond the two.
- Decide whether DisplayCaps' video EDID additions are back-ported to AudioCaps in a later release.
- Find an HDMI 2.1 FRL test sink, or accept fixture-only FRL coverage.
- Later chore: move the retired `scripts/progress.mjs` and `scripts/phone-alerts.mjs` copies to the icesuite CLI (`icesuite progress`, `icesuite alert`), as `icesuite audit` suggests.
- Before 1.2 is released:
  - The hardware checklist in `docs/WINDOWS-GATE.md` is run and what it finds is fixed.
  - CI uses icesuite-devkit's first release with `pii archive` instead of the pinned commit (`.github/workflows/ci.yml`, job `release-files`).
- At the start of 1.3:
  - Bring the 30 shared crates in `Cargo.lock` that differ from IceCaps' (`icesuite locks`) to IceCaps' versions, with a full test run in the lab.
  - In the same change: zbus and zbus_macros 6.12.0, zbus_utils 6.3.0, for RUSTSEC-2026-0752 (a D-Bus service can deadlock). DisplayCaps offers no service, so no released version is affected, but `cargo deny` fails until then.
- For 1.3, found in InputCaps and AudioCaps and then here (read from the code on 2026-12-31, not reproduced; none of them ends the app's process):
  - **A panic in a probe is lost.** In `watch.rs` it ends the watch's thread: no more updates, and neither `dc_watch_trigger` nor anything else tells the app. Wanted, the same in the three libraries (the coordinating session's ruling, the maintainer may still change it): the watch goes on, keeps its last snapshot, sends an update with the affected part unavailable and the reason `internal`, and tries again at the next change; if it can't go on, it ends with an error the app sees. `UnknownReason` has no `internal` yet: a schema addition.
    - Names and meaning as in InputCaps (commit `a60100a9`): a failed look gives the old contents with every layer in scope `unknown` (`internal`), `system_changed` true, and isn't published as the context's latest snapshot. A watch that can't go on sends the same with `watch_ended`, the reason in words, in its last `SnapshotDiff`; the field is absent otherwise, counts in `is_empty`, and is added to the schema, the header's text and `docs/consumers.md`. `displaycaps watch` then ends with an error that says so (today: "events before the timeout").
    - **On Linux in dispatch mode the app's own event loop then runs without a pause**, until it frees the watch: the library's event thread ends with the watch and closes the pipe's write end, so `dc_watch_fd` stays ready (`POLLHUP`) with nothing to deliver. Keep the write end open for as long as the `DcWatch` lives. Not in thread mode, and not on Windows (an event, which closing doesn't signal). InputCaps' own loop, `recv_timeout` on a closed channel, isn't here: the event thread blocks in `recv` and ends when the channel closes.
    - The Windows window thread: when it ends, the watch doesn't spin (it holds a sender of its own, so its channel never closes), but it hears no display changes any more and doesn't say so; `watch_ended` is for that. Its loop ignores a failed `MsgWaitForMultipleObjectsEx`, which would return at once every time: treat it as the end of the source.
    - The same for a context's probe thread (`runtime.rs`): after one panic every later `dc_probe` of that context answers only "timeout".
    - The same for the watch's event sources: a source that ends, by a panic or an error, leaves the watch without that kind of event.
    - The decode reader: a panic leaves its read marked as pending (`PENDING`), so later decode checks time out, and with `"deadline_ms": 0` `dc_probe` never returns. CEC and DDC/CI: a panic while the lock is held makes every later read answer "still running".
    - No C function catches a panic, so one on the app's own thread (`dc_snapshot_can_show`, `dc_snapshot_best_mode`, the JSON functions) would abort the app. No way to cause one was found. Catch it at the C boundary and return an error.
  - **Settle time (InputCaps commit `c51f2de7`): not here.** `watch.rs` has no quiet time to wait for: it takes the triggers already queued and probes at once, so a display that keeps dropping out and returning can't hold up the next look. The two loops that empty a queue (`watch.rs`, and the X11 events in `randr.rs`) have no upper limit, but would only go on if triggers arrived faster than they are taken; give both one while the watch is being changed.
  - **Calls that never return.** The compositor reader leaves one thread per probe behind (an X server that hangs: libxcb has no deadline; or a socket that doesn't accept). At most four, then answer without starting another. Decode shares one thread per plan, but starts one per probe when the plan has changed meanwhile. CEC and DDC/CI already let only one read run. sysfs and KMS are read on the context's own thread: no new threads, but requests queue up, and those whose caller has stopped waiting are still run; skip them. `dc_watch_free` waits for such a read, although its comment says the deadlines bound it.
  - **Groups inside a Flatpak.** `access.rs` counts group 65534 as a match, though every unmapped group shows as 65534 there. Effect: a refused open can get the wrong reason (`not_granted` or `permission_denied`); nothing more is opened. Used for DRM nodes, VA-API, DDC/CI and the Wayland socket.

## Phase 1 — Scaffold and copied foundation (about 2 weeks)

- [x] **1.1** Adopt the shared standards: repo layout, progress page, phone alerts, VM lab, usage plan, journal
- [x] **1.2** Cargo workspace with seven crates (model, parse, link, backends, rules, ffi, cli), pinned toolchain, rustfmt/clippy, SPDX headers, `deny.toml`
- [x] **1.3** Copy AudioCaps v1.0.0's generic code with provenance headers, renamed for DisplayCaps, with its tests
- [x] **1.4** Data model: display endpoints, presentation paths, layers, link state, path reports, findings; JSON schema v1
- [x] **1.5** Capture tool `displaycaps capture`: passive, read-only, EDID serials zeroed
- [x] **1.6** Captures: lab VMs (virtio-gpu with KWin, GNOME and Sway), workstation (HTPC skipped: lab-simulated tests only)
- [x] **1.7** EDID corpus and the lab oracle harness (edid-decode, di-edid-decode)
- [x] **1.8** Gate: copied code passes its tests; sink-key parity with AudioCaps; fmt, clippy, tests and cargo-deny clean; history clean

## Phase 2 — EDID video parser and sink (about 4 weeks)

- [x] **2.1** Timings: detailed, standard and established timings, range limits, CVT/GTF, VICs, 4:2:0 maps, HDMI VICs
- [x] **2.2** Colour and HDR: video capability, colorimetry, HDR static and dynamic metadata, Dolby Vision, HDR10+
- [x] **2.3** HDMI 2.1: full HDMI Forum VSDB and Sink Capability block, DSC, VRR, ALLM
- [x] **2.4** DisplayID 1.3 and 2.x
- [x] **2.5** Sink record and quirk packs
- [x] **2.6** Differential tests against both oracles over the corpus; fuzz targets for every block parser
- [x] **2.7** Gate: corpus agrees with the oracles or every difference is triaged; the HTPC's TV identified from its existing capture (receiver: HTPC out of scope, see open items); fuzz runs clean

## Phase 3 — sysfs and KMS backend (about 3 weeks)

- [x] **3.1** sysfs DRM reader: connectors, status, cached EDID
- [x] **3.2** Read-only KMS: active mode, max bpc, Colorspace, color format, HDR metadata, Broadcast RGB, VRR, link status
- [x] **3.3** Hotplug and mode-change events
- [x] **3.4** Gate: matches drm_info; strace shows no modeset, DRM master or forced probe

## Phase 4 — Link budget engine (about 2 weeks)

- [x] **4.1** TMDS, FRL, DP and DSC budget maths with table-driven tests
- [x] **4.2** Inferred link state: chroma, bit depth, headroom, adapters and docks
- [x] **4.3** Gate: HTPC 4K fallbacks explained, with FRL off and on (simulated: the HTPC TV's EDID, plus an FRL variant, on amdgpu)

## Phase 5 — Compositors and X11 (about 4 weeks)

- [x] **5.1** Wayland core outputs and color-management-v1 output image descriptions
- [x] **5.2** wlr-output-management and KDE output device
- [x] **5.3** Mutter DisplayConfig over D-Bus
- [x] **5.4** X11 RandR fallback
- [x] **5.5** Gate: matches KWin, GNOME and Sway settings in the lab (also Plasma on Xorg; HDR, VRR and RGB-range switches by unit tests only: the virtual display has none)

## Phase 6 — Decode layer, opt-in (about 2 weeks)

- [x] **6.1** VA-API profiles, loaded lazily
- [x] **6.2** Vulkan Video profiles, loaded lazily
- [x] **6.3** Gate: matches vainfo and vulkaninfo; sandbox driver gap flagged

## Phase 7 — Path reports and rules (about 3 weeks)

- [x] **7.1** Effective sets per presentation path
- [x] **7.2** Path reports, content queries and best-mode recommendations
- [x] **7.3** Declarative starter rule pack
- [x] **7.4** Gate: each starter rule fires only when it should

## Phase 8 — DDC/CI and CEC reads (about 1 week)

- [x] **8.1** DDC/CI VCP reads, never writes (opt-in; on the proprietary NVIDIA driver the bus is found by EDID)
- [x] **8.2** CEC reads (opt-in)
- [x] **8.3** Gate: opt-ins run only when the app asks (simulated monitor, vivid CEC in the lab, the workstation's monitors against ddcutil)

## Phase 9 — C ABI, docs, packaging (about 2 weeks)

- [x] **9.1** C ABI with cbindgen header (`dc_` prefix), events by callback or pollable fd (plus content queries)
- [x] **9.2** Consumer docs: C, C++, Python, .NET, mpv mapping, SDL3 mapping
- [x] **9.3** Flatpak and Snap permission templates
- [x] **9.4** Gate: doc examples pass; sandbox release gate passes (Flatpak on GNOME, Plasma and Sway; strict snap on Ubuntu)

## Phase 10 — Windows (WS4, release 1.2)

- [x] **10.1** Builds on Windows: Linux readers behind `cfg(target_os = "linux")`, schema 1.2.0 enum values, static runtime, a Windows CI job and package
- [x] **10.2** Passive reader for `displaycaps windows-facts`: DXGI, display paths, Advanced Color, monitor EDIDs
- [x] **10.3** Endpoints in snapshots: sink chain, host hardware, driver and link layers; Windows presentation paths
- [x] **10.4** Mode lists and VRR from the EDID
- [x] **10.5** Watch on display and device changes
- [x] **10.6** Capture with redaction; Windows fixtures that replay on every OS
- [x] **10.7** Decode through DXVA (opt-in)
- [x] **10.8** Gate: the Windows guest matches Windows' own display settings; a hardware checklist for HDR and multi-monitor
