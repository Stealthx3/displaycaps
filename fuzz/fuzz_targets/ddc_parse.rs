// SPDX-License-Identifier: LGPL-2.1-or-later
//! The bytes a monitor sends over DDC/CI: Get VCP Feature replies, capabilities fragments and
//! capabilities strings.
#![no_main]

use libfuzzer_sys::fuzz_target;

fuzz_target!(|data: &[u8]| {
    displaycaps_backends::fuzzing::ddc_parse(data);
});
