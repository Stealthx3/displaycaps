// SPDX-License-Identifier: LGPL-2.1-or-later
//! `.Xauthority` files, asked for a local display, a remote one and one of any address.
#![no_main]

use displaycaps_parse::xauthority::{FAMILY_INTERNET, FAMILY_INTERNET6, FAMILY_LOCAL, mit_cookie};
use libfuzzer_sys::fuzz_target;

fuzz_target!(|data: &[u8]| {
    for (family, address) in [
        (FAMILY_LOCAL, &b"host"[..]),
        (FAMILY_INTERNET, &[192, 0, 2, 1]),
        (FAMILY_INTERNET6, &[]),
    ] {
        if let Some(c) = mit_cookie(data, family, address, b"0") {
            assert!(!c.is_empty() && c.len() <= data.len());
        }
    }
});
