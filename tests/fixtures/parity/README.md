# Sample EDIDs

EDIDs that unit tests, the fuzz corpus and the lab oracles (`scripts/oracles.sh`) read.

| File | What it is |
| --- | --- |
| `edid/hisense-55qd5n.bin`, `qemu-virtual.bin`, `samsung-lc34g55t.bin`, `lg-fhd.bin` | Redacted EDIDs (serial bytes zeroed, checksum fixed) copied from AudioCaps v1.0.0's committed fixtures |
| `edid/synthetic-*.bin` | The Hisense EDID with made-up serials (numeric, string descriptor, both), an invalid manufacturer id, or no name. Not real devices |

Until 1.1 these were the sink-key parity vectors, checked against what AudioCaps v1.0.0 reported.
That check is now IceCaps' shared parity set in `tests/parity/icecaps-edid/`, which AudioCaps runs
too.
