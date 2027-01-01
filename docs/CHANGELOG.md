# Changelog

All notable changes to this project are documented here. The format follows
[Keep a Changelog](https://keepachangelog.com/en/1.1.0/), and the project uses
[Semantic Versioning](https://semver.org/spec/v2.0.0.html).

## [Unreleased]

First steps on Windows (WS4, [WINDOWS.md](WINDOWS.md)). No change to what Linux reports, apart from
the schema version.

### Added

- The library and the CLI build and run on Windows. `displaycaps.exe` needs nothing installed.
- Windows: `displaycaps windows-facts` prints the active displays (connector, exact refresh rate, bit depth,
  HDR state, luminance) and the sources behind them. Read-only.
- Windows: snapshots name Windows and its build, and list one endpoint per active display (`win:` and the
  monitor's Plug and Play instance). The sink chain comes from the monitor's EDID with the same parser and
  sink key as Linux, and host hardware from the DXGI adapter. The link is worked out with the Linux link
  maths from the signal timing Windows sends, and the signal's colour encoding and bit depth, which Windows
  states, are reported as measured; DisplayPort link rates stay unknown, and so does the link of a
  connector Windows names only "internal" or "other" (often a laptop's own panel). The driver layer
  names the adapter's driver service and version from SetupAPI, with the modes Windows offers (source `os`, exact
  refresh rates) apart from the EDID's modes in the sink chain; Windows states no VRR range, so that stays the EDID's, KMS is `not_exposed`, and the compositor and decode layers aren't read there yet.
- Snapshot schema 1.2.0, additive. `DriverDetail` gains an optional `version` (filled on Windows) and `ModeSource` gains `os`. The new values appear only on Windows: `DistroFamily` `windows`,
  `SessionKind` `windows` and `Sandbox` `app_container`.
- Windows: a watch re-probes on `WM_DISPLAYCHANGE`, on DXGI's factory going stale (an output
  changed, e.g. HDR switched) and on device arrival or removal (new watch cause `DisplayChange`;
  device changes are `Hotplug`), heard by a hidden window that is never shown.
- Windows: endpoints carry their monitor's Plug and Play container as the correlation key `pnp_container` (new in
  schema 1.2.0, the form InputCaps uses), sensitive like a serial number.
- Windows: a display output that refuses the 10-bit mode list keeps its 8-bit modes.
- Windows: the compositor layer is DWM's state (desktop mode, HDR, wide colour, SDR white, bit depth), and each
  endpoint has effective sets and path reports for `dxgi_flip_hdr`, `dxgi_flip`, `dxgi_exclusive_fullscreen` and
  `gdi`. `HDR_AVAILABLE_NOT_ENABLED` now fires on Windows too, when Windows offers HDR for the display. New in
  schema 1.2.0: those four presentation paths, the hop `display_driver`, the compositor `dwm`, the compositor
  layer's `hdr_available` and `composition_bit_depth`, and a recommendation's `changes_desktop_mode`.
- Windows, from the first run on a signed-in desktop: timing a driver leaves unspecified is unknown instead of a wrong rate;
  the driver layer finds Windows' Basic Display adapter and marks it (`fallback`, new in schema 1.2.0); a display
  without an EDID on a connector Windows can't name gives `EDID_MISSING` instead of advice about a cable.
- Windows: `displaycaps capture` saves the display facts, masked before they are written (device instance ids, board
  ids, serials, container ids, computer and user names), and a Windows capture replays on every OS.
- Windows: the opt-in decode check lists what each hardware adapter decodes, through Direct3D 11 (`d3d11`, new in schema
  1.2.0) and Vulkan Video.
- Windows: a capture is searched for unmasked ids before it is written, and `windows-facts` says on stderr that its ids are
  your computer's own.
- `scripts/package-windows.ps1` and a Windows CI job.

### Changed

- The locked versions of 30 crates match IceCaps' lock file, so the library is tested with the versions the bundle
  links.

### Fixed

- Everything in 1.1.1 and 1.1.2, on Windows too: Windows container ids are numbered per capture (`container1`), as serials
  are. The X11 fixes concern Linux only.
- A remote X11 `DISPLAY` whose host doesn't answer is given up after 3 seconds for each of its addresses. Before, it
  held a thread, and a watch that was being stopped, for as long as the system waits: minutes.
- A remote X11 `DISPLAY` that accepts the connection and then says nothing, as an SSH tunnel to a dead server does, is
  given up after 5 seconds. Before, it held them without an end.
- The Windows files hold no path of the machine that built them, and CI builds the Linux tarball too and searches both
  release files with `icesuite pii archive`.

## [1.1.2] - 2027-01-01

Three crash fixes for X11 sessions. The C ABI and the snapshot schema are unchanged.

### Fixed

- A crash at start in X11 sessions where `XAUTHORITY` isn't set. Two threads that opened their first X11
  connection at the same time, both in DisplayCaps or one of them in the app, could damage the app's
  memory inside libXau. DisplayCaps now finds the `.Xauthority` entry itself and never calls libXau. An
  X server that accepts only `XDM-AUTHORIZATION-1` (some XDMCP logins) can no longer be read: the X11
  facts are unknown there.
- An X server that hangs up while DisplayCaps connects no longer ends the app with `SIGPIPE`. The app's own
  handler, signal mask and signals stay as they are.
- An X server that goes away right after it accepted the connection no longer crashes the app, and one
  without RandR no longer makes a thread of DisplayCaps panic. Both are reported as unknown, with the reason.

### Changed

- zbus 6.12.0 (was 6.11.1) for the D-Bus reads, with zbus_macros 6.12.0 and zbus_utils 6.3.0. It fixes
  RUSTSEC-2026-0752, which affects only programs that offer a D-Bus service; DisplayCaps offers none.

## [1.1.1] - 2026-12-31

Privacy fixes for `displaycaps capture` on Linux. The library's C ABI and the snapshot schema are
unchanged.

### Fixed

- A capture no longer holds a monitor's serial in the saved output of Mutter, `xrandr --verbose`
  (inside the EDID's hex), `wayland-info` or `wlr-randr`. Captures made by 1.0 and 1.1.0 can.
- Captures number serials and MAC addresses (`redacted-serial-1`) instead of hashing them. A hash is
  the same in every capture, so it linked two captures of one monitor. Live snapshots keep the hash, and
  replaying a capture passes its numbers on.
- A network address after a word that ends in hex digits (`Pad_…`) is masked.
- Every file is searched once more before it is written. One that still holds something is left out,
  with the reason in the manifest.
- Masking leaves ordinary numbers alone: a monitor's serial made of digits can equal a clock or a time
  stamp. A serial given as a JSON number is masked too.

## [1.1.0] - 2026-12-30

The refinement release: fixes from the first cross-library review of AudioCaps, DisplayCaps and
InputCaps. The C ABI stays `libdisplaycaps.so.1` (ABI 1, additions only) and the snapshot schema
moves to 1.1.0 (additive).

### Added

- Snapshot schema 1.1.0: the unknown reason `permission_denied` (additive within v1).
- `docs/privacy.md`: DisplayCaps collects what the app asks for and leaves censoring to the app
  or icereport; the existing redaction policies, the stable hash's properties, the sink key, CEC
  names and CEC in a bundle.
- `dc_snapshot_report_json(snap, max_bytes)`: a redacted report for bug reports (icereport), in
  the envelope InputCaps uses (`displaycaps-report-v1`: library and schema version, generation,
  redaction, a summary of endpoints and findings, and the snapshot, left out over `max_bytes`).
- The unknown reason `permission_denied`: the account's own file permissions refuse a device or
  socket, outside any sandbox. The `DEVICE_PERMISSION_DENIED` finding names what was refused
  and the group to join.
- `dc_version()`: the library's own version as a static string, callable without a context.
- `displaycaps-ffi` has a `soname` feature, on by default. A library that links the crate into
  its own cdylib turns it off, so `libdisplaycaps.so.1` no longer reaches its link line.
- Rule and quirk packs also load from `/usr/share/displaycaps/<kind>.d` (for distribution
  packages) and `/etc/displaycaps/<kind>.d`; `/etc/displaycaps/<kind>/` is still read through v1.
- `displaycaps probe --quirk-dir DIR --rule-dir DIR` add application pack directories.

### Changed

- An idle watch no longer polls. Measured in the lab with the C watch in thread mode, idle
  wake-ups went from 217 a second (the watch loop 197, the uevent source 10, the C forwarder 10)
  to 4: the loop and the forwarder block until something happens, and event sources check their
  stop flag every 250 ms instead of 100 ms. `scripts/gate-examples.sh` checks for fewer than 10.
- The sink-key parity check runs IceCaps' shared EDID parity set (version 1.1, 21 vectors,
  pinned at IceCaps `3bca774`, the same set AudioCaps runs) in `displaycaps-parse`'s tests. The
  old check against AudioCaps v1.0.0's output, its script and its expected file are retired.
- The soname is set only for Linux targets.
- The examples gate fails when a tool it needs (valgrind, Mono, readelf, nm) is missing, instead
  of running without it.

### Fixed

- CEC adapters are found in `/sys/bus/cec/devices` through the system root, not by listing
  `/dev`. A sandbox that hides `/dev/cec*` is told apart from a machine without an adapter, and
  "no adapter" is no longer reported as a sandbox gap.
- HDMI latency raw values 252 to 254 are reserved and now read as "not given", instead of 502 to
  506 ms.
- A parallel-installed snap is named by `SNAP_INSTANCE_NAME`, so `snap connect` fix lines name
  the right instance.
- The CEC backend takes its sandbox verdict from the environment layer (the probe's root and
  environment), not from the real filesystem behind a fixture.
- A permission error on the KMS card, a render node, an I2C bus or the Wayland socket was
  always reported as `not_granted` (a sandbox permission). It is `not_granted` only when the file's
  mode and ACL allow the access (a sandbox or security module refused it); otherwise it is
  `permission_denied`.

### Security

- zbus 6.11.1 (at least 6.10): RUSTSEC-2026-0740, where one D-Bus message could end the
  connection, panic or use up memory. DisplayCaps now calls `zbus::block_on` and no longer
  depends on zruntime itself.

## [1.0.0] - 2026-12-12

First release, Linux only. The C ABI (`libdisplaycaps.so.1`, ABI 1) and the snapshot schema v1
are stable from here: additions only until a major version.

### Added

- Repository scaffold: README, license and notice, documentation index,
  roadmap, decision log, CLI mockup, and Claude Code hand-over instructions.
- Shared standards adopted (repo layout, progress page, phone alerts, VM lab,
  usage plan, post-mortem journal, PII redaction); public progress page.
- Cargo workspace with seven crates and the display data model with JSON
  schema v1 (`schema/displaycaps-snapshot-v1.schema.json`).
- Generic code copied from AudioCaps v1.0.0: SystemRoot, runtime, watch,
  environment and sandbox, rule and quirk engine, EDID parser, CLI and the
  `dc_` C ABI pattern (`include/displaycaps.h`, `libdisplaycaps.so.1`).
- Sink-key parity with AudioCaps v1.0.0 on shared EDID vectors.
- `displaycaps capture`: passive, read-only capture of DRM, driver, KMS,
  compositor and decode state with EDID serials zeroed; strace passive check.
- Golden-snapshot fixtures from GNOME, Plasma and Sway lab sessions and the
  workstation; EDID corpus; lab-only edid-decode and di-edid-decode oracles.
- EDID video parser: detailed, standard, established and CVT timings with the
  DMT, CVT, GTF and VIC tables; range limits; CTA-861 video capability,
  colorimetry, HDR static and dynamic metadata, Dolby Vision, HDR10+, 4:2:0
  maps, the full HDMI Forum VSDB and SCDB (FRL, DSC, VRR, ALLM) and FreeSync;
  DisplayID 1.3 and 2.x, including CTA blocks inside DisplayID.
- Sink record from the EDID with quirk data (`displaycaps sink <edid-file>`).
- Differential tests against edid-decode and di-edid-decode over 171 EDIDs,
  and fuzz targets for every block parser.
- Endpoints from sysfs DRM: connectors with their cached status, the sink
  record from the cached EDID, GPU and PCI ids, driver and display-related
  module parameters, and correlation keys (DRM connector, KMS connector and
  CRTC, sink key).
- Read-only KMS layer: active mode, the cached mode list, `max bpc`,
  `Colorspace`, `color format`, `HDR_OUTPUT_METADATA`, `Broadcast RGB`,
  `vrr_capable`, `VRR_ENABLED`, `content type`, `link-status` and panel
  orientation. Read only where a compositor holds DRM master (never as master);
  fixtures replay captured `drm_info -j` output.
- Watch events for DRM hotplug (kernel uevents) and, opt-in, KMS changes
  (mode, HDR, VRR) with `ProbeOptions::kms_poll_interval`.
- `displaycaps watch` and `displaycaps kms-facts` (lab tooling).
- Link-budget engine (`displaycaps-link`): TMDS, FRL, DisplayPort and DSC
  rates, and the format a driver sends for a mode (depth reduction, then DSC,
  then YCbCr 4:2:0) with every better format it rejected and why.
- Inferred link layer per endpoint: signal (TMDS, FRL, DP, virtual), colour
  format, bit depth, required rate, capacity and rejected formats, from the
  sink EDID, KMS and the driver's limits and HDMI FRL gate (amdgpu by kernel
  version and `dcfeaturemask`); DP-to-HDMI adapters and MST hubs reported as
  devices in the sink chain.
