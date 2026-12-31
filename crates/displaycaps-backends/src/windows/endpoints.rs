// SPDX-License-Identifier: LGPL-2.1-or-later
//! Endpoints from what Windows reports (Phase 10.3): one per active display path.
//!
//! - The sink chain comes from the monitor's EDID, with the parser and sink record Linux uses, so
//!   the sink key is the same for the same display.
//! - Host hardware is the DXGI adapter that drives the path.
//! - The link is worked out with the Linux link maths from the path's signal timing, with the
//!   colour encoding and bit depth Windows states for the signal reported as measured.
//! - The driver layer is the adapter's kernel driver service and version, from SetupAPI, with the
//!   modes Windows offers (the DXGI output's list) beside the EDID's modes in the sink chain.
//! - The compositor layer is DWM's state for the output: the desktop mode, HDR (a PQ desktop
//!   colour space), wide colour, SDR white and bit depth.
//! - KMS is Linux', and says so per endpoint.
//!
//! Everything here is plain data, so it is tested on every OS.
#![cfg_attr(not(windows), allow(dead_code))] // tested everywhere, used on Windows

use std::collections::BTreeMap;

use displaycaps_model::{
    Availability, CapabilitySet, ColorFormat, CompositorKind, CompositorOutput, Confidence,
    ConnectionStatus, ConnectorType, CorrelationId, CorrelationKey, DriverDetail, Endpoint,
    EndpointClass, EndpointId, Eotf, FieldGroup, Gpu, HdrCapabilities, HdrFormat, HostDetail,
    KmsState, LayerCapabilities, LayerDetail, LayerKind, Mode, ModeSource, ProbeScope, Provenance,
    Selection, Sensitive, SensitiveKind, SensitiveValue, SinkRecord, Source, Timing, UnknownReason,
    Value, Ycbcr420,
};
use displaycaps_rules::quirks::QuirkSet;

use super::facts::{PathFacts, SignalFacts, WindowsFacts, instance_of, is_pq, stated_size};
use crate::compositor::facts::from_hex;
use crate::drm::link;
use crate::drm::sysfs;

/// The endpoint layers Windows answers for. The decode layer isn't read here yet.
pub(crate) const LAYERS: [LayerKind; 6] = [
    LayerKind::SinkChain,
    LayerKind::HostHardware,
    LayerKind::KernelDriver,
    LayerKind::Kms,
    LayerKind::Link,
    LayerKind::Compositor,
];

/// Whether any layer built here is in scope.
pub(crate) fn in_scope(scope: &ProbeScope) -> bool {
    LAYERS.iter().any(|l| scope.layers.includes(l))
}

/// The connector type for a `DISPLAYCONFIG_VIDEO_OUTPUT_TECHNOLOGY`.
pub(crate) fn connector_type(technology: i32) -> ConnectorType {
    match technology {
        0 => ConnectorType::Vga,
        4 => ConnectorType::Dvi,
        5 => ConnectorType::Hdmi,
        6 => ConnectorType::Lvds,
        // USB4 and Thunderbolt tunnels carry DisplayPort; KMS names them DisplayPort too.
        10 | 18 => ConnectorType::DisplayPort,
        11 => ConnectorType::Edp,
        // Indirect displays: virtual monitors, remote sessions, the VM's own display.
        16 | 17 => ConnectorType::Virtual,
        t => ConnectorType::Other(super::facts::connector_name(t).to_string()),
    }
}

/// The endpoint class: Windows' "internal" flag also marks panels it can't name further.
fn class(technology: i32, t: &ConnectorType) -> EndpointClass {
    match technology {
        i32::MIN | 13 => EndpointClass::Internal,
        15 => EndpointClass::Virtual,
        _ => sysfs::class(t),
    }
}

/// A stable id: the monitor's Plug and Play instance, which names the monitor model and the port
/// it hangs off; the GDI source name as a fallback (it can change when displays are added).
fn endpoint_id(p: &PathFacts, index: usize) -> EndpointId {
    let tail = p
        .monitor_path
        .as_deref()
        .and_then(instance_of)
        .or_else(|| p.source_name.clone())
        .unwrap_or_else(|| format!("path{index}"));
    EndpointId(format!("win:{tail}"))
}

fn prov(layer: LayerKind, call: &str, now: u64) -> Provenance {
    Provenance {
        layer,
        source: Source::api("Win32", call),
        read_at_ms: now,
    }
}

/// The colour format of a `DISPLAYCONFIG_COLOR_ENCODING`; intensity (4) has none.
fn color_format(encoding: i32) -> Option<ColorFormat> {
    Some(match encoding {
        0 => ColorFormat::Rgb,
        1 => ColorFormat::Ycbcr444,
        2 => ColorFormat::Ycbcr422,
        3 => ColorFormat::Ycbcr420,
        _ => return None,
    })
}

const ADVANCED_COLOR: &str = "DisplayConfigGetDeviceInfo (GET_ADVANCED_COLOR_INFO)";
const ADVANCED_COLOR_2: &str = "DisplayConfigGetDeviceInfo (GET_ADVANCED_COLOR_INFO_2)";
const TARGET_MODE: &str = "QueryDisplayConfig (target mode signal info)";

