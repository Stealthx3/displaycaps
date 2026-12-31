# Rules, facts and path analysis

How DisplayCaps turns a snapshot into effective sets, path reports, recommendations and
findings. The code is in `crates/displaycaps-rules`; the starter pack is
`crates/displaycaps-rules/packs/rules-core.json`, with its gate cases in
`rules-core.cases.json`.

Everything here is computed only when the scope asks for it (field groups `effective`, `paths`,
`findings`), and nothing is ever applied: a recommendation is returned to the application, which
(or whose compositor) decides.

## Presentation paths

Every endpoint with a sink gets one effective set per path.

| Path | Usable when | Otherwise |
|---|---|---|
| `wayland_color_managed` | Wayland session and the compositor offers color-management-v1 | `unknown` (no color management, X11, no session) |
| `wayland` | Wayland session | `unknown` |
| `x11` | X11 session; in a Wayland session through Xwayland (`partial`) | `unknown` |
| `direct_kms` | no display session (kiosk, VT, a Gamescope session of its own) | `unknown`: a compositor is DRM master |

A Windows endpoint gets Windows' paths instead: `dxgi_flip_hdr`, `dxgi_flip`, `dxgi_exclusive_fullscreen` and `gdi`
(see [WINDOWS.md](WINDOWS.md#presentation-paths)).

The session comes from the environment layer, or from the compositor that reported the output
(Xorg means X11). When neither is known, every path is evaluated and `partial`.

## Effective sets

Layers are intersected far end first, and `limited_by` names the layer that narrowed each field
group:

- **Sink** (EDID): modes, VRR range, colour formats and depths, HDR, colorimetry, quantization,
  link limits.
- **KMS**: the driver's mode list replaces the sink's (it is what passed the driver's checks; the
  sink's VIC, preferred and 4:2:0 flags are carried over); `vrr_capable` false removes VRR;
  dynamic HDR (Dolby Vision, HDR10+) is removed on every path, since KMS carries static HDR
  metadata only; a connector without `HDR_OUTPUT_METADATA` is SDR on every path. Under a compositor, `max bpc` caps the depths; a direct-KMS application sets it
  itself.
- **Link**: its `max bpc` (compositor paths).
- **Compositor** (compositor paths): its mode list; plain Wayland and X11 are SDR with default
  colorimetry; on the colour-managed path HDR follows the compositor's HDR switch and BT.2020 its
  wide-colour switch; a VRR policy of `never` removes VRR; the compositor's `max bpc` caps depths.
- **Decode** (opt-in): the same on every path.

Modes match within 0.05% of their refresh (75 and 74.994 Hz are one mode; 24 and 23.976 Hz are
not). A CTA-861 mode at a multiple of 6 Hz also runs at 1000/1001 of it (the kernel lists both;
not the 25/50 Hz family). A field the sink couldn't state stays unknown with its reason.

## Path reports

Hops from the application to the sink: application, decoder (when the content names a codec),
renderer (HDR or SDR as the path allows), compositor (compositor paths), KMS and driver, link,
sink. Each hop has the format it carries and its losses; the bottleneck is the first hop that
loses something. Without content, the report describes the desktop as it is.

## Content queries and recommendations

`query::can_show(snapshot, endpoint, path, content)` answers yes, no with the hop that blocks
it, or unknown with what is missing. It checks that one mode carries the size, frame rate, depth
and chroma together over the link (unknown when the GPU's or DisplayPort limits are), and a
partly read path answers unknown for what it can't vouch for (the session, the compositor's HDR
switch). Hardware decode is not part of the answer: software decode still shows the content, and
`DECODE_SOFTWARE_ONLY` says so.

`recommend::best_mode_for(snapshot, endpoint, path, content)` picks the native size when it holds
the content (else the smallest that does), a refresh that is a whole multiple of the frame rate,
and the link format the driver would choose for each candidate (`displaycaps-link`); it returns
the mode, link format, depth, HDR target and peak luminance, what it gives up (`compromises`) and
what it couldn't check (`unverified`, e.g. GPU link limits). With content in the snapshot, each
endpoint gets one recommendation on its preferred path.

## Facts

Rules compare facts. An absent fact never matches, and a hint shows it as `unknown`.

| Fact | Meaning |
|---|---|
| `g.os.family`, `g.sandbox.*`, `g.session.kind`, `g.compositor.kind` | environment layer |
| `g.decode.gaps` | sandbox decode driver gaps (`VA-API driver radeonsi for card1 (amdgpu)`) |
| `app.content`, `app.hdr`, `app.bit_depth`, `app.frame_rate_hz`, `app.codec`, `app.needs_chroma` | the application's content |
| `app.decode_hw` | a hardware decoder takes the content (needs the decode check) |
| `e.class`, `e.connector`, `e.status`, `e.session` | the endpoint |
| `e.sink.present`, `e.sink.edid_valid`, `e.sink.changed`, `e.sink.model` | sink identity |
| `e.sink.hdr_formats`, `e.sink.hdr_static`, `e.sink.dynamic_hdr`, `e.sink.max_luminance_nits` | sink HDR |
| `e.sink.vrr_min_hz`, `e.sink.vrr_max_hz`, `e.sink.vrr_lfc`, `e.sink.allm` | sink VRR and ALLM |
| `e.sink.frl`, `e.sink.max_tmds_mhz`, `e.sink.rgb_range_selectable`, `e.sink.chain`, `e.sink.quirks`, `e.sink.suspect` | sink link, range, chain and data checks |
| `e.kms.max_bpc`, `e.kms.broadcast_rgb`, `e.kms.vrr_capable`, `e.kms.vrr_enabled`, `e.kms.colorspace`, `e.kms.hdr_metadata` | KMS properties |
| `e.mode.ce`, `e.mode.refresh_hz` | the active mode is a CTA (TV) mode; its refresh |
| `e.link.signal`, `e.link.color_format`, `e.link.bit_depth`, `e.link.chroma_subsampled`, `e.link.range`, `e.link.tmds_capped`, `e.link.rejected` | the inferred link |
| `e.driver.name`, `e.driver.frl` | driver and its HDMI FRL gate (`enabled`, `disabled_by_driver`, `unsupported`) |
| `e.compositor.kind`, `e.compositor.hdr_enabled`, `e.compositor.hdr_available`, `e.compositor.wide_color_enabled`, `e.compositor.vrr_policy`, `e.compositor.rgb_range`, `e.compositor.color_managed` | compositor |
| `e.path.kind`, `e.path.partial`, `e.path.hdr_formats`, `e.path.dynamic_hdr`, `e.paths.dynamic_hdr` | the preferred path |
| `e.path.can_show`, `e.path.blocked_at`, `e.path.blocked_reason`, `e.path.refresh_fits`, `e.path.fitting_mode_exists`, `e.path.fitting_mode`, `e.recommended` | content on the preferred path |

## Starter rules

| Code | Severity | Fires when |
|---|---|---|
| SINK_NOT_PRESENT | warning | connected, and the sink layer says the kernel has no EDID, or the EDID is damaged (not when the sink is out of scope or unreadable) |
| EDID_MISSING | info | Windows, a connector it can't name (often a virtual display), and no usable EDID; no cause is claimed |
| SINK_CHANGED | info | the sink key differs from the previous snapshot's (a watch) |
| SINK_CHAIN_NARROWS | warning | pending: needs the display behind a receiver |
| SINK_EDID_FIXED | info | pending: needs fixed-EDID detection |
| SINK_DATA_SUSPECT | info | zero peak luminance, EDID 1.3 without range limits, a quirk correcting the EDID |
| LINK_TMDS_CAPPED | warning | a better format was rejected for TMDS, no FRL link is up, and more than 8 bits (content or HDR on) or chroma is lost |
| FRL_DISABLED_BY_DRIVER | warning | FRL sink, driver FRL gate `disabled_by_driver` |
| CHROMA_SUBSAMPLED | warning | the link carries less chroma than the desktop (4:4:4) or the content needs |
| BIT_DEPTH_REDUCED | warning | content depth above the link's depth or `max bpc` |
| RANGE_SETTING_INEFFECTIVE | info | Broadcast RGB set, link YCbCr |
| RANGE_MISMATCH | warning | RGB link, sink ignores the signalled range, Full on a CE mode or Limited on an IT mode |
| HDR_AVAILABLE_NOT_ENABLED | info | HDR sink, compositor HDR off, Wayland, or Windows when it offers HDR for the display |
| HDR_WITHOUT_WIDE_COLOR | warning | HDR on, wide colour off |
| HDR_LUMINANCE_UNKNOWN | info | HDR sink without a usable peak luminance |
| DYNAMIC_HDR_NO_PATH | info | sink takes Dolby Vision or HDR10+, no path carries it |
| NO_COLOR_MANAGEMENT | info | Wayland without color-management-v1, HDR sink (once) |
| X11_NO_HDR | info | X11 session, HDR sink (once) |
| REFRESH_MISMATCH | warning | the active refresh doesn't fit the frame rate and a fitting mode exists |
| VRR_CAPABLE_NOT_ENABLED | info | `vrr_capable` and a compositor VRR policy of `never` |
| VRR_RANGE_NARROW | info | VRR max under twice min |
| ALLM_AVAILABLE | info | sink supports ALLM |
| ADAPTER_IN_PATH | info | adapter, dock or MST hub in the chain |
| DECODE_SOFTWARE_ONLY | warning | no hardware decoder for the content |
| DECODE_DRIVER_MISSING_IN_SANDBOX | warning | sandbox decode driver gaps (system) |
| CLIENT_PROTOCOL_SKEW | info | pending: needs the app toolkit's color-management version |
| SANDBOX_PERMISSION_MISSING | warning | a required sandbox permission is missing (system) |
| DEVICE_PERMISSION_DENIED | warning | the account's own file permissions refuse a device or socket, outside any sandbox (system) |
| APP_FORMAT_BELOW_PATH | info | pending: needs the app's render format |
| CONTENT_EXCEEDS_PATH | warning | the content can't be shown on the preferred path |

A pending rule lists its missing facts in `inputs_pending`; the library never produces them yet,
so it can't fire (`pending_inputs_are_never_produced`).

## Gate 7.4

- `rules-core.cases.json`: every rule has a case where it fires and a near miss where it stays
  silent, and nothing else fires on a case built for one rule (`tests/rules.rs`).
- `crates/displaycaps-backends/tests/rules_gate.rs`: whole snapshots on the simulated HTPC (the
  HTPC TV's real EDID, HDMI 2.0 HDR, on amdgpu), with the compositor, session, kernel and content
  varied; each scenario lists exactly the codes that must fire.
- The goldens (lab desktops, workstation) carry their findings; each was checked by hand.

## Overriding

Packs load in order: the bundled pack, `/usr/share/displaycaps/rules.d/*.json` (shipped by a
distribution package), `/etc/displaycaps/rules/*.json` (the 1.0 location, still read through v1),
`/etc/displaycaps/rules.d/*.json` (the administrator's), then the app's directories
(`ProbeOptions::rule_dirs`, or `displaycaps probe --rule-dir`). Quirk packs load the same way from
the `quirks.d` directories. A later rule replaces an earlier one with the same code;
a rule whose `when` is `null` turns the code off. Packs are never fetched from the network.
