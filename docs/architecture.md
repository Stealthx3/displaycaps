# Architecture

Crate boundaries as built. The design is in the development plan; this file tracks what exists.

| Crate | Role | Depends on | State |
| --- | --- | --- | --- |
| `displaycaps-model` | OS-neutral types and the versioned JSON schema: `Value<T>` with provenance and confidence, `ProbeScope`, display endpoints, sink record and identity (with the sink-key algorithm shared with AudioCaps), per-layer capability sets and state, presentation paths, effective sets, path reports, content requests, recommendations, findings, redaction | serde, schemars, sha2 | Schema v1 (phase 1) |
| `displaycaps-parse` | Pure parsers over bytes and text, no I/O: EDID base block (`timing`, with `dmt`, `cvt`, `vic` tables), CTA-861 audio (copied from AudioCaps) and video (`cta_video`), DisplayID (`displayid`), SADs, PNP ids, os-release, DDC/CI requests and replies (`ddc`), CEC payloads (`cec`) | — | EDID video parser (phase 2), checked against edid-decode and di-edid-decode by `scripts/edid-diff.sh` |
| `displaycaps-link` | Pure link-budget maths: TMDS, FRL, DP, DSC, chroma and bit depth (`budget`), the driver-like format choice with rejected options and reasons (`choose`), and what the sink accepts per mode plus the driver policy and FRL gate (`policy`) | model | Phase 4 |
| `displaycaps-backends` | System access through `SystemRoot` (live `/` or a capture tree): runtime with per-backend deadlines, watch (manual, timer, DRM hotplug uevents, KMS change poll), environment and sandbox; `sink` builds the sink record from an EDID with quirk data; `drm` reads sysfs DRM (connectors, cached EDID, GPU, driver) and KMS through the `drm` crate's read-only ioctls (or a fixture's `drm_info -j`), and joins them into endpoints; `compositor` reads the session's compositor (Wayland registry, `wl_output`, color-management-v1 image descriptions, wlr-output-management, `kde_output_device_v2`; Mutter's DisplayConfig over D-Bus; X11 RandR) into per-output facts (`compositor::facts`, also what captures save and fixtures replay) and attaches the compositor layer to the DRM endpoints; `decode` (opt-in) lists the GPUs' render nodes, loads libva and the Vulkan loader at that moment and reads each decoder's profiles (`decode::facts`, also saved by captures), notes where the process's drivers come from and attaches the decode layer to every endpoint; `ddc` and `cec` (opt-in) read the sink chain over DDC/CI and CEC | model, parse, link, rules, drm, nix (with `ioctl`), cec_linux, wayland-client and wayland-protocols (pure Rust), zbus, xcb (links libxcb), ash and libloading (libva and the Vulkan loader opened at run time, never linked) | Copied foundation (phase 1), sink record (phase 2), sysfs and KMS (phase 3), compositor (phase 5), decode (phase 6), DDC/CI and CEC (phase 8) |
| `displaycaps-rules` | Declarative rule and quirk packs, bundled and overridable from `/etc/displaycaps/` or the app bundle; `paths` (effective sets per presentation path, path reports), `query` (content queries), `recommend` (best-mode recommendations, never applied), `facts` and the rule engine (findings); catalogue in `docs/rules.md` | model, link | Engine copied (phase 1); paths, queries, recommendations and starter rules (phase 7) |
| `displaycaps-ffi` | The C ABI (`dc_*`, `libdisplaycaps.so.1`, `include/displaycaps.h` from cbindgen) | backends, rules | Pattern copied (phase 1); full ABI in phase 9 |
| `displaycaps-cli` | `displaycaps` tool: probe, schema, passive capture | backends, rules | Phase 1 |

## Rules that shape the code

- **Scoped and passive.** Every probe takes a `ProbeScope`; nothing outside it is read. Readers
  never set KMS state, never take DRM master, never force a connector probe, never touch I2C or
  CEC unless the app opted in. `scripts/check-passive.sh` enforces this under strace.
- **KMS only where a compositor holds master.** Opening `/dev/dri/card*` when no process is DRM
  master would make this one master implicitly, so a card is opened only inside a Wayland or X11
  session whose logind session is seat0's active one (when logind's state is readable), and only
  if one of its connectors drives a CRTC. Otherwise the KMS layer is `unknown` with the reason.
  Only the connectors in scope (and the CRTCs driving them) are read; the change poll is opt-in. Connectors are read with `GETCONNECTOR` and a one-mode stub
  (the kernel's cached state, as `drmModeGetConnectorCurrent` does), issued directly through `drm-ffi` so `count_modes` is never 0. No libdrm is linked: the
  pure-Rust `drm` crate makes the same ioctls without `unsafe` in this workspace.
- **The compositor is read, never configured.** One Wayland client connection binds the output
  protocols and only reads; the only objects it creates are an output's color-management object
  and image description, to read the image description, and it destroys them. Mutter gets one
  `GetCurrentState` call (only when its name has an owner, so nothing is activated). RandR uses
  `GetScreenResourcesCurrent`, never `GetScreenResources` (a forced re-probe). Each output is
  joined to its DRM connector by name (Mutter's and the modesetting driver's `HDMI-1` is
  `HDMI-A-1`), with the sink's EDID identity for ties and renamed outputs (amdgpu's X driver);
  an output that matches no connector becomes an endpoint `compositor-<name>`. Sources are
  layered per field: Mutter's own API, then KWin's output device, then wlroots' heads, then the
  color-management image description, then `wl_output`. HDR on wlroots without
  color-management is `unknown`; on X11 it is `false` (no HDR output path).
  `scripts/compositor-passive.sh` logs every request (WAYLAND_DEBUG, dbus-monitor, xtrace).
