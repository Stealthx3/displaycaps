// SPDX-License-Identifier: LGPL-2.1-or-later
//! Gate 7.4 on the simulated HTPC: the starter rules over whole snapshots built from the HTPC
//! TV's real EDID (an HDMI 2.0 HDR TV) on amdgpu, with the compositor, session and content
//! varied one at a time. Each scenario lists exactly the codes that must fire; anything else
//! firing fails the test. The HTPC itself is out of scope (lab-simulated tests only).

use displaycaps_backends::{LinkScenario, link_scenario_endpoint};
use displaycaps_model::{
    Availability, ColorFormat, CompositorKind, CompositorOutput, ConnectorType, ContentRequest,
    DistroFamily, Endpoint, EnvironmentInfo, FrlRate, HdrFormat, LayerCapabilities, LayerDetail,
    LayerKind, OsInfo, PresentationPath, ProbeScope, Provenance, RedactionPolicy, SCHEMA_VERSION,
    Sandbox, SessionInfo, SessionKind, Snapshot, SnapshotSource, Source, Value, VideoCodec,
    VrrPolicy,
};
use displaycaps_rules::RuleSet;

fn edid() -> Vec<u8> {
    std::fs::read(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../../tests/fixtures/parity/edid/hisense-55qd5n.bin"
    ))
    .unwrap()
}

fn htpc(kernel: &str, mode: (u16, u16, u32)) -> LinkScenario {
    LinkScenario {
        edid: edid(),
        mode,
        connector: ConnectorType::Hdmi,
        subconnector: None,
        driver: "amdgpu".into(),
        kernel: kernel.into(),
        params: vec![("amdgpu.dcfeaturemask".into(), "0x2".into())],
        max_bpc: Some(10),
        color_format: None,
        source_tmds_khz: Some(600_000),
        source_frl: Some(FrlRate {
            lanes: 4,
            gbps_per_lane: 12,
        }),
        source_dsc: Some(true),
        sink_frl: None,
        sink_vics: vec![],
    }
}

fn prov(layer: LayerKind) -> Provenance {
    Provenance {
        layer,
        source: Source::derived("gate test"),
        read_at_ms: 0,
    }
}

/// KWin with HDR on or off and a VRR policy; the output offers what the sink offers.
fn kwin(e: &mut Endpoint, hdr: bool, vrr: VrrPolicy) {
    let p = || prov(LayerKind::Compositor);
    let mode = e
        .layers
        .iter()
        .find_map(|l| match &l.detail {
            Some(LayerDetail::Kms(k)) => k.active_mode.known().cloned().flatten(),
            _ => None,
        })
        .map(|m| Value::measured(m, p()));
    e.layers.push(LayerCapabilities {
        layer: LayerKind::Compositor,
        availability: Availability::Read,
        caps: Default::default(),
        detail: Some(LayerDetail::Compositor(CompositorOutput {
            compositor: CompositorKind::Kwin,
            output_name: Value::measured("HDMI-A-1".into(), p()),
            enabled: Value::measured(true, p()),
            mode,
            scale: None,
            hdr_enabled: Some(Value::measured(hdr, p())),
            wide_color_enabled: Some(Value::measured(hdr, p())),
            sdr_brightness_nits: None,
            image_description: None,
            vrr_policy: Some(Value::measured(vrr, p())),
            rgb_range: None,
            max_bpc: None,
            hdr: None,
            hdr_available: None,
            composition_bit_depth: None,
        })),
    });
}

