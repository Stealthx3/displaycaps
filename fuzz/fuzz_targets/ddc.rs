// SPDX-License-Identifier: LGPL-2.1-or-later
//! DDC/CI facts (`commands/displaycaps-ddc.json` in fixtures) through the sink chain layer:
//! reply parsing, capabilities strings and feature matching.
#![no_main]

use libfuzzer_sys::fuzz_target;

fuzz_target!(|data: &[u8]| {
    displaycaps_backends::fuzzing::ddc(data);
});