- **libXau is never entered.** It keeps the path of `.Xauthority` in a static buffer without a lock, so
  two threads that connect to X11 at once (one can be the app's) damage the heap. `xconnect.rs` picks the
  entry itself, by the same rules, and hands it to libxcb, which then leaves libXau alone. Every X11
  connection goes through it. `scripts/x11-first-use.sh` checks that, and CI runs it.
- **No `SIGPIPE` for the app.** libxcb writes without `MSG_NOSIGNAL`, so an X server that hangs up would end
  an app that doesn't handle the signal. The thread that talks to X11 blocks it for that time, takes away
  one its own write left and restores its mask (`sigpipe.rs`). Handlers are the app's and stay untouched.
  `scripts/x11-sigpipe.sh` checks that in CI.
- **Decode only when asked, and only queries.** The decode layer runs only after
  `ProbeOptions::with_decode_check` (otherwise `unknown`, `not_requested`, said once on the
  system layer). libva (`libva.so.2`, `libva-drm.so.2`) and the Vulkan loader are opened at
  that moment and stay loaded. VA-API opens render nodes only (they can't set modes) and makes
  a config per profile to read its largest surface, as `vainfo -a` does; Vulkan creates an
  instance with no layers or extensions and asks `vkGetPhysicalDeviceVideoCapabilitiesKHR` per
  profile; no logical device, surface or decode session is created. libva's messages go to a
  no-op callback. These two modules are the workspace's only `unsafe` outside the C ABI crate.
  Results are kept for the process while the render nodes and driver files are unchanged, so a
  watch never re-initialises drivers. Every decoder is listed on every endpoint (any GPU can
  feed any output) with `drives_endpoint`, and the layer's profiles are their union. In a
  Flatpak or snap, a GPU whose VA-API or Vulkan driver is missing from the runtime gets a
  `driver_gap`: the host has the decoder, the app can't reach it. A GPU whose device nodes the
  sandbox doesn't grant (`/dev/dri`, `/dev/nvidiactl`) is `not_granted` instead. libva always
  decides; the driver-directory listing only explains its failure.
- **DDC/CI and CEC only when asked, and only reads.** Both run only after
  `ProbeOptions::with_ddc` or `with_cec`, and only for endpoints in scope with the sink chain
  layer and the `sink` field group (`probe::chain_opt_ins`); without the opt-in the sink chain
  layer carries no detail. DDC/CI (`ddc`) uses the I2C bus the kernel links from a connected
  external connector (`ddc`, or the DP AUX channel's `i2c-N`). When the GPU's driver links none
  (the proprietary NVIDIA driver), the bus is found among the GPU's own I2C adapters (never the
  motherboard's SMBus, which holds memory-module EEPROMs) by reading EDID block 0 at 0x50 once per
  bus and matching the connector's cached EDID: exactly one bus must match (the owner's
  exception to "never read EDID over I2C", for this opt-in only). DDC/CI binds 0x37 with
  `I2C_SLAVE` (never `I2C_SLAVE_FORCE`) and sends Get VCP Feature and Capabilities Request only,
  with the standard's 40/50 ms delays and three tries; a monitor silent from the start is given
  up on after one feature, and one in power saving (DPMS off) is left alone (`would_disturb`).
  One read runs at a time per process (a second gets `timeout`) and the reader stops sending at
  the backend deadline. `ddc/i2c.rs` (one ioctl) is the third `unsafe` module. CEC (`cec`, copied
  from AudioCaps) opens adapters only when a connected HDMI connector is in scope, queries only
  the buses whose physical address is one of theirs, uses configured adapters only, never claims
  a logical address, and sends polls and five query messages; an audio system upstream of the PC
  joins the sink chain as a receiver. Facts are saved by `capture --ddc --cec` and replayed by
  fixtures. Readers never touch `/dev` through `SystemRoot`; the opt-ins open their device nodes
  directly, and an open error says whether the node is missing or not granted.
- **Unknown, never unsupported.** A layer that can't be read (sandbox, missing library, no
  session) is `unknown` with a reason.
- **Kept apart from AudioCaps.** Symbols `dc_*`, schema ids `displaycaps-*`, data paths
  `/usr/share/displaycaps/` and `/etc/displaycaps/`. The sink key is the one shared value;
  `crates/displaycaps-parse/tests/icecaps_parity.rs` runs IceCaps' shared EDID parity set
  (`tests/parity/`), which AudioCaps runs too.
- **The link is inferred.** KMS reports what was requested, so the link layer is worked out by
  `displaycaps-link` from the active mode, `max bpc`, `color format`, the sink's EDID and a table
  of driver limits and feature gates (`drm/link.rs`; moves to data packs in phase 7). The FRL rate
  needed is an approximation of the HDMI 2.1 capacity computation, so results near a boundary
  carry little headroom.
- **Copied code names its source.** Each file copied from AudioCaps carries
  `Copied from AudioCaps v1.0.0 (commit 24ef6cd) <path>` (or `Adapted from …`); `scripts/gate.sh`
  checks it.