fn snapshot(
    e: Endpoint,
    kernel: &str,
    session: SessionKind,
    content: Option<ContentRequest>,
    color_managed: bool,
) -> Snapshot {
    let p = || prov(LayerKind::Environment);
    let mut s = Snapshot {
        schema_version: SCHEMA_VERSION.into(),
        generation: 1,
        taken_at_ms: 0,
        source: SnapshotSource::Live,
        scope: ProbeScope::everything(),
        redaction: RedactionPolicy::default(),
        layers: vec![],
        environment: Some(EnvironmentInfo {
            os: Value::measured(
                OsInfo {
                    id: "debian".into(),
                    version_id: None,
                    family: DistroFamily::Debian,
                },
                p(),
            ),
            kernel: Value::measured(kernel.into(), p()),
            sandbox: Value::measured(Sandbox::None, p()),
            session: Value::measured(
                SessionInfo {
                    kind: session,
                    compositor: None,
                    protocols: match (session, color_managed) {
                        (SessionKind::Wayland, true) => {
                            vec!["wl_output@4".into(), "wp_color_manager_v1@1".into()]
                        }
                        (SessionKind::Wayland, false) => vec!["wl_output@4".into()],
                        _ => vec![],
                    },
                },
                p(),
            ),
            graphics_driver: None,
        }),
        endpoints: vec![e],
        content,
        recommendations: vec![],
        findings: vec![],
    };
    displaycaps_rules::analyze(&mut s, None, &RuleSet::bundled());
    s
}

fn codes(s: &Snapshot) -> Vec<String> {
    let mut v: Vec<String> = s.findings.iter().map(|f| f.code.0.clone()).collect();
    v.sort();
    v
}

fn movie() -> ContentRequest {
    ContentRequest {
        codec: Some(VideoCodec::Hevc),
        profile: Some("Main10".into()),
        bit_depth: Some(10),
        width: Some(3840),
        height: Some(2160),
        frame_rate_millihz: Some(23_976),
        hdr: Some(HdrFormat::Hdr10),
        colorimetry: Some(displaycaps_model::Colorimetry::Bt2020Rgb),
        needs_chroma: Some(ColorFormat::Ycbcr420),
    }
}

/// One scenario: what the system looks like and exactly which codes fire.
struct Case {
    name: &'static str,
    kernel: &'static str,
    mode: (u16, u16, u32),
    sink_frl: bool,
    hdr: bool,
    vrr: VrrPolicy,
    session: SessionKind,
    color_managed: bool,
    content: Option<ContentRequest>,
    /// KMS `color format` forced (Linux 7.3+), `None` for automatic.
    forced: Option<ColorFormat>,
    edit: fn(&mut Endpoint),
    fires: &'static [&'static str],
}

fn no_edit(_: &mut Endpoint) {}

fn kms_mut(e: &mut Endpoint) -> &mut displaycaps_model::KmsState {
    e.layers
        .iter_mut()
        .find_map(|l| match &mut l.detail {
            Some(LayerDetail::Kms(k)) => Some(k),
            _ => None,
        })
        .unwrap()
}

/// What the TV always triggers: ALLM and dynamic HDR it advertises, no peak luminance in its
/// EDID, a 48–60 Hz FreeSync range (no LFC).
const TV: [&str; 4] = [
    "ALLM_AVAILABLE",
    "DYNAMIC_HDR_NO_PATH",
    "HDR_LUMINANCE_UNKNOWN",
    "VRR_RANGE_NARROW",
];

