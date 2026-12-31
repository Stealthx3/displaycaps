<!-- SPDX-License-Identifier: LGPL-2.1-or-later -->
<!-- Adapted from AudioCaps v1.0.0 (commit 24ef6cd) docs/RELEASE.md. -->
# Release 1.1.1 (Linux)

Status: **prepared, all gates passed on 2026-12-31**, not tagged and not published. Both need the maintainer's
go-ahead. Release notes: `docs/release-notes/v1.1.1.md`.

A privacy release from the `v1.1.0` commit, with only the capture fixes; Windows and schema 1.2 stay on
`main` for 1.2.

Previous release: 1.1.0, published 2026-12-30 as
[`v1.1.0`](https://github.com/Stealthx3/displaycaps/releases/tag/v1.1.0) (tag on `b69e0c2`;
SHA-256 of the tarball `0dc99f87fb4cefb2de2d55e37caa489558164d9dac10c93fc1e556a09ec0616d`).

## What ships

`displaycaps-1.1.1-linux-x86_64.tar.gz` (built by `scripts/build-portable.sh` and
`scripts/package-release.sh`), with a `.sha256` file:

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
| `scripts/gate-examples.sh`: C, C++, Python and C# give identical output on five fixtures; header current; soname; exports; valgrind | passed |
| `scripts/gate-sandbox.sh check`: Flatpak on GNOME, Plasma and Sway; strict snap on Ubuntu 24.04 (results in `packaging/README.md`) | passed: 18 Flatpak runs on the three desktops, 4 snap runs |
| `scripts/check-passive.sh`: a capture and a probe under strace in a GNOME, Plasma and Sway session change nothing on screen; the captures hold no serial | passed, see below |
| `scripts/package-release.sh`: the tarball builds; the C example built against the shipped files matches the in-tree build | passed |
| CI (`.github/workflows/ci.yml`): fmt, clippy, tests, header check on ubuntu-latest | passed ([run 52995456765](https://github.com/Stealthx3/displaycaps/actions/runs/52995456765)) |
| PII scan of the tree and the redaction check of the fixtures | clean |

The gates ran on commit `ba14023`, in the lab, on the build that ships (Flatpak and snap
ran it before its debug symbols were stripped). After it only this page and the decision log
changed; neither is in the tarball.

- **Tarball:** `displaycaps-1.1.1-linux-x86_64.tar.gz`, 6,212,253 bytes, SHA-256
  `3a1c489e8c7c559f9e3ba838b3f9b716383a2b4d56d7540dbb0bbc82c1e353ad`. A new build gives another checksum, so this file is
  the one to publish.
- **Passive check:** `capture`, `probe` and a `watch` during a real change of scale, on GNOME, Plasma and Sway; on Plasma
  with X11 `capture` and a `watch` during a mode change. Five wrong commands were tried first (missing, failing, wrong
  option, opening I2C, forcing a probe) and one harmless one; the check failed and passed as it should.
- **Serials in captures:** the virtual monitor has none, so it got an invented EDID with a number and a text serial for
  the test. The desktop's own tools showed the text one on GNOME and Sway, and both in hex
  on Plasma with X11. None of the four captures holds either
  one, as text, in hex or as bytes, nor the guest's name, network addresses or machine id.
- **Not covered:** a real monitor or graphics card. The lab has only virtual ones.

## Steps to cut the release

1. Merge the release-prep branch into `release/1.1.x` (the coordinating session reviews and merges).
2. The coordinating session tags `v1.1.1` on that `release/1.1.x` commit and pushes the tag.
3. A GitHub release with the notes in `docs/release-notes/v1.1.1.md` (the full list is the
   `[1.1.1]` section of `docs/CHANGELOG.md`), with the tarball and its
   `.sha256` attached: the file named above, not a new build.
   Publishing is outward-facing and needs the maintainer's go-ahead.

## After 1.0

- ABI: additions only, under soname `.so.1`. `DC_ABI_VERSION` and the soname change only on a
  break.
- Schema: additive within v1 (`schema_version` minor bumps).
- Rule and quirk packs update with each release; system and app directories override them. They
  are never fetched from the network.
- Windows and macOS backends on the same OS-neutral core, planned after 1.0.
