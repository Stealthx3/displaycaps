# Vendored test data

## `icecaps-edid/`: IceCaps' shared EDID parity set, version 1.2

- **Source:** the `parity/` folder of IceCaps (`Stealthx3/icecaps`, LGPL-2.1-or-later), copied
  unchanged at commit `a421b820219204f90de1b09867a8bcbcae3dccee` (set 1.2: 23 vectors; 1.2 adds the
  edges of the HDMI latency range, raw 1, 251, 252 and 254).
- **What it checks:** AudioCaps and DisplayCaps each carry their own copy of AudioCaps' EDID parser.
  These vectors keep the copies reading every EDID the same way, the sink key included, so the
  bundle can join a display and its HDMI audio sink. The folder's own `README.md` describes the set.
- **Runner:** `crates/displaycaps-parse/tests/icecaps_parity.rs`, adapted from AudioCaps' runner and
  IceCaps' DisplayCaps adapter. It checks every vector against `manifest.json`'s SHA-256 and length,
  turns `parse_edid`'s answer and the sink key into the facts, and compares them with `expected/`,
  allowing only this library's lines in `known-differences.tsv`.
- **Updating:** copy the new `parity/` over this folder unchanged, then record the new commit here.
  Don't edit the files here: a fix to the set belongs in IceCaps.