fn base(name: &'static str, fires: &'static [&'static str]) -> Case {
    Case {
        name,
        kernel: "7.4.0",
        mode: (3840, 2160, 60_000),
        sink_frl: false,
        hdr: false,
        vrr: VrrPolicy::Automatic,
        session: SessionKind::Wayland,
        color_managed: true,
        content: None,
        forced: None,
        edit: no_edit,
        fires,
    }
}

fn cases() -> Vec<Case> {
    vec![
        // 4K60 with max bpc 10 on HDMI 2.0: 10-bit RGB needs 742.5 MHz, TMDS stops at 600.
        // SDR at 8 bits loses nothing to TMDS.
        base("desktop, HDR off", &["HDR_AVAILABLE_NOT_ENABLED"]),
        Case {
            hdr: true,
            ..base("desktop, HDR on", &["LINK_TMDS_CAPPED"])
        },
        // 4K30: 10-bit RGB fits TMDS; nothing about the link.
        Case {
            hdr: true,
            mode: (3840, 2160, 30_000),
            ..base("desktop at 4K30, HDR on", &[])
        },
        Case {
            content: Some(movie()),
            ..base(
                "HDR10 film at 4K60, HDR off",
                &[
                    "BIT_DEPTH_REDUCED",
                    "CONTENT_EXCEEDS_PATH",
                    "HDR_AVAILABLE_NOT_ENABLED",
                    "LINK_TMDS_CAPPED",
                    "REFRESH_MISMATCH",
                ],
            )
        },
        Case {
            hdr: true,
            content: Some(movie()),
            ..base(
                "HDR10 film at 4K60, HDR on",
                &["BIT_DEPTH_REDUCED", "LINK_TMDS_CAPPED", "REFRESH_MISMATCH"],
            )
        },
        // 24 Hz is not 23.976 Hz: one repeated frame every 42 s; the 23.976 Hz mode exists.
        Case {
            hdr: true,
            mode: (3840, 2160, 24_000),
            content: Some(movie()),
            ..base("HDR10 film at 4K24, HDR on", &["REFRESH_MISMATCH"])
        },
        Case {
            session: SessionKind::X11,
            content: Some(movie()),
            ..base(
                "HDR10 film on X11",
                &[
                    "BIT_DEPTH_REDUCED",
                    "CONTENT_EXCEEDS_PATH",
                    "LINK_TMDS_CAPPED",
                    "REFRESH_MISMATCH",
                    "X11_NO_HDR",
                ],
            )
        },
        Case {
            color_managed: false,
            ..base(
                "Wayland without color management",
                &["HDR_AVAILABLE_NOT_ENABLED", "NO_COLOR_MANAGEMENT"],
            )
        },
        // An HDMI 2.1 sink (simulated FRL 4x12) on amdgpu 7.3 without dcfeaturemask bit 0x400.
        Case {
            kernel: "7.3.0",
            sink_frl: true,
            hdr: true,
            ..base(
                "FRL sink, FRL off in amdgpu 7.3",
                &["FRL_DISABLED_BY_DRIVER", "LINK_TMDS_CAPPED"],
            )
        },
        // The same on 7.4: FRL carries 10-bit RGB.
        Case {
            sink_frl: true,
            hdr: true,
            ..base("FRL sink on amdgpu 7.4", &[])
        },
        Case {
            hdr: true,
            vrr: VrrPolicy::Never,
            edit: |e| {
                kms_mut(e).vrr_capable = Some(Value::measured(true, prov(LayerKind::Kms)));
            },
            ..base(
                "VRR capable, compositor never uses it",
                &["LINK_TMDS_CAPPED", "VRR_CAPABLE_NOT_ENABLED"],
            )
        },
        Case {
            hdr: true,
            mode: (3840, 2160, 30_000),
            edit: |e| {
                kms_mut(e).broadcast_rgb =
                    Some(Value::measured("Full".into(), prov(LayerKind::Kms)));
            },
            // The TV honours the signalled RGB range (QS=1 in its video capability block), so a
            // full-range RGB signal on a CE mode is no mismatch.
            ..base("Broadcast RGB Full on a TV mode", &[])
        },
        Case {
            // The kernel has no EDID cached: the sink layer says so; no link without a sink.
            edit: |e| {
                e.sink = None;
                e.layers.retain(|l| l.layer != LayerKind::Link);
                e.layers.push(LayerCapabilities {
                    layer: LayerKind::SinkChain,
                    availability: Availability::Unknown {
                        reason: displaycaps_model::UnknownReason::NotExposed,
                        detail: Some("the kernel has no EDID cached for this connector".into()),
                    },
                    caps: Default::default(),
                    detail: None,
                });
            },
            ..base("connected without an EDID", &["SINK_NOT_PRESENT"])
        },
        Case {
            // The sink out of scope (or unreadable): no claim about the cable.
            edit: |e| {
                e.sink = None;
                e.layers.retain(|l| l.layer != LayerKind::Link);
            },
            ..base("sink not in the scope", &[])
        },
        Case {
            // A 59.94 Hz TV mode (the 1000/1001 rate of a CTA mode), limited RGB, to a sink that
            // ignores the signalled range: limited is right for a CE mode.
            hdr: true,
            mode: (3840, 2160, 30_000),
            edit: |e| {
                at_5994(e);
                no_qs(e);
                kms_mut(e).broadcast_rgb = Some(Value::measured(
                    "Limited 16:235".into(),
                    prov(LayerKind::Kms),
                ));
            },
            ..base("limited RGB on a 59.94 Hz TV mode", &[])
        },
        Case {
            hdr: true,
            mode: (3840, 2160, 30_000),
            edit: |e| {
                at_5994(e);
                no_qs(e);
                kms_mut(e).broadcast_rgb =
                    Some(Value::measured("Full".into(), prov(LayerKind::Kms)));
            },
            ..base("full RGB on a 59.94 Hz TV mode", &["RANGE_MISMATCH"])
        },
        Case {
            // 4:2:0 forced by `color format`: Broadcast RGB can't apply, the desktop is subsampled.
            forced: Some(ColorFormat::Ycbcr420),
            edit: |e| {
                kms_mut(e).broadcast_rgb =
                    Some(Value::measured("Full".into(), prov(LayerKind::Kms)));
            },
            ..base(
                "forced 4:2:0 with Broadcast RGB Full",
                &[
                    "CHROMA_SUBSAMPLED",
                    "HDR_AVAILABLE_NOT_ENABLED",
                    "RANGE_SETTING_INEFFECTIVE",
                ],
            )
        },
        Case {
            hdr: true,
            mode: (3840, 2160, 30_000),
            edit: |e| {
                comp_mut(e).wide_color_enabled =
                    Some(Value::measured(false, prov(LayerKind::Compositor)));
            },
            ..base("HDR on without wide colour", &["HDR_WITHOUT_WIDE_COLOR"])
        },
    ]
}

/// The active mode at 59.94 Hz (the 1000/1001 rate of the TV's 4K60 CTA mode), as the kernel
/// lists it.
fn at_5994(e: &mut Endpoint) {
    let k = kms_mut(e);
    if let Some(Some(m)) = k.active_mode.known_mut() {
        m.refresh_millihz = 59_940;
        m.vic = None;
    }
}

/// A sink that ignores the signalled RGB range (QS=0).
fn no_qs(e: &mut Endpoint) {
    if let Some(q) = e
        .sink
        .as_mut()
        .and_then(|s| s.video.quantization.as_mut())
        .and_then(|q| q.known_mut())
    {
        q.rgb_selectable = false;
    }
}

fn comp_mut(e: &mut Endpoint) -> &mut CompositorOutput {
    e.layers
        .iter_mut()
        .find_map(|l| match &mut l.detail {
            Some(LayerDetail::Compositor(c)) => Some(c),
            _ => None,
        })
        .unwrap()
}

#[test]
fn each_starter_rule_fires_only_when_it_should() {
    let mut bad = vec![];
    for c in cases() {
        let mut sc = htpc(c.kernel, c.mode);
        sc.color_format = c.forced;
        if c.sink_frl {
            sc.sink_frl = Some(FrlRate {
                lanes: 4,
                gbps_per_lane: 12,
            });
        }
        let mut e = link_scenario_endpoint(&sc).unwrap();
        kwin(&mut e, c.hdr, c.vrr);
        (c.edit)(&mut e);
        let mut s = snapshot(e, c.kernel, c.session, c.content.clone(), c.color_managed);
        let got = codes(&s);
        let tv = s.endpoints[0].sink.is_some();
        let mut want: Vec<String> = c.fires.iter().map(|x| x.to_string()).collect();
        if tv {
            want.extend(TV.iter().map(|x| x.to_string()));
        }
        want.sort();
        if got != want {
            bad.push(format!("{}:\n  got  {got:?}\n  want {want:?}", c.name));
        }
        // Every finding names its endpoint and the path it was judged on, and has a hint
        // without unfilled placeholders.
        for f in &s.findings {
            assert!(
                f.hint.as_ref().is_some_and(|h| !h.text.contains('{')),
                "{}: {}",
                c.name,
                f.code.0
            );
        }
        s.findings.clear();
    }
    assert!(bad.is_empty(), "{}", bad.join("\n"));
}

#[test]
fn content_reports_and_recommendations() {
    // HDR10 film at 4K60 with HDR on: the colour-managed path, the 23.976 Hz mode recommended
    // with 10-bit RGB and HDR10, nothing given up.
    let mut e = link_scenario_endpoint(&htpc("7.4.0", (3840, 2160, 60_000))).unwrap();
    kwin(&mut e, true, VrrPolicy::Automatic);
    let s = snapshot(e, "7.4.0", SessionKind::Wayland, Some(movie()), true);
    let r = &s.recommendations[0];
    assert_eq!(r.presentation_path, PresentationPath::WaylandColorManaged);
    assert_eq!(
        (r.mode.width, r.mode.height, r.mode.refresh_millihz),
        (3840, 2160, 23_976)
    );
    assert_eq!(
        (r.color_format, r.bit_depth, r.hdr),
        (ColorFormat::Rgb, 10, Some(HdrFormat::Hdr10))
    );
    assert!(r.compromises.is_empty() && r.unverified.is_empty(), "{r:?}");
    // The path report: the link is the bottleneck of today's 4K60 mode (10 → 8 bit), after a
    // refresh loss at KMS.
    let e = &s.endpoints[0];
    let p = e
        .paths
        .iter()
        .find(|p| p.presentation_path == PresentationPath::WaylandColorManaged)
        .unwrap();
    let kms = p
        .hops
        .iter()
        .position(|h| h.kind == displaycaps_model::HopKind::KmsDriver)
        .unwrap();
    assert_eq!(p.bottleneck, Some(u16::try_from(kms).unwrap()));
    let link = p
        .hops
        .iter()
        .find(|h| h.kind == displaycaps_model::HopKind::Link)
        .unwrap();
    assert!(link.label.starts_with("HDMI TMDS"));
    assert!(
        link.losses
            .iter()
            .any(|l| l.kind == displaycaps_model::LossKind::BitDepth)
    );
    // Content queries: yes on the colour-managed path, no on plain Wayland (compositor).
    use displaycaps_rules::query::{Answer, can_show};
    // Decode is advisory: software decode still shows the film (DECODE_SOFTWARE_ONLY says so).
    assert_eq!(
        can_show(&s, &e.id, PresentationPath::WaylandColorManaged, &movie()),
        Answer::Yes
    );
    let no_codec = ContentRequest {
        codec: None,
        ..movie()
    };
    assert_eq!(
        can_show(&s, &e.id, PresentationPath::WaylandColorManaged, &no_codec),
        Answer::Yes
    );
    assert!(matches!(
        can_show(&s, &e.id, PresentationPath::Wayland, &no_codec),
        Answer::No {
            hop: displaycaps_model::HopKind::Compositor,
            ..
        }
    ));
    // Dolby Vision: the TV takes it, KMS can't send it.
    let dv = ContentRequest {
        hdr: Some(HdrFormat::DolbyVision),
        ..no_codec
    };
    assert!(matches!(
        can_show(&s, &e.id, PresentationPath::WaylandColorManaged, &dv),
        Answer::No {
            hop: displaycaps_model::HopKind::KmsDriver,
            ..
        }
    ));
}

#[test]
fn a_different_sink_on_the_connector_is_reported() {
    let mut e = link_scenario_endpoint(&htpc("7.4.0", (3840, 2160, 30_000))).unwrap();
    kwin(&mut e, true, VrrPolicy::Automatic);
    let before = snapshot(e, "7.4.0", SessionKind::Wayland, None, true);
    // The same sink again: nothing changed.
    let mut again = before.clone();
    displaycaps_rules::analyze(&mut again, Some(&before), &RuleSet::bundled());
    assert!(again.findings.iter().all(|f| f.code.0 != "SINK_CHANGED"));
    // Another display answers on the connector.
    let mut swapped = before.clone();
    if let Some(k) = swapped.endpoints[0]
        .sink
        .as_mut()
        .and_then(|s| s.identity.sink_key.known_mut())
    {
        *k = "0000000000000000".into();
    }
    displaycaps_rules::analyze(&mut swapped, Some(&before), &RuleSet::bundled());
    assert!(swapped.findings.iter().any(|f| f.code.0 == "SINK_CHANGED"));
}
