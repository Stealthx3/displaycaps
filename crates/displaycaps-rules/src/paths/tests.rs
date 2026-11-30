// SPDX-License-Identifier: LGPL-2.1-or-later
//! Effective sets and path reports over the lab goldens and hand-built endpoints.

use super::*;

fn golden(name: &str) -> Snapshot {
    let p = format!(
        "{}/../../tests/fixtures/{name}.snapshot.json",
        env!("CARGO_MANIFEST_DIR")
    );
    serde_json::from_str(&std::fs::read_to_string(p).unwrap()).unwrap()
}

fn eff(e: &Endpoint, p: PresentationPath) -> &EffectiveSet {
    e.effective
        .iter()
        .find(|x| x.presentation_path == p)
        .unwrap()
}

#[test]
fn lab_desktops_get_a_set_per_path() {
    // Sway's compositor layer is partial (wlroots without color management states no HDR).
    for (name, x11, partial) in [
        ("lab-gnome", false, false),
        ("lab-plasma", false, false),
        ("lab-sway", false, true),
        ("lab-plasma-x11", true, false),
    ] {
        let read = if partial {
            Availability::Partial
        } else {
            Availability::Read
        };
        let mut s = golden(name);
        for i in 0..s.endpoints.len() {
            let sets = effective_sets(&s, &s.endpoints[i]);
            s.endpoints[i].effective = sets;
        }
        let e = &s.endpoints[0];
        assert_eq!(e.effective.len(), 4, "{name}");
        // The compositor tells the session apart where the capture has no environment.
        let w = eff(e, PresentationPath::Wayland);
        let x = eff(e, PresentationPath::X11);
        if x11 {
            assert!(
                matches!(w.availability, Availability::Unknown { .. }),
                "{name}"
            );
            assert_eq!(x.availability, read, "{name}");
        } else {
            assert_eq!(w.availability, read, "{name}");
            // Xwayland, when the compositor runs it.
            assert_eq!(x.availability, Availability::Partial, "{name}");
        }
        assert!(
            matches!(
                eff(e, PresentationPath::DirectKms).availability,
                Availability::Unknown { .. }
            ),
            "{name}: a compositor holds DRM master"
        );
        // The virtual display's modes come from KMS (with the sink's flags); depth capped at the
        // compositor's 8 bits.
        let set = if x11 { x } else { w };
        let modes = set.caps.modes.as_ref().unwrap().known().unwrap();
        assert!(modes.iter().any(|m| m.width == 1280 && m.height == 800));
        let cf = set.caps.color_formats.as_ref().unwrap().known().unwrap();
        assert!(
            cf.iter().all(|c| c.bit_depths.iter().all(|d| *d <= 8)),
            "{name}"
        );
        // SDR-only paths: no HDR, default colorimetry only.
        if let Some(h) = set.caps.hdr.as_ref().and_then(|h| h.known()) {
            assert!(h.formats.is_empty(), "{name}");
        }
        // A disconnected second head gets nothing.
        if let Some(e2) = s.endpoints.get(1) {
            assert!(e2.sink.is_none() && e2.effective.is_empty());
        }
    }
}

#[test]
fn reports_list_hops_in_order_with_the_link() {
    let mut s = golden("lab-sway");
    let e = s.endpoints[0].clone();
    let sets = effective_sets(&s, &e);
    s.endpoints[0].effective = sets;
    let e = &s.endpoints[0];
    let r = report(&s, e, eff(e, PresentationPath::Wayland), None);
    let kinds: Vec<_> = r.hops.iter().map(|h| h.kind).collect();
    assert_eq!(
        kinds,
        [
            HopKind::Application,
            HopKind::Renderer,
            HopKind::Compositor,
            HopKind::KmsDriver,
            HopKind::Link,
            HopKind::Sink
        ]
    );
    assert_eq!(r.hops[4].label, "virtual");
    assert_eq!(r.bottleneck, None);
    // 23.976 fps content on the 75 Hz desktop: a refresh loss at KMS, which becomes the
    // bottleneck; HDR10 content is tone-mapped to SDR on plain Wayland.
    let c = ContentRequest {
        width: Some(1280),
        height: Some(720),
        frame_rate_millihz: Some(23_976),
        hdr: Some(HdrFormat::Hdr10),
        bit_depth: Some(10),
        ..ContentRequest::default()
    };
    let r = report(&s, e, eff(e, PresentationPath::Wayland), Some(&c));
    let renderer = &r.hops[1];
    assert!(renderer.losses.iter().any(|l| l.kind == LossKind::Hdr));
    // The depth cut belongs to the hop that makes it (max bpc 8 at KMS), counted once.
    assert!(renderer.losses.iter().all(|l| l.kind != LossKind::BitDepth));
    assert_eq!(r.bottleneck, Some(1));
    let kms = &r.hops[3];
    assert!(kms.losses.iter().any(|l| l.kind == LossKind::Refresh));
    let depth: usize = r
        .hops
        .iter()
        .map(|h| {
            h.losses
                .iter()
                .filter(|l| l.kind == LossKind::BitDepth)
                .count()
        })
        .sum();
    assert!(depth <= 1, "{r:?}");
}

#[test]
fn rates() {
    assert!(same_rate(75_000, 74_994));
    assert!(!same_rate(24_000, 23_976));
    assert!(rate_fits(23_976, 23_976));
    assert!(rate_fits(47_952, 23_976));
    assert!(rate_fits(119_880, 23_976));
    assert!(!rate_fits(24_000, 23_976));
    assert!(!rate_fits(60_000, 23_976));
    assert!(rate_fits(60_000, 30_000));
    assert!(!rate_fits(59_940, 30_000));
    assert!(!rate_fits(60_000, 0));
}
