// SPDX-License-Identifier: LGPL-2.1-or-later
//! Analysis: an arbitrary snapshot (JSON) goes through effective sets, path reports, content
//! queries, recommendations and the bundled rules without panicking. Input: snapshot JSON; a NUL
//! byte, then content-request JSON, gives the application's content.
#![no_main]

use displaycaps_model::{ContentRequest, PresentationPath, Snapshot};
use displaycaps_rules::RuleSet;
use libfuzzer_sys::fuzz_target;

fuzz_target!(|data: &[u8]| {
    let (snap, content) = match data.iter().position(|b| *b == 0) {
        Some(i) => (&data[..i], Some(&data[i + 1..])),
        None => (data, None),
    };
    let Ok(mut s) = serde_json::from_slice::<Snapshot>(snap) else {
        return;
    };
    if let Some(c) = content.and_then(|c| serde_json::from_slice::<ContentRequest>(c).ok()) {
        s.content = Some(c);
    }
    let previous = s.clone();
    displaycaps_rules::analyze(&mut s, Some(&previous), &RuleSet::bundled());
    let c = s.content.clone().unwrap_or_default();
    for e in &s.endpoints {
        for p in PresentationPath::ALL {
            let _ = displaycaps_rules::query::can_show(&s, &e.id, p, &c);
            let _ = displaycaps_rules::recommend::best_mode_for(&s, &e.id, p, &c);
        }
    }
});
