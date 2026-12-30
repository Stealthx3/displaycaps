# Vendored test data

## `icecaps-edid/`: IceCaps' shared EDID parity set, version 1.1

- **Source:** the `parity/` folder of IceCaps (`Stealthx3/icecaps`, LGPL-2.1-or-later), copied
  unchanged at commit `3bca7745ec34cfee2839a795785a78bc911734c3` (set 1.1: 21 vectors, 7 of them
  synthetic). AudioCaps carries the same set at the same commit.
- **What it checks:** AudioCaps and DisplayCaps each carry their own copy of AudioCaps' EDID parser.
  These vectors keep the copies reading every EDID the same way, the sink key included, so the
  bundle can join a display and its HDMI audio sink. The folder's own `README.md` describes the set.
- **Runner:** `crates/displaycaps-parse/tests/icecaps_parity.rs`, adapted from AudioCaps' runner and
  IceCaps' DisplayCaps adapter. It checks every vector against `manifest.json`'s SHA-256 and length,
  turns `parse_edid`'s answer and the sink key into the facts, and compares them with `expected/`,
  allowing only this library's lines in `known-differences.tsv`.
- **Updating:** copy the new `parity/` over this folder unchanged, then record the new commit here.
  Don't edit the files here: a fix to the set belongs in IceCaps.
