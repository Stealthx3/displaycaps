<!-- SPDX-License-Identifier: LGPL-2.1-or-later -->
<!-- Adapted from AudioCaps v1.0.0 (commit 24ef6cd) docs/consumers.md: the display API, the mpv
     video mapping and the SDL3 mapping. -->
# Using DisplayCaps from your application

DisplayCaps ships as one shared library, `libdisplaycaps.so.1`, and one C header,
[`include/displaycaps.h`](../include/displaycaps.h). Every language uses the same C API; there are
no per-language binding packages. Bundle the library with your app (in a Flatpak, Snap or AppImage,
or next to your binary) and follow this page.

Working examples, checked by `scripts/gate-examples.sh` to print identical output on five fixtures:

| Language | Example | How it loads the library |
| --- | --- | --- |
| C | [`examples/c/probe.c`](../examples/c/probe.c) | links `-ldisplaycaps` |
| C++ | [`examples/cpp/probe.cpp`](../examples/cpp/probe.cpp) | links `-ldisplaycaps`, RAII via `std::unique_ptr` |
| Python | [`examples/python/probe.py`](../examples/python/probe.py) | `ctypes.CDLL("libdisplaycaps.so.1")` |
| .NET / C# | [`examples/dotnet/Probe.cs`](../examples/dotnet/Probe.cs) | `[DllImport("displaycaps")]` |

## Building the library

```bash
cargo build --release -p displaycaps-ffi
```

This produces `target/release/libdisplaycaps.so` with the soname `libdisplaycaps.so.1`. Install or
bundle it as `libdisplaycaps.so.1`. The soname changes only when the ABI breaks, and
`dc_abi_version()` reports the same number as `DC_ABI_VERSION` in the header; `dc_version()`
(added in 1.1) gives the library's own version, such as `"1.1.0"`. The library is
LGPL-2.1-or-later: linking it dynamically and shipping it unmodified (or with your changes
published) is fine for closed-source apps. Its symbols are `dc_*` only, so it can sit in one
process with AudioCaps (`ac_*`).

A library that links `displaycaps-ffi` into its own shared library (as a bundle of several Caps
libraries does) should depend on it with `default-features = false`. The default `soname` feature
sets `libdisplaycaps.so.1` as the soname, and Cargo passes that link argument on to every cdylib
that links the crate.

## The model in six calls

```c
dc_context  *ctx  = dc_context_new();                         /* the running system */
dc_snapshot *snap = dc_probe(ctx, scope_json, options_json);  /* one read, immutable result */
char *answer = dc_snapshot_can_show(snap, "card1-HDMI-A-1", NULL, film_json);
                                       /* {"answer":"yes"} / "no" with the hop / "unknown" */
char *mode   = dc_snapshot_best_mode(snap, "card1-HDMI-A-1", NULL, film_json);
                                       /* the mode, link format, depth and HDR target to use */
char *json   = dc_snapshot_json(snap);                         /* everything, as schema JSON */
dc_string_free(answer); dc_string_free(mode); dc_string_free(json);
dc_snapshot_free(snap); dc_context_free(ctx);
```

- **Snapshots are immutable.** Queries on a snapshot take no locks and do no I/O, from any thread.
  `dc_snapshot_clone` gives a second handle to the same data.
- **Contexts** hold the probe thread and the generation counter. Each probe returns a snapshot with
  a higher `generation`. Free a context when you're done. Snapshots outlive it.
- **Ownership.** `char *` results are yours: free them with `dc_string_free`. `const char *` results
  are borrowed from the handle they came from (endpoint ids live as long as the snapshot).
- **Errors.** Failing calls return `NULL` (or a negative number). `dc_last_error()` holds the
  message for the calling thread.
- **Fixtures.** `dc_context_new_fixture(dir)` replays a capture (`displaycaps capture` then
  `displaycaps import`), so you can test your app's logic against a user's system without their
  hardware.