- `displaycaps link`: simulate a link from an EDID, mode and driver.
- Compositor layer per endpoint: enabled, mode, scale, HDR and wide-colour
  switches, SDR brightness, the output's image description, VRR policy, RGB
  range, `max bpc` and the compositor's HDR capability, plus its mode list.
  Read from Wayland (`wl_output`, color-management-v1, wlr-output-management,
  KDE output device), Mutter's DisplayConfig over D-Bus and X11 RandR;
  outputs joined to DRM connectors (correlation keys for `wl_output`, Mutter
  monitors and RandR outputs). The environment layer names the compositor and
  the display protocols it offers.
- Watch events for compositor changes (Wayland output events, RandR
  notifications).
- Decode layer (opt-in, `ProbeOptions::with_decode_check`, `probe --decode`):
  VA-API and Vulkan Video decode profiles per GPU, with bit depths, chroma
  formats and largest size; libva and the Vulkan loader are loaded only when
  asked. Each endpoint lists every decoder and their union of profiles; in a
  Flatpak or snap a GPU whose driver is missing from the runtime is flagged
  with a driver gap. The environment layer says where the drivers come from
  (host, Flatpak GL extensions, snap `gpu-2404`).
- `displaycaps decode-facts` (lab tooling); captures save the decode facts and
  `vainfo -a`.
