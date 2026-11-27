// SPDX-License-Identifier: LGPL-2.1-or-later
//! Decode facts (`commands/displaycaps-decode.json` in fixtures) through the whole decode layer:
//! device matching, driver gaps, profile mapping and unions.
#![no_main]

use libfuzzer_sys::fuzz_target;

fuzz_target!(|data: &[u8]| {
    displaycaps_backends::fuzzing::decode(data);
});