/// The link of one path: the shared link maths fed with the signal Windows sends, in place of the
/// KMS state. Windows states the signal's encoding and bit depth itself, so those are measured.
fn link_layer(
    p: &PathFacts,
    connector: &ConnectorType,
    sink: Option<&SinkRecord>,
    with_detail: bool,
    now: u64,
) -> LayerCapabilities {
    // "Internal" and "other" don't say which interface carries the signal (an eDP, LVDS or DSI
    // panel, a hypervisor's display), so the link can't be worked out: not exposed, rather than
    // a connector the link maths don't cover.
    if matches!(p.output_technology, i32::MIN | -1) {
        return LayerCapabilities {
            layer: LayerKind::Link,
            availability: Availability::Unknown {
                reason: UnknownReason::NotExposed,
                detail: Some(format!(
                    "Windows names the connector only as {}, not its interface",
                    super::facts::connector_name(p.output_technology)
                )),
            },
            caps: CapabilitySet::default(),
            detail: None,
        };
    }
    // A rate or size the driver doesn't specify comes as a marker, not a number.
    let timed = |s: &SignalFacts| {
        !matches!(s.pixel_rate, 0 | 0xFFFF_FFFE | 0xFFFF_FFFF)
            && stated_size(s.active).is_some()
            && stated_size(s.total).is_some()
    };
    let Some(sig) = p.signal.filter(timed) else {
        return LayerCapabilities {
            layer: LayerKind::Link,
            availability: Availability::Unknown {
                reason: UnknownReason::NotExposed,
                detail: Some(
                    if p.signal.is_some() {
                        "the display driver doesn't specify the signal timing"
                    } else {
                        "Windows states no signal timing for this path"
                    }
                    .into(),
                ),
            },
            caps: CapabilitySet::default(),
            detail: None,
        };
    };
    let px = |v: u32| u16::try_from(v).unwrap_or(u16::MAX);
    let mode = Mode {
        width: px(sig.active.0),
        height: px(sig.active.1),
        refresh_millihz: sig
            .refresh
            .millihertz()
            .or(p.refresh.millihertz())
            .unwrap_or(0),
        interlaced: sig.interlaced,
        timing: Some(Timing {
            pixel_clock_khz: u32::try_from((sig.pixel_rate + 500) / 1000).unwrap_or(u32::MAX),
            h_total: px(sig.total.0),
            v_total: px(sig.total.1),
            h_sync_positive: None,
            v_sync_positive: None,
        }),
        vic: None,
        hdmi_vic: None,
        preferred: false,
        ycbcr420: Ycbcr420::No,
        sources: vec![],
    };
    let ac = p.advanced_color;
    let bpc = ac
        .and_then(|a| u8::try_from(a.bits_per_channel).ok())
        .filter(|b| *b > 0);
    let format = ac.and_then(|a| color_format(a.color_encoding));
    let kms = KmsState {
        active_mode: Value::measured(Some(mode), prov(LayerKind::Link, TARGET_MODE, now)),
        max_bpc: bpc.map(|b| Value::measured(b, prov(LayerKind::Link, ADVANCED_COLOR, now))),
        colorspace: None,
        color_format: format
            .map(|f| Value::measured(f, prov(LayerKind::Link, ADVANCED_COLOR, now))),
        hdr_output_metadata: None,
        broadcast_rgb: None,
        vrr_capable: None,
        vrr_enabled: None,
        content_type: None,
        link_status: None,
        panel_orientation: None,
    };
    let mut layer = link::link_layer(&link::Inputs {
        connector,
        subconnector: None,
        sink,
        kms: Some(&kms),
        mst: false,
        driver: None,
        frl: displaycaps_link::FrlGate::Unknown,
        source: None,
        with_detail,
        now,
        basis: "signal timing, encoding and bit depth (Windows display config), sink EDID",
    });
    if let Some(LayerDetail::Link(state)) = layer.detail.as_mut() {
        if let Some(f) = format {
            state.color_format = Value::measured(f, prov(LayerKind::Link, ADVANCED_COLOR, now));
        }
        if let Some(b) = bpc {
            state.bit_depth = Value::measured(b, prov(LayerKind::Link, ADVANCED_COLOR, now));
        }
    }
    layer
}

/// A layer across the endpoints: read when every endpoint's is, partial when some are, unknown
/// (as the first endpoint has it, or `none` without endpoints) when none is.
fn combined(links: &[Availability], none: &str) -> Availability {
    let ok = |a: &&Availability| matches!(a, Availability::Read | Availability::Partial);
    match links.iter().filter(ok).count() {
        0 => links.first().cloned().unwrap_or(Availability::Unknown {
            reason: UnknownReason::NotExposed,
            detail: Some(none.into()),
        }),
        n if n == links.len() && links.iter().all(|a| *a == Availability::Read) => {
            Availability::Read
        }
        _ => Availability::Partial,
    }
}

/// The modes Windows offers for a path: its DXGI output's list, as [`ModeSource::Os`]. These
/// are what Windows lets an app or the user pick, not what the display supports (that is the sink
/// chain's list, from the EDID).
fn offered_modes(facts: &WindowsFacts, p: &PathFacts, now: u64) -> Value<Vec<Mode>> {
    let Some(o) = facts.output_for(p) else {
        return Value::unknown(
            UnknownReason::NotExposed,
            "DXGI lists no output for this path".to_string(),
        );
    };
    if o.modes.is_empty()
        && let Some(e) = &o.modes_error
    {
        return Value::unknown(UnknownReason::ReadError, e.clone());
    }
    if o.modes.is_empty() {
        return Value::unknown(
            UnknownReason::NotExposed,
            "DXGI lists no modes for this output".to_string(),
        );
    }
    let px = |v: u32| u16::try_from(v).unwrap_or(u16::MAX);
    let modes = o
        .modes
        .iter()
        .filter_map(|m| {
            Some(Mode {
                width: px(m.size.0),
                height: px(m.size.1),
                refresh_millihz: m.refresh.millihertz()?,
                interlaced: m.interlaced,
                timing: None,
                vic: None,
                hdmi_vic: None,
                preferred: false,
                ycbcr420: Ycbcr420::No,
                sources: vec![ModeSource::Os],
            })
        })
        .collect();
    Value::measured(
        modes,
        prov(
            LayerKind::KernelDriver,
            "IDXGIOutput::GetDisplayModeList",
            now,
        ),
    )
}

/// Whether the EDID lists HDR10.
fn lists_hdr10(s: &SinkRecord) -> bool {
    s.video
        .hdr
        .as_ref()
        .and_then(|h| h.known())
        .is_some_and(|h| h.formats.contains(&HdrFormat::Hdr10))
}

