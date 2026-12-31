// SPDX-License-Identifier: LGPL-2.1-or-later
//! Endpoints from what Windows reports (Phase 10.3): one per active display path.
//!
//! - The sink chain comes from the monitor's EDID, with the parser and sink record Linux uses, so
//!   the sink key is the same for the same display.
//! - Host hardware is the DXGI adapter that drives the path.
//! - The driver layer, KMS and the link aren't read on Windows yet, and say so per endpoint.
//!
//! Everything here is plain data, so it is tested on every OS.
#![cfg_attr(not(windows), allow(dead_code))] // tested everywhere, used on Windows

use std::collections::BTreeMap;

use displaycaps_model::{
    Availability, CapabilitySet, Confidence, ConnectionStatus, ConnectorType, CorrelationId,
    CorrelationKey, Endpoint, EndpointClass, EndpointId, FieldGroup, Gpu, HostDetail,
    LayerCapabilities, LayerDetail, LayerKind, ProbeScope, Provenance, Source, UnknownReason,
    Value,
};
use displaycaps_rules::quirks::QuirkSet;

use super::facts::{PathFacts, WindowsFacts, instance_of};
use crate::compositor::facts::from_hex;
use crate::drm::sysfs;

/// The endpoint layers Windows answers for. The compositor (DWM) and decode layers are attached
/// elsewhere, or not yet.
pub(crate) const LAYERS: [LayerKind; 5] = [
    LayerKind::SinkChain,
    LayerKind::HostHardware,
    LayerKind::KernelDriver,
    LayerKind::Kms,
    LayerKind::Link,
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

fn not_read(layer: LayerKind, detail: &str) -> LayerCapabilities {
    LayerCapabilities {
        layer,
        availability: Availability::Unknown {
            reason: UnknownReason::NotImplemented,
            detail: Some(detail.into()),
        },
        caps: CapabilitySet::default(),
        detail: None,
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
        let adapter = facts.adapters.iter().find(|a| a.luid == p.adapter_luid);
        let mut ep = Endpoint {
            id,
            class,
            connector: Value::measured(ctype, prov(LayerKind::HostHardware, qdc, now)),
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
            ep.layers.push(not_read(
                LayerKind::KernelDriver,
                "the Windows display driver isn't read yet",
            ));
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
        if lay(LayerKind::Link) {
            ep.layers.push(not_read(
                LayerKind::Link,
                "the link isn't worked out on Windows yet",
            ));
        }
        if field(FieldGroup::Identity)
            && let Some(key) = sink_key
        {
            ep.correlation.push(CorrelationKey {
                id: CorrelationId::SinkKey { key },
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
    use crate::windows::facts::{AdapterFacts, MonitorFacts, OutputFacts, Rational};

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
                },
                MonitorFacts {
                    instance_id: r"DISPLAY\TST0002\5&1&0&UID2".into(),
                    edid_hex: None,
                    error: Some("RegQueryValueEx(EDID): 2".into()),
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
}
