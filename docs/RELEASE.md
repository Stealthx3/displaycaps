<!-- SPDX-License-Identifier: LGPL-2.1-or-later -->
<!-- Adapted from AudioCaps v1.0.0 (commit 24ef6cd) docs/RELEASE.md. -->
# Release 1.1.2 (Linux)

Status: **released 2027-01-01** as [`v1.1.2`](https://github.com/Stealthx3/displaycaps/releases/tag/v1.1.2)
(tag on `38de14c`), on the maintainer's go-ahead. Release notes: `docs/release-notes/v1.1.2.md`.

1.1.1 plus three fixes for X11 sessions: DisplayCaps no longer enters libXau, where two first connects at once
crashed the app, an X server that hangs up no longer ends the app with `SIGPIPE`, and one that
leaves right after the setup no longer crashes it.

Previous release: 1.1.1, published 2027-01-01 as
[`v1.1.1`](https://github.com/Stealthx3/displaycaps/releases/tag/v1.1.1) (tag on `b51667c`;
SHA-256 of the tarball `3a1c489e8c7c559f9e3ba838b3f9b716383a2b4d56d7540dbb0bbc82c1e353ad`).

## What ships

`displaycaps-1.1.2-linux-x86_64.tar.gz` (built by `scripts/build-portable.sh` and
`scripts/package-release.sh`), with a `.sha256` file. Built on `75eb35f`, 6,265,442 bytes, SHA-256
`384b1f009bf5172cda9b2965c66da6dedbd43a199ef2e5a0b3fe04a138067f73`:

| Path | Contents |
| --- | --- |
| `lib/libdisplaycaps.so.1` | The library (soname `libdisplaycaps.so.1`, C ABI 1, only `dc_*` exported); `libdisplaycaps.so` links to it |
| `include/displaycaps.h` | Generated C header |
| `bin/displaycaps` | The command-line tool: probe, watch, capture, replay, link, sink, schema and the lab fact tools |
| `share/displaycaps/schema/` | Snapshot JSON schema v1 (1.1.0) |
| `share/displaycaps/packs/` | The bundled rule and quirk packs (compiled in; shipped as references for override packs) |
| `share/doc/displaycaps/` | License, notice, README, changelog, architecture, consumer guide, rules reference, examples, Flatpak and Snap templates |

The binaries are built in an Ubuntu 24.04 container. They need glibc 2.39 or later and run on the
freedesktop 24.08 Flatpak runtime and in core24 snaps. They link libxcb dynamically; libva and the
Vulkan loader are opened at run time, only for the decode opt-in.

## Release gate

| Check | Status |
| --- | --- |
| Phases 1–9 met their gates (`docs/PLAN.md`, 41/41), each approved by the maintainer | done |
| `scripts/gate.sh`: fmt, clippy `-D warnings`, tests, cargo-deny (also for fuzz), fuzz targets build, SPDX and provenance headers | passed |
| `scripts/fuzz.sh`: the new target `xauthority` for 10 minutes | passed: 47 million executions, no crash; 63 million in 10 minutes in CI |
| `scripts/gate-examples.sh`: C, C++, Python and C# give identical output on five fixtures; header current; soname; exports; valgrind | passed |
| `scripts/gate-sandbox.sh check`: Flatpak on GNOME, Plasma and Sway; strict snap on Ubuntu 24.04 | passed |
| `scripts/gate-x11.sh`, 1.1.2 against 1.1.1: the same facts and the same whole snapshot over X11, Xwayland and Wayland with Mutter's D-Bus (Plasma on X11, GNOME, Plasma, Sway); the right, a wrong and no cookie in those sessions; 300 processes of 8 threads each; a display over SSH; a server reached locally, over TCP, IPv4 and IPv6; Flatpak with the X11 socket only; strict snap | passed: everything the same, none died. Sway's Xwayland asks for no cookie, so the cookie cases prove nothing there; the other three desktops cover them. The strict snap passed in the second run: in the first the gate had put the cookie file where snapd doesn't let a snap read it |
| `scripts/check-passive.sh` on the four desktops; `compositor-gate.sh`, `compositor-passive.sh` and `compositor-watch-check.sh` on the same four | passed |
| `scripts/x11-first-use.sh` and `scripts/x11-sigpipe.sh` with the packaged library | passed |
| `scripts/package-release.sh`: the tarball builds; the C example built against the shipped files matches the in-tree build | passed |
| CI (`.github/workflows/ci.yml`): fmt, clippy, tests, fuzz targets compile, header check | passed |
| CI, `scripts/x11-first-use.sh`: DisplayCaps stays out of libXau; 3000 processes with first X11 connects at once | passed: none died ([run 53170129873](https://github.com/Stealthx3/displaycaps/actions/runs/53170129873)); with 1.1.1's library 20 of 3000 died ([run 53169338471](https://github.com/Stealthx3/displaycaps/actions/runs/53169338471)) |
| CI, `scripts/x11-sigpipe.sh`: a server that hangs up ends no app; an app keeps its handler, mask and signals | passed; 1.1.1's library fails it ([run 53172065729](https://github.com/Stealthx3/displaycaps/actions/runs/53172065729)) |
| PII scan of the tree and the redaction check of the fixtures | clean |

## Steps to cut the release

1. Merge the release-prep branch into `release/1.1.x` (the coordinating session reviews and merges).
2. The tag `v1.1.2` goes on `38de14ca4219b68d6f0f0a04360adb214f312a75`, the merge of pull request 60, and not on a
   later commit: its tree is that of `75eb35f`, which the gates tested and the tarball was built from.
3. A GitHub release with the notes in `docs/release-notes/v1.1.2.md` (the full list is the
   `[1.1.2]` section of `docs/CHANGELOG.md`), with the tarball and its
   `.sha256` attached: the file the gates ran on, not a new build.
   Publishing is outward-facing and needs the maintainer's go-ahead.

## After 1.0

- ABI: additions only, under soname `.so.1`. `DC_ABI_VERSION` and the soname change only on a
  break.
- Schema: additive within v1 (`schema_version` minor bumps).
- Rule and quirk packs update with each release; system and app directories override them. They
  are never fetched from the network.
- Windows and macOS backends on the same OS-neutral core, planned after 1.0.
