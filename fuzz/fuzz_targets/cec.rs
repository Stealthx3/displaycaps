// SPDX-License-Identifier: LGPL-2.1-or-later
//! CEC facts (`commands/displaycaps-cec.json` in fixtures) through the sink chain layer of two
//! HDMI endpoints: adapter matching and receivers in the chain.
#![no_main]

use libfuzzer_sys::fuzz_target;

fuzz_target!(|data: &[u8]| {
    displaycaps_backends::fuzzing::cec(data);
});
