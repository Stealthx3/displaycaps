# Shared EDID parity vectors

One set of EDIDs that AudioCaps and DisplayCaps must read identically, with the expected answers.
Both libraries carry their own copy of AudioCaps' EDID parser (copy, then keep separately; no shared
crate), and IceCaps links a display, its HDMI audio sink and its CEC device on what those copies
report. These vectors keep the copies honest (IceCaps plan, *Keeping the copies honest*).

| Path | What it is |
| --- | --- |
| `edid/<name>.bin` | The vectors: raw EDID bytes |
| `expected/<name>.json` | The expected answers, schema `icecaps-parity-edid-facts-v1` (`schema/`) |
| `manifest.json` | Set id and version, and per vector: SHA-256, length, result, where it came from, what was changed |
| `known-differences.tsv` | Differences filed as bugs; the runner fails on any other, and on a line that no longer differs |

## Where the vectors come from

Version 1: only from files already committed in AudioCaps (v1.1.3), DisplayCaps (v1.0.0) and icesuite-lab
(`cbf8057`), listed in `tools/parity/sources.json`, so nothing new about anyone's hardware enters
the set. Two changes are made, both removals:

- a real monitor's model name becomes a placeholder (`TV A`; DisplayCaps' workstation monitors are
  already `MONITOR A` and `MONITOR B` at the source), with the checksum fixed: the owner's rule of
  12 December for goldens, which keeps the bytes the tests need (manufacturer, product, blocks);
- `build.py` refuses a real device's EDID that still carries a serial. Only the `synthetic-*`
  vectors carry serials, and theirs are made up (DisplayCaps' sink-key vectors).

The vector names say what each EDID is, not whose it is.

**Set version 1.1** (coordinator's call, 25 Dec, the owner's veto open) adds seven synthetic vectors
for what no committed fixture has: the HDMI latency fields (P3's audio-video sync reads them;
progressive only, progressive plus interlaced, and the "not supported" and "not given" raw values),
a truncated CTA data block collection, a missing extension block, and the `too_short` and
`bad_header` errors. Each is made from `tv-hdmi` by one transform in `tools/parity/synth.py`, is
named `synthetic-…`, and its manifest entry gives `"synthetic": true`, its `base` and the transform.
Their values are made up.

**Set version 1.2** (31 Dec, refinement C-06) adds the edges of the HDMI latency range, where both
libraries once turned reserved values into 502 to 506 ms: `synthetic-latency-limits` (raw 251, the
largest defined value, and raw 1, which states 0 ms) and `synthetic-latency-reserved` (raw 252 and 254,
which give no latency). No earlier vector changes. Their expected latencies are written by hand under
`expect` in `tools/parity/sources.json`, and `build.py` stops if the reference decoder gives others.
The range (0 not given, 1 to 251, 252 to 254 reserved, 255 not supported) comes from AudioCaps' 1.1.4
notes, not from the text of HDMI 1.4b itself, which was not at hand. `edid-decode` agrees at the edges:
its conformity check accepts 251 and calls 252 and 254 invalid. It prints a number for those two all
the same (505 and 509 ms), so `oracle-check.sh` reads its verdict as well as the number.

## Where the expected answers come from

`tools/parity/edid_facts.py` is a reference decoder written from VESA E-EDID 1.4, CTA-861-H and the
HDMI 1.4b and 2.1 vendor blocks, not from either library, so the answers are a third opinion. The one
value the libraries define themselves, the sink key, follows AudioCaps' definition, quoted in the
decoder. `tools/parity/oracle-check.sh` checks the expected answers against `edid-decode` in the lab
for every field it prints.

## The facts (schema `icecaps-parity-edid-facts-v1`)

- `result`: `ok`, or why the bytes were refused (`empty`, `too_short`, `bad_header`).
- `identity`: EDID version, manufacturer id and PNP code, product code, week and year, model name,
  sink key.
- `structure`: length, announced and missing extensions, base checksum, extension tags, and per CTA
  block its revision, checksum, basic audio, truncation, vendor OUIs and extended tags.
- `audio`: every SAD (raw bytes, format, channels, rates, LPCM depths, bit rate) and the speaker
  allocation.
- `hdmi` and `hdmi_forum`: CEC physical address, AI, TMDS limit, video and audio latency; HDMI Forum
  version, TMDS limit, SCDC and FRL rate.

**Interlaced latency is left out on purpose.** The HDMI block can carry a second pair for interlaced
video. Neither library reports it, the facts have no field for it, and `synthetic-latency-interlaced`
only checks that a parser still reads the progressive pair when both are there. The audio-video sync
answer is therefore for progressive output; an app that outputs interlaced video must not use it.

Video timings, colour and HDR are not in version 1: DisplayCaps' video additions reach AudioCaps
only with the back-port (AudioCaps 1.3, P1), and the vectors that back-port must pass are added as
version 2 of the set then.

## Running them

In IceCaps (lab guest): `cargo test -p icecaps-parity`, or `cargo run -p icecaps-parity` for the
report (`--facts DIR` writes each library's facts per vector). `python3 tools/parity/build.py
--check` checks that the expected answers and the manifest match the vectors.

In AudioCaps' and DisplayCaps' CI (each library's own work): fetch `parity/` from a pinned IceCaps
commit, check each file against `manifest.json`'s SHA-256, turn the library's own parse of every
vector into the facts above (IceCaps' `crates/icecaps-parity/src/facts.rs` reads either library's
`Edid` and can be copied), and compare with `expected/`, allowing only the lines of
`known-differences.tsv` for that library. A drift then fails the library's own build, not only
IceCaps'.

## Changing the set

Add the source to `tools/parity/sources.json` (a file already committed in one of the three
repositories), run `tools/parity/export-sources.sh` on the host (it only runs `git show` in those
checkouts), then `python3 tools/parity/build.py` in the lab, or add a synthetic vector under `synthetic` (a transform in `synth.py` over a vector already in the set), and bump `SET_VERSION` in `build.py`
when an existing vector or the schema changes. Libraries move their pin when they are ready.
