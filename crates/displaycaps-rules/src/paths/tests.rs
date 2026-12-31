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

/// The Plasma golden's display as a Windows endpoint: DWM with HDR on or off, an HDR sink that
/// also takes HLG and HDR10+, and the modes Windows offers in the driver layer.
fn windows(hdr_on: bool) -> Snapshot {
    let mut s = golden("lab-plasma");
    s.environment = None;
    s.endpoints.truncate(1);
    let p = derived(LayerKind::Compositor, 7, "test");
    let e = &mut s.endpoints[0];
    e.id.0 = r"win:DISPLAY\TST0001\5&1&0&UID1".into();
    e.layers.retain(|l| l.layer != LayerKind::Kms);
    let sink = e.sink.as_mut().unwrap();
    sink.video.hdr = Some(Value::measured(
        HdrCapabilities {
            eotfs: vec![Eotf::TraditionalSdr, Eotf::Pq, Eotf::Hlg],
            formats: vec![HdrFormat::Hdr10, HdrFormat::Hlg, HdrFormat::Hdr10Plus],
            ..HdrCapabilities::default()
        },
        p.clone(),
    ));
    sink.video.color_formats = Some(Value::measured(
        vec![ColorFormatSupport {
            format: ColorFormat::Rgb,
            bit_depths: vec![8, 10],
        }],
        p.clone(),
    ));
    let mut offered = known(&sink.video.modes).unwrap().clone();
    offered.truncate(1);
    let desktop = offered[0].clone();
    let mut driver = LayerCapabilities {
        layer: LayerKind::KernelDriver,
        availability: Availability::Read,
        caps: CapabilitySet::default(),
        detail: None,
    };
    driver.caps.modes = Some(Value::measured(offered, p.clone()));
    e.layers.retain(|l| l.layer != LayerKind::KernelDriver);
    e.layers.push(driver);
    for l in &mut e.layers {
        if let Some(LayerDetail::Compositor(c)) = &mut l.detail {
            l.caps.modes = None;
            l.availability = Availability::Read;
            c.compositor = CompositorKind::Dwm;
            c.mode = Some(Value::measured(desktop.clone(), p.clone()));
            c.hdr_enabled = Some(Value::measured(hdr_on, p.clone()));
            c.wide_color_enabled = Some(Value::measured(hdr_on, p.clone()));
            c.max_bpc = Some(Value::measured(10, p.clone()));
            c.hdr_available = Some(Value::measured(true, p.clone()));
            c.composition_bit_depth =
                Some(Value::inferred(if hdr_on { 16 } else { 8 }, p.clone()));
            c.image_description = None;
            c.hdr = hdr_on.then(|| {
                Value::measured(
                    HdrCapabilities {
                        eotfs: vec![Eotf::TraditionalSdr, Eotf::Pq],
                        formats: vec![HdrFormat::Hdr10],
                        ..HdrCapabilities::default()
                    },
                    p.clone(),
                )
            });
        }
    }
    let sets = effective_sets(&s, &s.endpoints[0]);
    s.endpoints[0].effective = sets;
    s
}

#[test]
fn windows_endpoints_get_windows_paths() {
    use PresentationPath as P;
    let depths = |x: &EffectiveSet| -> Vec<u8> {
        known(&x.caps.color_formats).unwrap()[0].bit_depths.clone()
    };
    let hdr = |x: &EffectiveSet| hdr_formats(&x.caps);
    let s = windows(true);
    let e = &s.endpoints[0];
    let kinds: Vec<_> = e.effective.iter().map(|x| x.presentation_path).collect();
    assert_eq!(kinds, P::WINDOWS);
    // HDR on: HDR10 on the flip model with an HDR colour space and in exclusive fullscreen. DWM
    // sends PQ, so HLG goes; HDR10+ isn't vouched for.
    for p in [P::DxgiFlipHdr, P::DxgiExclusiveFullscreen] {
        assert_eq!(hdr(eff(e, p)), [HdrFormat::Hdr10], "{p:?}");
        assert_eq!(depths(eff(e, p)), [8, 10], "{p:?}");
    }
    // SDR paths: with Advanced Color on, DWM composes in FP16, so a 10-bit swap chain keeps its
    // bits; GDI is 8 bits either way.
    for (p, bits) in [(P::DxgiFlip, vec![8, 10]), (P::Gdi, vec![8])] {
        assert!(hdr(eff(e, p)).is_empty(), "{p:?}");
        assert_eq!(depths(eff(e, p)), bits, "{p:?}");
    }
    // The modes are the ones Windows offers.
    let x = eff(e, P::DxgiFlip);
    assert_eq!(known(&x.caps.modes).unwrap().len(), 1);
    assert!(x.limited_by.contains(&Limit {
        layer: LayerKind::KernelDriver,
        field: FieldGroup::Modes
    }));
    assert_eq!(preferred_path(e, None), Some(P::DxgiFlipHdr));
    let sdr = ContentRequest::default();
    assert_eq!(preferred_path(e, Some(&sdr)), Some(P::DxgiFlip));

    // HDR off: every path is SDR, and the compositor is what limits it.
    let s = windows(false);
    let e = &s.endpoints[0];
    for x in &e.effective {
        assert!(hdr(x).is_empty(), "{:?}", x.presentation_path);
        assert!(x.limited_by.contains(&Limit {
            layer: LayerKind::Compositor,
            field: FieldGroup::Hdr
        }));
    }
    // Advanced Color off: composed paths are 8 bits.
    for p in [P::DxgiFlipHdr, P::DxgiFlip, P::Gdi] {
        assert_eq!(depths(eff(e, p)), [8], "{p:?}");
    }
    assert_eq!(depths(eff(e, P::DxgiExclusiveFullscreen)), [8, 10]);

    // Not known whether it is on: nothing is cut, and the set says it is partial.
    let mut s = windows(false);
    dwm(&mut s).composition_bit_depth = None;
    let sets = effective_sets(&s, &s.endpoints[0]);
    let x = sets
        .iter()
        .find(|x| x.presentation_path == P::DxgiFlip)
        .unwrap();
    assert_eq!(depths(x), [8, 10]);
    assert_eq!(x.availability, Availability::Partial);
}