- `displaycaps compositor-facts` (lab tooling); captures save the
  compositor facts too.
- Effective sets per presentation path (colour-managed Wayland, Wayland, X11,
  direct KMS), each with the layer that limited every field and the reason a
  path can't be used.
- Path reports: the hops from the application to the sink, with formats,
  link rates, losses and the bottleneck.
- Content queries (`query::can_show`) and best-mode recommendations
  (`recommend::best_mode_for`, and one per endpoint when the app gives its
  content): returned to the app, never applied. `probe --content`, `--hdr`,
  `--depth`, `--codec`, `--profile` and `--chroma` describe the content.
- The starter rule pack: 28 diagnostic codes with compositor- and
  distro-aware hints; packs can be overridden from `/etc/displaycaps/rules/`
  or the app's bundle. Catalogue in `docs/rules.md`.
- DDC/CI reads (opt-in, `ProbeOptions::with_ddc`, `probe --ddc --vcp 10,60`):
  each connected monitor's VCP features (default: VCP version, input source,
  brightness, contrast, colour preset, display mode, power mode, firmware),
  with value names, read with Get VCP Feature only over the I2C bus the
  kernel links from the connector; the capabilities string is a second
  opt-in (`with_ddc_capabilities`, `--ddc-capabilities`). Nothing is set.