/// DWM's state for one path, as the compositor layer. HDR counts as on when the desktop's colour
/// space is PQ, not when Advanced Color is on: that is also automatic colour management.
fn dwm_layer(
    facts: &WindowsFacts,
    p: &PathFacts,
    edid_hdr: Option<bool>,
    with_detail: bool,
    now: u64,
) -> LayerCapabilities {
    let c = LayerKind::Compositor;
    let desc = "IDXGIOutput6::GetDesc1";
    let output = facts.output_for(p);
    let hdr_on = output.and_then(|o| o.color_space).map(is_pq);
    let hdr_enabled = match hdr_on {
        Some(on) => Value::measured(on, prov(c, desc, now)),
        None => Value::unknown(
            UnknownReason::NotExposed,
            "DXGI doesn't state the desktop's colour space for this display".to_string(),
        ),
    };
    let wide = match (hdr_on, p.advanced_color) {
        (Some(true), _) => Some(Value::measured(true, prov(c, desc, now))),
        (Some(false), Some(a)) if a.enabled => Some(Value::unknown(
            UnknownReason::NotExposed,
            "automatic colour management is on: what is sent to the display isn't stated"
                .to_string(),
        )),
        (Some(false), Some(_)) => Some(Value::measured(false, prov(c, ADVANCED_COLOR, now))),
        _ => None,
    };
    // DWM composes in FP16 with Advanced Color on, as HDR or automatic colour management, and in
    // 8 bits without ("Use DirectX with Advanced Color on high/standard dynamic range displays").
    let advanced = if hdr_on == Some(true) {
        Some(true)
    } else {
        p.advanced_color.map(|a| a.enabled)
    };
    let mode = match (p.source_size.and_then(stated_size), p.refresh.millihertz()) {
        (Some((w, h)), Some(refresh_millihz)) => {
            let px = |v: u32| u16::try_from(v).unwrap_or(u16::MAX);
            Value::measured(
                Mode {
                    width: px(w),
                    height: px(h),
                    refresh_millihz,
                    interlaced: p.signal.is_some_and(|s| s.interlaced),
                    timing: None,
                    vic: None,
                    hdmi_vic: None,
                    preferred: false,
                    ycbcr420: Ycbcr420::No,
                    sources: vec![ModeSource::Os],
                },
                prov(c, "QueryDisplayConfig (source mode)", now),
            )
        }
        _ => Value::unknown(
            UnknownReason::NotExposed,
            "Windows states no desktop mode for this path".to_string(),
        ),
    };
    let detail = with_detail.then(|| {
        LayerDetail::Compositor(CompositorOutput {
            compositor: CompositorKind::Dwm,
            output_name: match &p.source_name {
                Some(n) => Value::measured(
                    n.clone(),
                    prov(c, "DisplayConfigGetDeviceInfo (SOURCE_NAME)", now),
                ),
                None => Value::unknown(
                    UnknownReason::NotExposed,
                    "Windows names no source for this path".to_string(),
                ),
            },
            // Only active paths are listed.
            enabled: Value::measured(
                true,
                prov(c, "QueryDisplayConfig (QDC_ONLY_ACTIVE_PATHS)", now),
            ),
            mode: Some(mode),
            scale: None,
            hdr_enabled: Some(hdr_enabled),
            wide_color_enabled: wide,
            // Windows stores 1000 for 80 nits. It means something only with HDR on.
            #[allow(clippy::cast_precision_loss)]
            sdr_brightness_nits: p.sdr_white_level.filter(|_| hdr_on == Some(true)).map(|l| {
                Value::measured(
                    l as f32 * 80.0 / 1000.0,
                    prov(c, "DisplayConfigGetDeviceInfo (SDR_WHITE_LEVEL)", now),
                )
            }),
            image_description: None,
            vrr_policy: None,
            rgb_range: None,
            max_bpc: output
                .and_then(|o| o.bits_per_color)
                .and_then(|b| u8::try_from(b).ok())
                .map(|b| Value::measured(b, prov(c, desc, now))),
            hdr: output.filter(|_| hdr_on == Some(true)).map(|o| {
                Value::measured(
                    HdrCapabilities {
                        eotfs: vec![Eotf::TraditionalSdr, Eotf::Pq],
                        formats: vec![HdrFormat::Hdr10],
                        max_luminance_nits: o.max_luminance,
                        max_frame_average_nits: o.max_full_frame_luminance,
                        min_luminance_nits: o.min_luminance,
                        ..HdrCapabilities::default()
                    },
                    prov(c, desc, now),
                )
            }),
            hdr_available: Some(match p.hdr_available(edid_hdr) {
                _ if hdr_on == Some(true) => Value::measured(true, prov(c, desc, now)),
                Ok(there) if p.advanced_color_2.is_some() => {
                    Value::measured(there, prov(c, ADVANCED_COLOR_2, now))
                }
                Ok(there) => Value::inferred(there, prov(c, ADVANCED_COLOR, now)),
                Err(why) => Value::unknown(UnknownReason::NotExposed, why.to_string()),
            }),
            composition_bit_depth: advanced
                .map(|on| Value::inferred(if on { 16 } else { 8 }, prov(c, ADVANCED_COLOR, now))),
        })
    });
    LayerCapabilities {
        layer: c,
        availability: if hdr_on.is_some() {
            Availability::Read
        } else {
            Availability::Partial
        },
        caps: CapabilitySet::default(),
        detail,
    }
}

/// The driver layer of one path: the adapter's kernel driver service and its version, from
/// SetupAPI, and the modes Windows offers through it. Windows display drivers have no module
/// parameters, and Windows states no variable refresh range for a display.
fn driver_layer(
    facts: &WindowsFacts,
    p: &PathFacts,
    scope: &ProbeScope,
    now: u64,
) -> LayerCapabilities {
    let field = |g: FieldGroup| scope.fields.includes(&g);
    let with_detail = field(FieldGroup::Driver);
    let setupapi = |what: &str| Provenance {
        layer: LayerKind::KernelDriver,
        source: Source::api("SetupAPI", what),
        read_at_ms: now,
    };
    let drv = facts.driver_for(p);
    let mut caps = CapabilitySet::default();
    if field(FieldGroup::Modes) {
        caps.modes = Some(offered_modes(facts, p, now));
    }
    if field(FieldGroup::Vrr) {
        caps.vrr = Some(Value::unknown(
            UnknownReason::NotExposed,
            "Windows states no variable refresh range for a display; the EDID's is in the sink \
             chain"
                .to_string(),
        ));
    }
    // A format whose list failed leaves the modes known but the layer partial.
    let modes_known = caps.modes.as_ref().is_none_or(|m| {
        m.known().is_some() && facts.output_for(p).is_none_or(|o| o.modes_error.is_none())
    });
    let availability = match drv {
        Some(d) if d.service.is_some() && modes_known => Availability::Read,
        Some(_) => Availability::Partial,
        // The offered modes are known even when the driver isn't.
        None if caps.modes.as_ref().is_some_and(|m| m.known().is_some()) => Availability::Partial,
        None => Availability::Unknown {
            reason: UnknownReason::NotExposed,
            detail: Some(if facts.drivers.is_empty() {
                "SetupAPI lists no display adapter".into()
            } else {
                format!("no listed display adapter matches {}", p.adapter_luid)
            }),
        },
    };
    let detail = with_detail.then(|| {
        LayerDetail::KernelDriver(DriverDetail {
            driver: match drv.and_then(|d| d.service.clone()) {
                Some(s) => Value::measured(s, setupapi("SPDRP_SERVICE")),
                None => Value::unknown(
                    UnknownReason::NotExposed,
                    "SetupAPI names no driver service for the adapter".to_string(),
                ),
            },
            version: drv
                .and_then(|d| d.version.clone())
                .map(|v| Value::measured(v, setupapi(r"driver key\DriverVersion"))),
            fallback: drv.is_some_and(|d| d.is_fallback()),
            parameters: Value::unknown(
                UnknownReason::NotExposed,
                "Windows display drivers have no module parameters".to_string(),
            ),
            features: vec![],
        })
    });
    LayerCapabilities {
        layer: LayerKind::KernelDriver,
        availability,
        caps,
        detail,
    }
}