fn dwm(s: &mut Snapshot) -> &mut CompositorOutput {
    s.endpoints[0]
        .layers
        .iter_mut()
        .find_map(|l| match &mut l.detail {
            Some(LayerDetail::Compositor(c)) => Some(c),
            _ => None,
        })
        .unwrap()
}

#[test]
fn another_mode_on_a_composed_windows_path_changes_the_desktop() {
    use crate::recommend::best_mode_for;
    let mut s = windows(false);
    let c = ContentRequest::default();
    let changes = |s: &Snapshot, p| {
        best_mode_for(s, &s.endpoints[0].id, p, &c)
            .unwrap()
            .changes_desktop_mode
    };
    // The desktop runs the one mode Windows offers.
    assert!(!changes(&s, PresentationPath::DxgiFlip));
    if let Some(Value::Known { value: m, .. }) = &mut dwm(&mut s).mode {
        m.refresh_millihz += 5_000;
    }
    assert!(changes(&s, PresentationPath::DxgiFlip));
    assert!(!changes(&s, PresentationPath::DxgiExclusiveFullscreen));
}

#[test]
fn windows_reports_name_the_display_driver_and_hdr_off() {
    use crate::query::{Answer, can_show};
    let want = |hdr| ContentRequest {
        hdr: Some(hdr),
        ..ContentRequest::default()
    };
    let path = PresentationPath::DxgiFlipHdr;
    let s = windows(false);
    let e = &s.endpoints[0];
    let c = want(HdrFormat::Hdr10);
    let r = report(&s, e, eff(e, path), Some(&c));
    let kinds: Vec<_> = r.hops.iter().map(|h| h.kind).collect();
    assert!(kinds.contains(&HopKind::DisplayDriver) && !kinds.contains(&HopKind::KmsDriver));
    let hop = r
        .hops
        .iter()
        .find(|h| h.kind == HopKind::Compositor)
        .unwrap();
    assert_eq!(
        hop.losses[0].finding.as_ref().map(|f| f.0.as_str()),
        Some("HDR_AVAILABLE_NOT_ENABLED")
    );
    assert!(matches!(
        can_show(&s, &e.id, path, &c),
        Answer::No {
            hop: HopKind::Compositor,
            ..
        }
    ));
    // Windows offers no HDR switch for the display: no advice to turn on what isn't there.
    let mut none = s.clone();
    dwm(&mut none).hdr_available = Some(Value::measured(
        false,
        derived(LayerKind::Compositor, 7, "test"),
    ));
    let e2 = &none.endpoints[0];
    let r = report(&none, e2, eff(e2, path), Some(&c));
    let hop = r
        .hops
        .iter()
        .find(|h| h.kind == HopKind::Compositor)
        .unwrap();
    assert_eq!(hop.losses[0].finding, None);
    // Exclusive fullscreen isn't composed.
    let x = eff(e, PresentationPath::DxgiExclusiveFullscreen);
    let r = report(&s, e, x, None);
    assert!(r.hops.iter().all(|h| h.kind != HopKind::Compositor));

    let s = windows(true);
    let e = &s.endpoints[0];
    assert_eq!(can_show(&s, &e.id, path, &c), Answer::Yes);
    // Nothing states whether Windows passes HDR10+ on: unknown, not no.
    let plus = want(HdrFormat::Hdr10Plus);
    assert!(matches!(
        can_show(&s, &e.id, path, &plus),
        Answer::Unknown(_)
    ));
}