- **Recommend, never act.** Nothing in the library sets a mode, a KMS property or a compositor
  setting. `dc_snapshot_best_mode` returns what to ask for; your app or the compositor applies it.
- **Bug reports.** `dc_snapshot_report_json(snap, max_bytes)` (added in 1.1) gives a redacted
  report to attach: the `displaycaps-report-v1` envelope shared with InputCaps, with the library
  and schema versions, a summary of endpoints and findings, and the snapshot. Redaction is applied
  whatever the probe's options were. Over `max_bytes` (0: no cap) the snapshot is dropped and
  `truncated` is `true`.

## Content queries

`content_json` describes what you're going to show, as a `ContentRequest` in the
[snapshot schema](../schema/displaycaps-snapshot-v1.schema.json). Every field is optional:

```json
{"codec": "hevc", "profile": "Main10", "bit_depth": 10, "width": 3840, "height": 2160,
 "frame_rate_millihz": 23976, "hdr": "hdr10", "colorimetry": "bt2020_ycc",
 "needs_chroma": "ycbcr420"}
```

The `path` argument is a presentation path: `wayland_color_managed` (a Wayland surface with a
color-management-v1 image description, the HDR path on Wayland), `wayland`, `x11` or `direct_kms`
(your app is DRM master: kiosk, VT, its own Gamescope session). `NULL` picks the endpoint's
preferred path for this session and content. On Windows the paths are `dxgi_flip_hdr`, `dxgi_flip`,
`dxgi_exclusive_fullscreen` and `gdi`; an app that draws with OpenGL or Vulkan has to say which one it uses
(see [WINDOWS.md](WINDOWS.md#opengl-and-vulkan)).

- `dc_snapshot_can_show` returns `{"path":…,"answer":"yes"}`, `{"path":…,"answer":"no","hop":…,
  "reason":…}` (the hop that blocks it: `sink`, `link`, `kms_driver` (`display_driver` on Windows), `compositor`, …) or
  `{"path":…,"answer":"unknown","missing":…}`. Show the reason to the user rather than re-deriving
  it. It checks that one mode carries the size, rate, depth and chroma together over the link.
  Hardware decode isn't part of the answer: software decode still shows the content.
- `dc_snapshot_best_mode` returns a `Recommendation`: `mode` (a mode the sink lists, with a refresh
  that is a whole multiple of the frame rate, 1000/1001 rates included), `color_format` and
  `bit_depth` (what the driver would put on the link), `hdr` (the format to render for, absent for
  SDR), `target_peak_nits`, `compromises` (what it gives up) and `unverified` (what it couldn't
  check, such as the GPU's link limits). On Windows, `changes_desktop_mode` is `true` when the mode isn't the
  desktop's and the path is composed (`dxgi_flip_hdr`, `dxgi_flip`, `gdi`): your window alone can't use it, and
  switching changes the desktop for every window. Ask the user first, and switch back afterwards.

Both need the `effective` field group in the probe's scope. Passing your content in the probe
options (`"content": {…}`) also adds a recommendation per endpoint and the content findings
(`REFRESH_MISMATCH`, `CONTENT_EXCEEDS_PATH`, `BIT_DEPTH_REDUCED`, …).

## Scope: ask only for what you need

The library reads only what the scope asks for. A `NULL` scope means everything. Otherwise pass a
JSON object in which each field is `"all"` or a list; a missing field means `"all"`:

```json
{
  "endpoint_classes": ["external"],
  "endpoints": ["card1-HDMI-A-1"],
  "layers": ["sink_chain", "kms", "link", "compositor"],
  "fields": ["modes", "hdr", "effective", "findings"],
  "presentation_paths": ["wayland_color_managed", "wayland"]
}
```

- **endpoint classes:** `internal` (laptop panels), `external`, `virtual`.
- **layers:** `sink_chain`, `host_hardware`, `kernel_driver`, `kms`, `link`, `compositor`,
  `decode`, `environment`.
- **fields:** `identity`, `modes`, `vrr`, `color_formats`, `hdr`, `colorimetry`, `quantization`,
  `link`, `decode`, `sink`, `effective`, `paths`, `findings`, `driver`, `hardware`, `compositor`.

A layer outside the scope isn't read at all. Endpoint ids are the DRM connector names
(`card1-DP-2`); the compositor's output name and the KMS ids are in each endpoint's `correlation`.

## Options

`NULL` options means the defaults: passive, 150 ms per-backend deadlines, redaction on, no opt-ins.
Every field is optional, and unknown fields are rejected (inside `content` too).

| Field | Meaning |
| --- | --- |
| `deadline_ms` | Per-backend deadline. `0` waits for every backend. A backend that misses its deadline reports `unknown` with the reason `timeout`. |
| `content` | What you will show (`ContentRequest`). Adds recommendations and content findings. |
| `decode_check` | Opt-in. Ask VA-API and Vulkan Video (on Windows Direct3D 11 and Vulkan Video) which decode profiles the GPUs offer. Loads libva and the Vulkan loader at that moment; no decode session is created. |
| `ddc`, `ddc_codes`, `ddc_capabilities` | Opt-in. Read monitors' VCP features over DDC/CI (Get VCP Feature only; `ddc_codes` picks them, e.g. `[16, 96]` for brightness and input source) and, with `ddc_capabilities`, their capabilities strings (1–3 s per monitor). Nothing on the monitor changes. |
| `cec` | Opt-in. Query the HDMI-CEC bus of connected HDMI outputs in scope (query messages only; `/dev/cec*`, if your sandbox exposes it). |
| `environment` | The variables the probe reads (`XDG_SESSION_TYPE`, `WAYLAND_DISPLAY`, `DISPLAY`, `XDG_RUNTIME_DIR`, `XDG_CURRENT_DESKTOP`, `SNAP_INSTANCE_NAME`, `SNAP_NAME`); default: the process environment. |
| `watch_interval_ms` | A watch also re-probes on this timer. |
| `quirk_dirs`, `rule_dirs` | Your app's own quirk and rule packs (see [rules.md](rules.md)). |
| `redact` | `false` turns redaction off: serial numbers and device names are returned in the clear. Leave it on for anything you log or upload; see [privacy.md](privacy.md) for what the hash and the sink key reveal. |
| `redaction` | A custom redaction policy object (schema `RedactionPolicy`). |

## Watching for changes

```c
dc_watch *w = dc_watch_new(ctx, scope_json, options_json, mode, on_update, user);
```

The first delivery is the initial snapshot. After that, DRM hotplug events and compositor output
changes (mode, HDR, VRR) in the watched scope deliver a new snapshot and a diff with `added`,
`removed` and `changed` endpoint ids and the old and new generation. Only the watched scope is
re-probed. `dc_watch_trigger` re-probes on demand.

- `DC_WATCH_THREAD`: the callback runs on the library's event thread. Post the result to your UI
  thread yourself. `dc_watch_free` waits for a running callback to return, so don't call it from
  inside the callback.
- `DC_WATCH_DISPATCH`: the library writes to a pipe. Add `dc_watch_fd(w)` to your event loop
  (`poll`, `GSource`/`g_unix_fd_add`, `QSocketNotifier`, `asyncio.loop.add_reader`) and call
  `dc_watch_dispatch(w)` when it's readable. Callbacks then run on your thread.

The snapshot passed to the callback is borrowed. Keep it with `dc_snapshot_clone`. In dispatch
mode at most 32 undelivered updates are kept; if you fall further behind, the oldest are dropped
(compare the diff's generations).

## Language notes

### C and C++

Include `displaycaps.h` (it has `extern "C"` guards) and link `-ldisplaycaps`. In C++, wrap handles
in `std::unique_ptr` with a deleter that calls the matching `_free`, as the example does. Parse the
JSON with whatever you already use (nlohmann/json, simdjson, Qt's `QJsonDocument`, json-glib).

### Python (ctypes)

Declare `restype` and `argtypes` for every function you call. Declare owned strings (`char *`
results) as `c_void_p` rather than `c_char_p`, so you keep the pointer, copy it with
`ctypes.string_at` and free it with `dc_string_free`; a `c_char_p` restype copies the string and
loses the pointer, which leaks. Keep the `CFUNCTYPE` callback object referenced for as long as the
watch runs. In dispatch mode, `asyncio` integration is
`loop.add_reader(dc_watch_fd(w), lambda: lib.dc_watch_dispatch(w))`.

### .NET (P/Invoke)

`[DllImport("displaycaps")]` resolves `libdisplaycaps.so` on Linux. Bundle the library in your
app's `runtimes/linux-x64/native/` directory, or set `NativeLibrary.SetDllImportResolver` to load
`libdisplaycaps.so.1`. Pass strings as UTF-8 NUL-terminated `byte[]` (as the example does), or use
`[LibraryImport]` with `StringMarshalling.Utf8` on .NET 7 and later. Read owned strings and pass
them back to `dc_string_free`; don't use `Marshal.FreeHGlobal`. Keep the callback delegate
referenced for as long as the watch runs (`GC.KeepAlive`). In thread mode the callback runs on a
non-.NET thread, so marshal to your UI context. The lab gate builds the example with Mono's `mcs`
and runs it on Mono; `Probe.csproj` (.NET 8) is there for `dotnet build`, which the gate doesn't
run.

## mpv mapping (Icefin Player)

mpv renders; DisplayCaps tells it what the display path can take. Probe with your content in the
options (or call `dc_snapshot_best_mode`), read the endpoint the window is on, and translate:

| mpv option | From the snapshot |
| --- | --- |
| `--target-trc=` | The recommendation's `hdr`: `hdr10` → `pq`, `hlg` → `hlg`; absent (SDR) → `srgb` or `gamma2.2`, or leave mpv's `auto`. Only ask for `pq`/`hlg` when `dc_snapshot_can_show` said `yes` on `wayland_color_managed`, so the compositor really has an HDR path. |
| `--target-prim=` | HDR or wide-gamut content on a path whose effective colorimetry includes BT.2020 → `bt.2020`; otherwise `bt.709`, or `auto`. |
| `--target-peak=` | The recommendation's `target_peak_nits`. It comes from the sink's HDR static metadata, or the compositor's image description when that narrows it. When it's absent (`HDR_LUMINANCE_UNKNOWN`), leave mpv's `auto`. |
| `--target-colorspace-hint=` | `yes` on the colour-managed path with HDR on; leave the default otherwise. On mpv versions that have `--target-colorspace-hint-mode`, its `target` mode describes the display mpv renders for, which is what DisplayCaps measured; check the option against the mpv you ship. |
| `--hwdec=` | With the decode opt-in, a profile in the decode layer that matches the content (codec, profile, bit depth, size) on the GPU that drives the endpoint (`drives_endpoint`): `vaapi` for a VA-API profile, `vulkan` for Vulkan Video (needs `--vo=gpu-next`), `nvdec` on NVIDIA. No matching profile (`DECODE_SOFTWARE_ONLY`) → `no`, or `auto-safe` to let mpv try. A `driver_gap` in a sandbox explains why the host decodes but the app can't. |
| `--video-sync=display-resample` | When the active refresh isn't a whole multiple of the frame rate and no fitting mode exists (otherwise switch modes, below). |
| `--display-fps-override=` | Only if mpv can't read the refresh itself; the active mode's `refresh_millihz` / 1000. |

**Refresh switching.** mpv doesn't change the display mode. When `REFRESH_MISMATCH` fires, the
recommendation's `mode` (for a 23.976 Hz film, a 23.976 Hz, 47.952 Hz or 119.88 Hz mode the sink
lists) is what Icefin Player asks for: through the compositor where it offers a way (KDE's output
configuration, or the user's display settings), or full-screen as `direct_kms` in a kiosk session.
DisplayCaps never applies it.

**Before enabling HDR**, ask rather than re-derive:

```c
char *a = dc_snapshot_can_show(snap, id, "wayland_color_managed", film_json);
/* "yes" → target-trc=pq and target-peak from best_mode;
   "no"  → show "reason" (e.g. the compositor's HDR switch is off: HDR_AVAILABLE_NOT_ENABLED);
   "unknown" → stay SDR and show "missing". */
```

Findings (`dc_snapshot_findings_json`) explain the gaps in user-facing terms, with a fix hint for
the user's compositor and distribution, for example: HDR is available but off in the compositor,
the link drops to 4:2:0 at this refresh, the TV takes Dolby Vision but no Linux path carries it.

## SDL3 mapping (Argosy Desktop)

SDL3 tells a game what the compositor gives the window. DisplayCaps adds what's behind it: the
sink, the link and why something is missing. Use both:

| SDL3 | DisplayCaps |
| --- | --- |
| `SDL_PROP_WINDOW_HDR_ENABLED_BOOLEAN` (`SDL_GetWindowProperties`) | The compositor's HDR switch (`hdr_enabled` in the compositor layer) and `can_show` with `"hdr":"hdr10"` on `wayland_color_managed`. If SDL says HDR is off and DisplayCaps says the sink and link can do it, show `HDR_AVAILABLE_NOT_ENABLED`'s hint instead of a generic "no HDR". |
| `SDL_PROP_WINDOW_HDR_HEADROOM_FLOAT`, `SDL_PROP_WINDOW_SDR_WHITE_LEVEL_FLOAT` | SDL's values drive rendering. DisplayCaps' `target_peak_nits` and the compositor's reference luminance explain them; when the sink states no peak (`HDR_LUMINANCE_UNKNOWN`), offer a brightness calibration screen. |
| `SDL_EVENT_WINDOW_HDR_STATE_CHANGED` | A DisplayCaps watch on the same output delivers the matching change, with the cause. |
| `SDL_GetFullscreenDisplayModes`, `SDL_GetClosestFullscreenDisplayMode`, `SDL_SetWindowFullscreenMode` | Pick the mode from `dc_snapshot_best_mode` (or the effective set's `modes`), find SDL's matching mode by width, height and refresh, and set it. Effective modes already exclude what the KMS driver or the link refuses. |
| `SDL_GetDisplays`, `SDL_GetDisplayForWindow` | Match SDL's display to a DisplayCaps endpoint by the compositor output name in the endpoint's `correlation` (on Wayland, `SDL_PROP_DISPLAY_WAYLAND_WL_OUTPUT_POINTER` identifies the `wl_output`). |
| *(no SDL3 API)* VRR | SDL3 has no adaptive-sync query. The effective set's `vrr` range (and `VRR_RANGE_NARROW`, `VRR_CAPABLE_NOT_ENABLED`) tells the game whether to cap its frame rate inside the range, and whether the range is wide enough (maximum at least twice the minimum) for the compositor's low framerate compensation to cover dips below it. |

`SDL_PROP_DISPLAY_HDR_ENABLED_BOOLEAN` exists too, but SDL documents it as informational; prefer
the window properties.

## Sandboxes

The library runs entirely in your process. It has no daemon and no host service. What it can see
depends on the permissions your package grants; see [packaging/](../packaging/) for Flatpak and
Snap templates and what each permission unlocks. A layer the sandbox hides is reported as `unknown`
with the reason `not_granted`, never as "unsupported", and a finding names the missing permission
(`SANDBOX_PERMISSION_MISSING`, `DECODE_DRIVER_MISSING_IN_SANDBOX`).

Outside a sandbox, a device the account itself may not open (it isn't in the `video`, `render` or
`i2c` group, and the seat gave it no access) is `unknown` with the reason `permission_denied`
(added in 1.1), and `DEVICE_PERMISSION_DENIED` names the device. DisplayCaps tells the two apart by
checking the file's mode and ACL: when they allow the access, a sandbox refused it (`not_granted`).
Tell the user about a group in the first case and about your package's permissions in the second.
