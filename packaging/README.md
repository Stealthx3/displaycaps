<!-- SPDX-License-Identifier: LGPL-2.1-or-later -->
<!-- Adapted from AudioCaps v1.0.0 (commit 24ef6cd) packaging/README.md: display permissions and
     this project's sandbox gate results. -->
# Packaging DisplayCaps in Flatpak and Snap

DisplayCaps runs entirely inside your app's process. It needs no host service, no daemon and no
helper outside the sandbox. What it can see depends on the permissions your package grants. A
missing permission never makes it fail: the layers it hides are reported as `unknown` with the
reason `not_granted` (or `no_session`), and the `SANDBOX_PERMISSION_MISSING` finding names the
permission and the exact fix (`flatpak override …` or `snap connect …`).

- Flatpak: [`flatpak/finish-args.yml`](flatpak/finish-args.yml) (copy into your manifest) and a
  test app manifest, [`flatpak/io.github.stealthx3.DisplayCapsProbe.yml`](flatpak/io.github.stealthx3.DisplayCapsProbe.yml)
  (lab only, not published).
- Snap: [`snap/snapcraft.yaml`](snap/snapcraft.yaml) (plugs, and the one library core24 lacks). The
  gate stages the portable build itself, so the plugs are verified, not the snapcraft `parts`.
- Build the library for both with `scripts/build-portable.sh`. It builds in an Ubuntu 24.04
  container, so it needs glibc 2.39 and runs on the freedesktop 24.08 runtime and on core24. Its
  only dependency outside glibc is libxcb (and libXau, libXdmcp), which the freedesktop runtime
  ships and a core24 snap stages.

## What each permission unlocks

### Flatpak

| Permission | Unlocks | Without it |
| --- | --- | --- |
| `--socket=wayland` (minimum) | The compositor layer: outputs, color-management-v1 image descriptions (HDR), and the compositor's own output protocol where it offers it to sandboxed clients (KWin's `kde_output_device_v2` yes; Sway's wlr-output-management no). | The compositor layer is `unknown` (`no_session`) with the fix. |
| `--device=dri` (minimum) | Read-only KMS on the card nodes (active mode, `max bpc`, HDR metadata, VRR) and the link worked out from it; the decode opt-in on the render nodes. | KMS and the link are `not_granted` with the fix. |
| `--socket=fallback-x11` | The X11 layer (RandR) when there's no Wayland session. | Only matters without Wayland. |
| `--talk-name=org.gnome.Mutter.DisplayConfig` | GNOME: Mutter's HDR, colour mode and VRR state. | On GNOME the compositor layer is `partial`, with the fix. Not reported missing on other desktops. |
| `--device=all` | The DDC/CI (`/dev/i2c-*`) and CEC (`/dev/cec*`) opt-ins only. | Those opt-ins report `not_granted`. Never add it just for DisplayCaps. |
| *(none needed)* | `/sys/class/drm`: connectors, status, cached EDIDs (the sink chain), the GPU and driver. | n/a |

Module parameters (`/sys/module`, e.g. amdgpu's FRL feature mask) aren't mounted in Flatpak. No
permission exposes them, so `FRL_DISABLED_BY_DRIVER` becomes an inferred hint there.

The decode opt-in uses the runtime's GL extension drivers (`org.freedesktop.Platform.GL.*`), not
the host's: when the host decodes but the runtime lacks the driver, the GPU gets a `driver_gap`.

### Snap (strict confinement)

| Plug | Auto-connects | Unlocks | Without it |
| --- | --- | --- | --- |
| `wayland` (minimum) | yes | The compositor layer. DisplayCaps finds the session's socket one level above the snap's private `XDG_RUNTIME_DIR`, so the app needs no launcher symlink. | The compositor layer is `unknown`; the plug is named. |
| `opengl` (minimum) | yes | Read-only KMS on `/dev/dri/card*`, the render nodes, and the DRM connectors' sysfs attributes (EDID, status). | KMS and the link are `not_granted`. |
| `x11` | yes | The X11 layer (RandR). | Only matters without Wayland. |
| `desktop` | yes | The session bus. | n/a |
| `kernel-module-observe` | no | `/sys/module` driver parameters (amdgpu's FRL feature mask). | AppArmor denies `/sys/module`; the driver's parameters are missing, so `FRL_DISABLED_BY_DRIVER` becomes an inferred hint. |
| `hardware-observe` (optional, commented out) | no | udev hotplug events and other device attributes; nothing DisplayCaps reads needs it. | A watch relies on compositor output events (not exercised by the gate). |
| `gpu-2404` | content | The decode opt-in's userspace drivers. | The decode layer is `library_missing`. |

No snap interface grants `/dev/cec*` or a connector's I2C bus without a gadget-specific slot, so
in a strict snap the DDC/CI and CEC opt-ins report `not_granted`. Mutter's DisplayConfig isn't
covered by any snap interface.

## Sandbox release gate (phase 9.4)

`scripts/gate-sandbox.sh` with the portable build, 30 Nov 2026:

- **Flatpak** (`lab-displaycaps-desktop`, Debian 13, freedesktop 24.08; GNOME, Plasma and Sway
  sessions on virtio-gpu): 21 probes, all succeeded (84–636 ms).
  - With nothing granted: the sink chain, host hardware and driver layers still read (sysfs is
    visible); KMS and the link `not_granted`, the compositor `no_session`; one
    `SANDBOX_PERMISSION_MISSING` naming `--device=dri`, `--socket=wayland`,
    `--socket=fallback-x11` and the Mutter talk-name with their fixes.
  - With the minimum (`--socket=wayland --device=dri`): every layer reads as on the host on Plasma
    and Sway; on GNOME the compositor is `partial` until Mutter's talk-name is added, then it
    matches the host.
  - Sway hides wlr-output-management and layer-shell from sandboxed clients (security-context),
    so inside a Flatpak it is identified as `other` and its outputs come from `wl_output` and
    KMS; KWin exposes `kde_output_device_v2`; Mutter's DisplayConfig works with the talk-name.
  - The Python example ran inside the sandbox against the live session on all three desktops.
  - Opt-ins in the sandbox: decode reported the virtio GPU's failing VA-API driver (as on the
    host); DDC/CI and CEC had nothing to read (virtual outputs) and stayed silent.
- **Snap** (`lab-displaycaps-snap`, Ubuntu 24.04, core24, AppArmor; Sway on virtio-gpu): every
  probe succeeded. With the auto-connected plugs (`wayland`, `opengl`, `x11`, `desktop`): sink
  chain, KMS, link and compositor read, Sway identified as wlroots, no missing plug; the only
  AppArmor denials were `/sys/module` (fixed by `kernel-module-observe`), `/run/systemd/seats`
  and `drm/parameters/edid_firmware`. The decode opt-in reported `library_missing` (no
  `gpu-2404`).
- `scripts/gate-sandbox.sh check` applies the pass/fail criteria (every probe succeeds; with
  nothing granted KMS is hidden and the permissions are named; with the minimum the sink chain,
  KMS and link match the host and nothing but GNOME's Mutter talk-name is missing; the Python
  example runs): PASS on these runs, and FAIL on the run made before the Mutter fix.
- Two library fixes came out of the gate: the Wayland socket one level above a snap's private
  runtime directory, and Mutter's talk-name no longer reported missing off GNOME.