- CEC reads (opt-in, `ProbeOptions::with_cec`, `probe --cec`): the HDMI
  connector's CEC bus (devices, OSD names, vendors, power status, CEC
  version) through configured adapters with query messages only, for HDMI
  connectors in scope; an audio system between the PC and the TV joins the
  sink chain as a receiver.
- On drivers that link no I2C bus to their connectors (the proprietary NVIDIA
  driver), the DDC/CI opt-in finds each monitor's bus by matching its EDID on
  the GPU's own I2C buses.
- `displaycaps ddc-facts` and `cec-facts` (lab tooling); `capture --ddc
  --cec` saves both for fixtures to replay.
- C ABI content queries: `dc_snapshot_can_show` and `dc_snapshot_best_mode`.
- Consumer guide (`docs/consumers.md`) with C, C++, Python and .NET examples
  and mpv and SDL3 mappings.
- Flatpak and Snap permission templates (`packaging/`), a portable build for
  the freedesktop 24.08 runtime and core24, and a sandbox release gate.
- A Rust CI workflow (format, clippy, tests).

### Fixed

- In a strict snap, the compositor layer found no Wayland socket (it sits
  above the snap's private runtime directory).
- Flatpak apps outside GNOME were told to add Mutter's D-Bus permission.
- The decode check's live device tests (can the render node be opened, does
  `/dev/nvidiactl` exist) always failed, so every GPU read as not granted.
- Captures copied the GPU's PCI subsystem (board) ids, and the redactor took
  version strings such as vulkaninfo's `conformanceVersion` for IPv4
  addresses.

### Security

- serde_json 1.0.157 (RUSTSEC-2026-0649, RUSTSEC-2026-0650: stack overflow
  parsing untrusted JSON, RUSTSEC-2026-0659); yanked serde, serde_core and
  pin-project-lite versions replaced.