/// Builds the endpoints in scope from the facts, and the availability of each endpoint layer.
pub(crate) fn endpoints(
    facts: &WindowsFacts,
    scope: &ProbeScope,
    quirks: &QuirkSet,
    now: u64,
) -> (Vec<Endpoint>, BTreeMap<LayerKind, Availability>) {
    let lay = |l: LayerKind| scope.layers.includes(&l);
    let field = |g: FieldGroup| scope.fields.includes(&g);
    let mut avail = BTreeMap::new();
    if facts.paths.is_empty() && !facts.errors.is_empty() {
        // The display paths weren't readable: nothing to list. Access denied (5) is a process
        // outside the interactive desktop, e.g. a service or an SSH session.
        let (reason, detail) = if facts.no_desktop() {
            (
                UnknownReason::NoSession,
                format!("no interactive desktop: {}", facts.errors.join("; ")),
            )
        } else {
            (UnknownReason::ReadError, facts.errors.join("; "))
        };
        for l in LAYERS.iter().filter(|l| lay(**l)) {
            avail.insert(
                *l,
                Availability::Unknown {
                    reason,
                    detail: Some(detail.clone()),
                },
            );
        }
        return (vec![], avail);
    }
    let qdc = "QueryDisplayConfig (QDC_ONLY_ACTIVE_PATHS)";
    let mut out = vec![];
    let mut edid_trouble = false;
    // An endpoint whose adapter DXGI doesn't list.
    let mut adapter_missing = false;
    let mut links = vec![];
    let mut drivers = vec![];
    let mut desktops = vec![];
    for (i, p) in facts.paths.iter().enumerate() {
        let ctype = connector_type(p.output_technology);
        let class = class(p.output_technology, &ctype);
        let id = endpoint_id(p, i);
        if !scope.includes_endpoint(class, &id) {
            continue;
        }
        let instance = p.monitor_path.as_deref().and_then(instance_of);
        let monitor = instance.as_ref().and_then(|id| {
            facts
                .monitors
                .iter()
                .find(|m| m.instance_id.eq_ignore_ascii_case(id))
        });
        let edid_raw = monitor
            .and_then(|m| m.edid_hex.as_deref())
            .and_then(from_hex)
            .filter(|b| !b.is_empty());
        let adapter = facts.adapters.iter().find(|a| a.luid == p.adapter_luid);
        let mut ep = Endpoint {
            id,
            class,
            connector: Value::measured(ctype.clone(), prov(LayerKind::HostHardware, qdc, now)),
            // Only active paths are listed: something is connected and showing the desktop.
            status: Value::measured(
                ConnectionStatus::Connected,
                prov(LayerKind::HostHardware, qdc, now),
            ),
            name: p.monitor_name.clone().filter(|n| !n.is_empty()).map(|n| {
                Value::measured(
                    n,
                    prov(
                        LayerKind::HostHardware,
                        "DisplayConfigGetDeviceInfo (TARGET_NAME)",
                        now,
                    ),
                )
            }),
            correlation: vec![],
            sink: None,
            layers: vec![],
            effective: vec![],
            paths: vec![],
        };
        let mut sink_key = None;
        if lay(LayerKind::SinkChain) {
            let mut layer = LayerCapabilities {
                layer: LayerKind::SinkChain,
                availability: Availability::Read,
                caps: CapabilitySet::default(),
                detail: None,
            };
            let src = Source::api("SetupAPI", r"monitor Device Parameters\EDID");
            match monitor.map(|m| (m.edid_hex.as_deref().map(from_hex), m.error.as_deref())) {
                Some((Some(Some(raw)), _)) if !raw.is_empty() => {
                    ep.sink = crate::sink::sink_record(&raw, src, now, &scope.fields, quirks);
                }
                Some((Some(None), _)) => {
                    edid_trouble = true;
                    layer.availability = Availability::Unknown {
                        reason: UnknownReason::ParseError,
                        detail: Some("the EDID read from the registry isn't hex".into()),
                    };
                }
                Some((_, Some(e))) => {
                    edid_trouble = true;
                    layer.availability = Availability::Unknown {
                        reason: UnknownReason::NotExposed,
                        detail: Some(format!("no EDID in the registry: {e}")),
                    };
                }
                _ => {
                    layer.availability = Availability::Unknown {
                        reason: UnknownReason::NotExposed,
                        detail: Some("Windows lists no EDID for this monitor".into()),
                    };
                }
            }
            if let Some(s) = &ep.sink {
                sink_key = s.identity.sink_key.known().cloned();
                layer.caps = s.video.clone();
                if !field(FieldGroup::Sink) {
                    ep.sink = None;
                    layer.caps = CapabilitySet::default();
                }
            }
            ep.layers.push(layer);
        }
        if lay(LayerKind::HostHardware) {
            adapter_missing |= adapter.is_none();
            let detail = field(FieldGroup::Hardware).then(|| {
                LayerDetail::HostHardware(HostDetail {
                    gpu: match adapter {
                        Some(a) => Value::measured(
                            Gpu {
                                // Windows has no card name; the adapter's own name stands in.
                                card: a.description.clone(),
                                pci_vendor: u16::try_from(a.vendor_id).ok().filter(|v| *v != 0),
                                pci_device: u16::try_from(a.device_id).ok().filter(|v| *v != 0),
                                pci_slot: None,
                                vendor_name: u16::try_from(a.vendor_id)
                                    .ok()
                                    .and_then(sysfs::vendor_name)
                                    .map(str::to_string),
                                driver: None,
                            },
                            prov(LayerKind::HostHardware, "IDXGIAdapter1::GetDesc1", now),
                        ),
                        None => Value::unknown(
                            UnknownReason::NotExposed,
                            format!("DXGI lists no adapter {}", p.adapter_luid),
                        ),
                    },
                    connector_index: None,
                })
            });
            ep.layers.push(LayerCapabilities {
                layer: LayerKind::HostHardware,
                availability: if adapter.is_some() {
                    Availability::Read
                } else {
                    Availability::Partial
                },
                caps: CapabilitySet::default(),
                detail,
            });
        }
        if lay(LayerKind::KernelDriver) {
            let l = driver_layer(facts, p, scope, now);
            drivers.push(l.availability.clone());
            ep.layers.push(l);
        }
        if lay(LayerKind::Kms) {
            ep.layers.push(LayerCapabilities {
                layer: LayerKind::Kms,
                availability: Availability::Unknown {
                    reason: UnknownReason::NotExposed,
                    detail: Some(
                        "KMS is Linux'; Windows' display paths are reported instead".into(),
                    ),
                },
                caps: CapabilitySet::default(),
                detail: None,
            });
        }
        // The link and DWM's HDR need the whole sink record, whatever the field scope.
        let sink_full = edid_raw.as_deref().and_then(|raw| {
            crate::sink::sink_record(
                raw,
                Source::api("SetupAPI", r"monitor Device Parameters\EDID"),
                now,
                &Selection::All,
                quirks,
            )
        });
        if lay(LayerKind::Link) {
            let l = link_layer(p, &ctype, sink_full.as_ref(), field(FieldGroup::Link), now);
            links.push(l.availability.clone());
            ep.layers.push(l);
        }
        if lay(LayerKind::Compositor) {
            let l = dwm_layer(
                facts,
                p,
                sink_full.as_ref().map(lists_hdr10),
                field(FieldGroup::Compositor),
                now,
            );
            desktops.push(l.availability.clone());
            ep.layers.push(l);
        }
        if field(FieldGroup::Identity)
            && let Some(key) = sink_key
        {
            ep.correlation.push(CorrelationKey {
                id: CorrelationId::SinkKey { key },
                confidence: Confidence::Measured,
            });
        }
        if field(FieldGroup::Identity)
            && let Some(c) = monitor.and_then(|m| m.container())
        {
            let mut id = Sensitive::new(SensitiveKind::Serial, c);
            // A capture holds the hash already; hashing it again would hide the match.
            if c.starts_with("sha256:") {
                id.value = SensitiveValue::Redacted(c.to_string());
            }
            ep.correlation.push(CorrelationKey {
                id: CorrelationId::PnpContainer { id },
                confidence: Confidence::Measured,
            });
        }
        out.push(ep);
    }
    for l in LAYERS.iter().filter(|l| lay(**l)) {
        let a = match l {
            LayerKind::SinkChain if edid_trouble => Availability::Partial,
            LayerKind::HostHardware if adapter_missing => Availability::Partial,
            LayerKind::SinkChain | LayerKind::HostHardware => Availability::Read,
            LayerKind::Kms => Availability::Unknown {
                reason: UnknownReason::NotExposed,
                detail: Some("KMS is Linux'".into()),
            },
            LayerKind::Link => combined(&links, "no active display path"),
            LayerKind::KernelDriver => combined(&drivers, "no active display path"),
            LayerKind::Compositor => combined(&desktops, "no active display path"),
            _ => Availability::Unknown {
                reason: UnknownReason::NotImplemented,
                detail: Some("not read on Windows yet".into()),
            },
        };
        avail.insert(*l, a);
    }
    out.sort_by(|a, b| a.id.cmp(&b.id));
    (out, avail)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::compositor::facts::to_hex;
    use crate::windows::facts::{
        AdapterFacts, AdvancedColor2Facts, AdvancedColorFacts, MonitorFacts, OutputFacts, Rational,
    };

    fn edid(name: &str) -> Vec<u8> {
        std::fs::read(format!(
            "{}/../../tests/fixtures/edid-corpus/{name}",
            env!("CARGO_MANIFEST_DIR")
        ))
        .unwrap()
    }

    /// One DisplayPort monitor with an EDID and one HDMI display without. Synthetic.
    fn facts() -> WindowsFacts {
        WindowsFacts {
            adapters: vec![AdapterFacts {
                luid: "0:1".into(),
                description: "Test GPU".into(),
                vendor_id: 0x1002,
                device_id: 0x744c,
                software: false,
                outputs: vec![OutputFacts {
                    device_name: r"\\.\DISPLAY1".into(),
                    ..OutputFacts::default()
                }],
            }],
            paths: vec![
                PathFacts {
                    adapter_luid: "0:1".into(),
                    source_name: Some(r"\\.\DISPLAY1".into()),
                    monitor_name: Some("Test Monitor".into()),
                    monitor_path: Some(r"\\?\DISPLAY#TST0001#5&1&0&UID1#{0}".into()),
                    output_technology: 10,
                    refresh: Rational {
                        numerator: 60,
                        denominator: 1,
                    },
                    ..PathFacts::default()
                },
                PathFacts {
                    adapter_luid: "0:1".into(),
                    source_name: Some(r"\\.\DISPLAY2".into()),
                    monitor_path: Some(r"\\?\DISPLAY#TST0002#5&1&0&UID2#{0}".into()),
                    output_technology: 5,
                    ..PathFacts::default()
                },
            ],
            monitors: vec![
                MonitorFacts {
                    instance_id: r"DISPLAY\TST0001\5&1&0&UID1".into(),
                    edid_hex: Some(to_hex(&edid("workstation-card1-DP-2.bin"))),
                    error: None,
                    ..MonitorFacts::default()
                },
                MonitorFacts {
                    instance_id: r"DISPLAY\TST0002\5&1&0&UID2".into(),
                    edid_hex: None,
                    error: Some("RegQueryValueEx(EDID): 2".into()),
                    ..MonitorFacts::default()
                },
            ],
            ..WindowsFacts::default()
        }
    }

    #[test]
    fn one_endpoint_per_path_with_the_linux_sink_key() {
        let scope = ProbeScope::everything();
        let (eps, avail) = endpoints(&facts(), &scope, &QuirkSet::default(), 7);
        assert_eq!(eps.len(), 2);
        let dp = &eps[0];
        assert_eq!(dp.id.0, r"win:DISPLAY\TST0001\5&1&0&UID1");
        assert_eq!(dp.connector.known(), Some(&ConnectorType::DisplayPort));
        assert_eq!(dp.class, EndpointClass::External);
        // The same EDID through the Linux path gives the same key.
        let raw = edid("workstation-card1-DP-2.bin");
        let linux = crate::sink::sink_record(
            &raw,
            Source::file("/sys/class/drm/card1-DP-2/edid"),
            7,
            &scope.fields,
            &QuirkSet::default(),
        )
        .unwrap();
        let key = linux.identity.sink_key.known().unwrap().clone();
        assert_eq!(
            dp.sink.as_ref().unwrap().identity.sink_key.known(),
            Some(&key)
        );
        assert!(
            dp.correlation
                .iter()
                .any(|c| matches!(&c.id, CorrelationId::SinkKey { key: k } if *k == key))
        );
        let hdmi = &eps[1];
        assert_eq!(hdmi.connector.known(), Some(&ConnectorType::Hdmi));
        assert!(hdmi.sink.is_none());
        let chain = hdmi
            .layers
            .iter()
            .find(|l| l.layer == LayerKind::SinkChain)
            .unwrap();
        assert!(matches!(
            chain.availability,
            Availability::Unknown {
                reason: UnknownReason::NotExposed,
                ..
            }
        ));
        assert_eq!(avail[&LayerKind::SinkChain], Availability::Partial);
        assert_eq!(avail[&LayerKind::HostHardware], Availability::Read);
        let hw = dp
            .layers
            .iter()
            .find_map(|l| match &l.detail {
                Some(LayerDetail::HostHardware(h)) => Some(h),
                _ => None,
            })
            .unwrap();
        let gpu = hw.gpu.known().unwrap();
        assert_eq!(
            (gpu.pci_vendor, gpu.vendor_name.as_deref()),
            (Some(0x1002), Some("AMD"))
        );
    }

    /// The lab guest's display: Windows' Basic Display adapter, one mode, no EDID, no timing.
    #[test]
    fn the_basic_display_adapter_is_named_and_its_timing_is_unknown() {
        let mut f = crate::windows::facts::tests::basic_display();
        let get = |f: &WindowsFacts, k| {
            let (eps, _) = endpoints(f, &ProbeScope::everything(), &QuirkSet::default(), 7);
            assert_eq!(eps.len(), 1);
            let l = eps[0].layers.iter().find(|l| l.layer == k).unwrap();
            l.clone()
        };
        let l = get(&f, LayerKind::KernelDriver);
        assert_eq!(l.availability, Availability::Read);
        let Some(LayerDetail::KernelDriver(d)) = &l.detail else {
            panic!("{l:?}")
        };
        assert_eq!(d.driver.known().map(String::as_str), Some("BasicDisplay"));
        assert!(d.fallback);
        // On a connector the link maths cover, the marker is still not a pixel clock.
        f.paths[0].output_technology = 5;
        match get(&f, LayerKind::Link).availability {
            Availability::Unknown {
                reason: UnknownReason::NotExposed,
                detail: Some(d),
            } => assert!(d.contains("doesn't specify"), "{d}"),
            a => panic!("{a:?}"),
        }
        // A driver that can't be read leaves the modes known.
        f.drivers.pop();
        let l = get(&f, LayerKind::KernelDriver);
        assert_eq!(l.availability, Availability::Partial);
        assert!(l.caps.modes.unwrap().known().is_some());
    }

    #[test]
    fn dwm_is_the_compositor_layer() {
        let state = |color_space, ac: Option<AdvancedColorFacts>| {
            let mut f = facts();
            f.paths[0].source_size = Some((3840, 2160));
            f.paths[0].advanced_color = ac;
            f.paths[0].sdr_white_level = Some(2500);
            let o = &mut f.adapters[0].outputs[0];
            o.color_space = color_space;
            o.bits_per_color = Some(10);
            o.max_luminance = Some(800.0);
            let (eps, avail) = endpoints(&f, &ProbeScope::everything(), &QuirkSet::default(), 7);
            // The second display has no DXGI output, so its HDR state isn't known.
            assert_eq!(avail[&LayerKind::Compositor], Availability::Partial);
            let l = eps[0]
                .layers
                .iter()
                .find(|l| l.layer == LayerKind::Compositor)
                .unwrap();
            match &l.detail {
                Some(LayerDetail::Compositor(c)) => (l.availability.clone(), c.clone()),
                d => panic!("{d:?}"),
            }
        };
        let known = |v: &Option<Value<bool>>| v.as_ref().and_then(|v| v.known()).copied();
        let on = AdvancedColorFacts::from_bits(0b11, 0, 10);
        // HDR on: a PQ desktop.
        let (a, c) = state(Some(12), Some(on));
        assert_eq!(a, Availability::Read);
        assert_eq!(c.compositor, CompositorKind::Dwm);
        assert_eq!(
            (known(&c.hdr_enabled), known(&c.wide_color_enabled)),
            (Some(true), Some(true))
        );
        assert_eq!(
            c.sdr_brightness_nits.as_ref().unwrap().known(),
            Some(&200.0)
        );
        let hdr = c.hdr.as_ref().unwrap().known().cloned().unwrap();
        assert_eq!(hdr.formats, [HdrFormat::Hdr10]);
        assert_eq!(hdr.max_luminance_nits, Some(800.0));
        let bits = |c: &CompositorOutput| {
            c.composition_bit_depth
                .as_ref()
                .and_then(|v| v.known())
                .copied()
        };
        assert_eq!((known(&c.hdr_available), bits(&c)), (Some(true), Some(16)));
        let mode = c.mode.unwrap().known().cloned().unwrap();
        assert_eq!((mode.width, mode.refresh_millihz), (3840, 60_000));
        // Automatic colour management is Advanced Color without HDR.
        let (_, c) = state(Some(0), Some(on));
        assert_eq!(known(&c.hdr_enabled), Some(false));
        assert!(matches!(c.wide_color_enabled, Some(Value::Unknown { .. })));
        assert!(c.sdr_brightness_nits.is_none() && c.hdr.is_none());
        assert_eq!(bits(&c), Some(16));
        // Plain SDR.
        let (_, c) = state(Some(0), Some(AdvancedColorFacts::from_bits(0, 0, 8)));
        assert_eq!(
            (known(&c.hdr_enabled), known(&c.wide_color_enabled)),
            (Some(false), Some(false))
        );
        assert_eq!((known(&c.hdr_available), bits(&c)), (Some(false), Some(8)));
        // A switch that Windows forces off.
        // (`hdr_available` in the facts has the cases in between.)
        let (_, c) = state(Some(0), Some(AdvancedColorFacts::from_bits(0b1001, 0, 8)));
        assert_eq!(known(&c.hdr_available), Some(false));
        // Wide colour on an SDR display, told apart by the newer query.
        let mut f = facts();
        f.adapters[0].outputs[0].color_space = Some(0);
        f.paths[0].advanced_color = Some(on);
        f.paths[0].advanced_color_2 = Some(AdvancedColor2Facts::from_bits(0b1100_0011, 1));
        let (eps, _) = endpoints(&f, &ProbeScope::everything(), &QuirkSet::default(), 7);
        let c = eps[0]
            .layers
            .iter()
            .find_map(|l| match &l.detail {
                Some(LayerDetail::Compositor(c)) => Some(c),
                _ => None,
            })
            .unwrap();
        assert_eq!((known(&c.hdr_available), bits(c)), (Some(false), Some(16)));
        // Not stated.
        let (a, c) = state(None, None);
        assert_eq!((known(&c.hdr_available), bits(&c)), (None, None));
        assert_eq!(a, Availability::Partial);
        assert_eq!(known(&c.hdr_enabled), None);
    }

    #[test]
    fn a_monitors_container_is_a_correlation_key() {
        let guid = "6f5c3a2e-1b4d-4c8e-9a7f-2d3e4f5a6b7c";
        let mut f = facts();
        f.monitors[0].container_id = Some(guid.into());
        // A panel that is part of the computer: the null container joins nothing.
        f.monitors[1].container_id = Some(crate::windows::facts::NULL_CONTAINER.into());
        let containers = |scope: &ProbeScope| -> Vec<Vec<Sensitive>> {
            let (eps, _) = endpoints(&f, scope, &QuirkSet::default(), 7);
            eps.iter()
                .map(|e| {
                    e.correlation
                        .iter()
                        .filter_map(|c| match &c.id {
                            CorrelationId::PnpContainer { id } => Some(id.clone()),
                            _ => None,
                        })
                        .collect()
                })
                .collect()
        };
        assert_eq!(
            containers(&ProbeScope::everything()),
            [vec![Sensitive::new(SensitiveKind::Serial, guid)], vec![]]
        );
        let mut scope = ProbeScope::everything();
        scope.fields = Selection::Only(vec![FieldGroup::Driver]);
        assert!(containers(&scope).iter().all(Vec::is_empty));
    }

    #[test]
    fn unreadable_paths_make_the_layers_unknown() {
        let reason = |err: &str, code: u32| {
            let f = WindowsFacts {
                errors: vec![err.into()],
                paths_error_code: Some(code),
                ..WindowsFacts::default()
            };
            let (eps, avail) = endpoints(&f, &ProbeScope::everything(), &QuirkSet::default(), 7);
            assert!(eps.is_empty());
            match &avail[&LayerKind::SinkChain] {
                Availability::Unknown { reason, .. } => *reason,
                a => panic!("{a:?}"),
            }
        };
        assert_eq!(reason("QueryDisplayConfig: 5", 5), UnknownReason::NoSession);
        assert_eq!(
            reason("GetDisplayConfigBufferSizes: 5", 5),
            UnknownReason::NoSession
        );
        assert_eq!(
            reason("QueryDisplayConfig: 87", 87),
            UnknownReason::ReadError
        );
    }

    #[test]
    fn an_unlisted_adapter_makes_host_hardware_partial() {
        let mut f = facts();
        f.paths[1].adapter_luid = "0:9".into();
        let (_, avail) = endpoints(&f, &ProbeScope::everything(), &QuirkSet::default(), 7);
        assert_eq!(avail[&LayerKind::HostHardware], Availability::Partial);
    }

    #[test]
    fn scope_limits_layers_and_endpoints() {
        let mut scope = ProbeScope::everything();
        scope.layers = displaycaps_model::Selection::Only(vec![LayerKind::HostHardware]);
        let (eps, avail) = endpoints(&facts(), &scope, &QuirkSet::default(), 7);
        assert!(eps.iter().all(|e| e.layers.len() == 1 && e.sink.is_none()));
        assert_eq!(avail.len(), 1);
    }

    #[test]
    fn connectors_map_to_the_linux_types() {
        assert_eq!(connector_type(5), ConnectorType::Hdmi);
        assert_eq!(connector_type(18), ConnectorType::DisplayPort);
        assert_eq!(connector_type(17), ConnectorType::Virtual);
        assert_eq!(
            class(i32::MIN, &connector_type(i32::MIN)),
            EndpointClass::Internal
        );
    }

    /// 1080p60 with the CTA-861 timing, sent as 8-bit RGB.
    fn signal_1080p() -> (Option<SignalFacts>, Option<AdvancedColorFacts>) {
        let hz = Rational {
            numerator: 60,
            denominator: 1,
        };
        (
            Some(SignalFacts {
                pixel_rate: 148_500_000,
                active: (1920, 1080),
                total: (2200, 1125),
                refresh: hz,
                interlaced: false,
            }),
            Some(AdvancedColorFacts::from_bits(0, 0, 8)),
        )
    }

    fn link_of(e: &Endpoint) -> &LayerCapabilities {
        e.layers
            .iter()
            .find(|l| l.layer == LayerKind::Link)
            .unwrap()
    }

    #[test]
    fn the_link_comes_from_the_signal_windows_sends() {
        let (signal, ac) = signal_1080p();
        let mut f = facts();
        // A virtual display (the VM's own) with its EDID, and the DisplayPort monitor, both
        // with a signal; the HDMI display has none.
        f.paths.push(PathFacts {
            adapter_luid: "0:1".into(),
            source_name: Some(r"\\.\DISPLAY3".into()),
            monitor_path: Some(r"\\?\DISPLAY#TST0003#5&1&0&UID3#{0}".into()),
            output_technology: 17,
            signal,
            advanced_color: ac,
            ..PathFacts::default()
        });
        f.monitors.push(MonitorFacts {
            instance_id: r"DISPLAY\TST0003\5&1&0&UID3".into(),
            edid_hex: Some(to_hex(&edid("lab-gnome-card0-Virtual-1.bin"))),
            error: None,
            ..MonitorFacts::default()
        });
        f.paths[0].signal = signal;
        f.paths[0].advanced_color = ac;
        let (eps, avail) = endpoints(&f, &ProbeScope::everything(), &QuirkSet::default(), 7);
        let virt = eps.iter().find(|e| e.id.0.contains("TST0003")).unwrap();
        let l = link_of(virt);
        assert_eq!(l.availability, Availability::Read, "{l:?}");
        let Some(LayerDetail::Link(state)) = &l.detail else {
            panic!("{l:?}")
        };
        // Windows states the encoding and depth of the signal: measured, not inferred.
        assert!(matches!(
            state.color_format,
            Value::Known {
                value: ColorFormat::Rgb,
                confidence: Confidence::Measured,
                ..
            }
        ));
        assert!(matches!(
            state.bit_depth,
            Value::Known {
                value: 8,
                confidence: Confidence::Measured,
                ..
            }
        ));
        // DisplayPort's link rate is in the DPCD, which Windows doesn't show either.
        let dp = eps.iter().find(|e| e.id.0.contains("TST0001")).unwrap();
        assert!(matches!(
            link_of(dp).availability,
            Availability::Unknown {
                reason: UnknownReason::NotExposed,
                ..
            }
        ));
        let hdmi = eps.iter().find(|e| e.id.0.contains("TST0002")).unwrap();
        match &link_of(hdmi).availability {
            Availability::Unknown {
                reason: UnknownReason::NotExposed,
                detail: Some(d),
            } => assert!(d.contains("signal timing"), "{d}"),
            a => panic!("{a:?}"),
        }
        assert_eq!(avail[&LayerKind::Link], Availability::Partial);
    }

    #[test]
    fn an_unnamed_internal_connector_leaves_the_link_not_exposed() {
        let (signal, ac) = signal_1080p();
        let mut f = facts();
        f.paths[0].output_technology = i32::MIN;
        f.paths[0].signal = signal;
        f.paths[0].advanced_color = ac;
        f.paths[1].output_technology = 0; // VGA: outside the link maths
        f.paths[1].signal = signal;
        let (eps, _) = endpoints(&f, &ProbeScope::everything(), &QuirkSet::default(), 7);
        let reason = |e: &Endpoint| match &link_of(e).availability {
            Availability::Unknown { reason, .. } => *reason,
            a => panic!("{a:?}"),
        };
        assert_eq!(reason(&eps[0]), UnknownReason::NotExposed);
        assert_eq!(reason(&eps[1]), UnknownReason::NotImplemented);
    }

    #[test]
    fn a_layer_is_read_only_when_every_endpoint_has_it() {
        let unknown = Availability::Unknown {
            reason: UnknownReason::NotExposed,
            detail: None,
        };
        assert_eq!(combined(&[Availability::Read], "none"), Availability::Read);
        assert_eq!(
            combined(&[Availability::Read, Availability::Partial], "none"),
            Availability::Partial
        );
        assert_eq!(
            combined(&[Availability::Read, unknown.clone()], "none"),
            Availability::Partial
        );
        assert_eq!(combined(std::slice::from_ref(&unknown), "none"), unknown);
        assert!(matches!(
            combined(&[], "none"),
            Availability::Unknown { .. }
        ));
    }

    #[test]
    fn the_driver_comes_from_the_adapter_setupapi_lists() {
        use crate::windows::facts::DriverFacts;
        let mut f = facts();
        f.drivers = vec![DriverFacts {
            instance_id: r"PCI\VEN_1002&DEV_744C&SUBSYS_0E3B1002&REV_C8\4&1&0&0008".into(),
            service: Some("amdkmdag".into()),
            version: Some("31.0.21921.1000".into()),
            provider: Some("Test".into()),
            date: Some("1-1-2026".into()),
        }];
        // The first path names its adapter's device path; the second is matched by PCI ids.
        f.paths[0].adapter_path = Some(
            r"\\?\PCI#VEN_1002&DEV_744C&SUBSYS_0E3B1002&REV_C8#4&1&0&0008#{5b45201d-f2f2-4f3b-85bb-30ff1f953599}"
                .into(),
        );
        // The driver alone: the offered modes have their own test.
        let mut scope = ProbeScope::everything();
        scope.fields = Selection::Only(vec![FieldGroup::Driver]);
        let (eps, avail) = endpoints(&f, &scope, &QuirkSet::default(), 7);
        for e in &eps {
            let l = e
                .layers
                .iter()
                .find(|l| l.layer == LayerKind::KernelDriver)
                .unwrap();
            assert_eq!(l.availability, Availability::Read, "{l:?}");
            let Some(LayerDetail::KernelDriver(d)) = &l.detail else {
                panic!("{l:?}")
            };
            assert_eq!(d.driver.known().map(String::as_str), Some("amdkmdag"));
            assert_eq!(
                d.version
                    .as_ref()
                    .and_then(|v| v.known())
                    .map(String::as_str),
                Some("31.0.21921.1000")
            );
            assert!(d.parameters.known().is_none());
        }
        assert_eq!(avail[&LayerKind::KernelDriver], Availability::Read);
        // A device path that names another adapter doesn't fall back to the PCI ids.
        f.paths[0].adapter_path = Some(r"\\?\PCI#VEN_10DE&DEV_2684#4&2&0&0010#{0}".into());
        let (_, avail) = endpoints(&f, &scope, &QuirkSet::default(), 7);
        assert_eq!(avail[&LayerKind::KernelDriver], Availability::Partial);
    }

    #[test]
    fn offered_modes_stay_apart_from_the_edids() {
        use crate::windows::facts::OutputMode;
        let mode = |w, h, n, d| OutputMode {
            size: (w, h),
            refresh: Rational {
                numerator: n,
                denominator: d,
            },
            interlaced: false,
            bits: vec![8, 10],
        };
        let mut f = facts();
        f.adapters[0].outputs[0].modes = vec![
            mode(1920, 1080, 60000, 1001),
            mode(1920, 1080, 60, 1),
            mode(1280, 720, 50, 1),
        ];
        let (eps, _) = endpoints(&f, &ProbeScope::everything(), &QuirkSet::default(), 7);
        let layer = |e: &Endpoint, k| e.layers.iter().find(|l| l.layer == k).unwrap().clone();
        let drv = layer(&eps[0], LayerKind::KernelDriver);
        let offered = drv.caps.modes.as_ref().unwrap().known().unwrap();
        let rates: Vec<_> = offered.iter().map(|m| m.refresh_millihz).collect();
        assert_eq!(rates, [59940, 60000, 50000]);
        assert!(offered.iter().all(|m| m.sources == [ModeSource::Os]));
        // What the display supports stays in the sink chain, from the EDID.
        let chain = layer(&eps[0], LayerKind::SinkChain);
        let supported = chain.caps.modes.as_ref().unwrap().known().unwrap();
        assert!(!supported.is_empty());
        assert!(
            supported
                .iter()
                .all(|m| !m.sources.contains(&ModeSource::Os))
        );
        // One format's list failed: the other modes stay and the layer is partial.
        let mut one = f.clone();
        one.drivers = vec![crate::windows::facts::DriverFacts {
            instance_id: r"PCI\VEN_1002&DEV_744C&SUBSYS_0E3B1002\4&1".into(),
            service: Some("amdkmdag".into()),
            ..Default::default()
        }];
        let state = |f: &WindowsFacts| {
            let (eps, _) = endpoints(f, &ProbeScope::everything(), &QuirkSet::default(), 7);
            let l = layer(&eps[0], LayerKind::KernelDriver);
            (l.availability, l.caps.modes.unwrap().known().map(Vec::len))
        };
        assert_eq!(state(&one), (Availability::Read, Some(3)));
        one.adapters[0].outputs[0].modes_error = Some("10-bit list: 0x887a0004".into());
        assert_eq!(state(&one), (Availability::Partial, Some(3)));
        // Windows states no VRR range.
        assert!(matches!(
            drv.caps.vrr,
            Some(Value::Unknown {
                reason: UnknownReason::NotExposed,
                ..
            })
        ));
        // The second display has no DXGI output listed.
        let other = layer(&eps[1], LayerKind::KernelDriver);
        assert!(matches!(
            other.caps.modes,
            Some(Value::Unknown {
                reason: UnknownReason::NotExposed,
                ..
            })
        ));
        // Without the modes field group, none are read into the layer.
        let mut scope = ProbeScope::everything();
        scope.fields = Selection::Only(vec![FieldGroup::Driver]);
        let (eps, _) = endpoints(&f, &scope, &QuirkSet::default(), 7);
        assert!(layer(&eps[0], LayerKind::KernelDriver).caps.modes.is_none());
    }
}
