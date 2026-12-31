// SPDX-License-Identifier: LGPL-2.1-or-later
// Copied from AudioCaps v1.0.0 (commit 24ef6cd) crates/audiocaps-rules/src/facts.rs; the generic
// container is kept, the audio fact extraction is dropped and a small display set is added.
//! Facts: a snapshot flattened into named values that rules compare. Each fact keeps the
//! provenance and confidence of the model value it came from.
//!
//! Names: `g.*` system-wide, `e.*` the endpoint being checked, `app.*` what the application said
//! it will show. A fact that can't be known is simply absent; rules never fire on an absent fact.
//! Facts about the presentation path (`e.path.*`) describe the endpoint's preferred path (the
//! colour-managed Wayland path for HDR content when offered, else plain Wayland, X11, direct KMS).
//! The full catalogue is in `docs/rules.md`.

use std::collections::BTreeMap;

use serde::Serialize;
use serde_json::{Value as J, json};

use displaycaps_model::{
    Availability, ColorFormat, Confidence, DynamicHdr, Endpoint, Eotf, HdrFormat, LayerDetail,
    LayerKind, LinkSignal, Provenance, QuantRange, QuirkEffect, Sandbox, Snapshot, Source, Value,
};

use crate::paths;

/// One fact.
#[derive(Debug, Clone, PartialEq)]
pub struct Fact {
    /// The value.
    pub value: J,
    /// Where it came from.
    pub provenance: Option<Provenance>,
    /// How sure it is.
    pub confidence: Confidence,
}

/// A set of facts.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Facts {
    map: BTreeMap<String, Fact>,
}

impl Facts {
    /// A fact by name.
    pub fn get(&self, name: &str) -> Option<&Fact> {
        self.map.get(name)
    }

    /// Sets a derived fact.
    pub fn set(&mut self, name: &str, value: J) {
        if !value.is_null() {
            self.map.insert(
                name.into(),
                Fact {
                    value,
                    provenance: None,
                    confidence: Confidence::Measured,
                },
            );
        }
    }

    /// Sets a fact from a model value; an unknown value leaves the fact absent.
    pub fn set_value<T>(&mut self, name: &str, v: &Value<T>, f: impl Fn(&T) -> J) {
        if let Value::Known {
            value,
            confidence,
            provenance,
        } = v
        {
            let j = f(value);
            if !j.is_null() {
                self.map.insert(
                    name.into(),
                    Fact {
                        value: j,
                        provenance: Some(provenance.clone()),
                        confidence: *confidence,
                    },
                );
            }
        }
    }

    /// Merges another set (later wins).
    pub fn extend(&mut self, other: &Facts) {
        for (k, v) in &other.map {
            self.map.insert(k.clone(), v.clone());
        }
    }

    /// The same facts without those whose name starts with `prefix`.
    pub fn without_prefix(&self, prefix: &str) -> Facts {
        Facts {
            map: self
                .map
                .iter()
                .filter(|(k, _)| !k.starts_with(prefix))
                .map(|(k, v)| (k.clone(), v.clone()))
                .collect(),
        }
    }

    /// All names (for documentation and tests).
    pub fn names(&self) -> impl Iterator<Item = &str> {
        self.map.keys().map(String::as_str)
    }

    /// Builds facts from plain JSON (`{"e.connector": "hdmi", …}`), for rule tests.
    pub fn from_json(j: &J) -> Self {
        let mut f = Facts::default();
        if let Some(m) = j.as_object() {
            for (k, v) in m {
                f.set(k, v.clone());
            }
        }
        f
    }
}

/// The model's snake_case name of a unit-like enum value; for a value with data, the variant
/// name (`{"other": "x"}` gives `other`).
pub fn enum_name<T: Serialize>(v: &T) -> J {
    match serde_json::to_value(v) {
        Ok(s @ J::String(_)) => s,
        Ok(J::Object(m)) => m.keys().next().map_or(J::Null, |k| json!(k)),
        _ => J::Null,
    }
}

/// System-wide facts.
pub fn global(s: &Snapshot) -> Facts {
    let mut f = Facts::default();
    permission_facts(&mut f, s);
    let Some(env) = &s.environment else {
        return f;
    };
    f.set_value("g.os.family", &env.os, |o| enum_name(&o.family));
    f.set_value("g.sandbox.kind", &env.sandbox, |sb| {
        json!(match sb {
            Sandbox::None => "none",
            Sandbox::Flatpak { .. } => "flatpak",
            Sandbox::Snap { .. } => "snap",
            Sandbox::AppContainer => "app_container",
        })
    });
    let gaps = |sb: &Sandbox| match sb {
        Sandbox::Flatpak { missing, .. } | Sandbox::Snap { missing, .. } => missing.clone(),
        Sandbox::None | Sandbox::AppContainer => vec![],
    };
    f.set_value("g.sandbox.missing", &env.sandbox, |sb| {
        json!(gaps(sb).iter().map(|g| &g.permission).collect::<Vec<_>>())
    });
    f.set_value("g.sandbox.fixes", &env.sandbox, |sb| {
        json!(gaps(sb).iter().map(|g| &g.fix).collect::<Vec<_>>())
    });
    f.set_value("g.sandbox.required_missing", &env.sandbox, |sb| {
        json!(
            gaps(sb)
                .iter()
                .filter(|g| g.required)
                .map(|g| &g.permission)
                .collect::<Vec<_>>()
        )
    });
    f.set_value("g.sandbox.required_fixes", &env.sandbox, |sb| {
        json!(
            gaps(sb)
                .iter()
                .filter(|g| g.required)
                .map(|g| &g.fix)
                .collect::<Vec<_>>()
        )
    });
    f.set_value("g.session.kind", &env.session, |x| enum_name(&x.kind));
    f.set_value("g.compositor.kind", &env.session, |x| {
        x.compositor
            .as_ref()
            .map_or(J::Null, |c| enum_name(&c.kind))
    });
    f
}

/// `g.permission.denied`: the detail of every value or layer that is unknown because the account's
/// own file permissions refused it (`permission_denied`), in order and without repeats. Absent
/// when there is none.
fn permission_facts(f: &mut Facts, s: &Snapshot) {
    fn walk(j: &J, out: &mut Vec<String>) {
        match j {
            J::Object(o) => {
                if o.get("reason") == Some(&json!("permission_denied")) {
                    let d = o
                        .get("detail")
                        .and_then(J::as_str)
                        .unwrap_or("a device node")
                        .to_string();
                    if !out.contains(&d) {
                        out.push(d);
                    }
                }
                o.values().for_each(|v| walk(v, out));
            }
            J::Array(a) => a.iter().for_each(|v| walk(v, out)),
            _ => {}
        }
    }
    let mut out = vec![];
    if let Ok(j) = serde_json::to_value(s) {
        walk(&j, &mut out);
    }
    if !out.is_empty() {
        f.set("g.permission.denied", json!(out));
    }
}

/// System-wide facts that don't come from the environment layer: what the application said it
/// will show (`app.*`) and the decode layer's sandbox driver gaps (`g.decode.gaps`).
pub fn global_extra(s: &Snapshot) -> Facts {
    let mut f = Facts::default();
    if let Some(c) = &s.content {
        f.set("app.content", json!(true));
        f.set("app.hdr", c.hdr.map_or(J::Null, |h| enum_name(&h)));
        f.set("app.bit_depth", c.bit_depth.map_or(J::Null, |d| json!(d)));
        f.set(
            "app.frame_rate_hz",
            c.frame_rate_millihz
                .map_or(J::Null, |r| json!(f64::from(r) / 1000.0)),
        );
        f.set("app.codec", c.codec.map_or(J::Null, |x| enum_name(&x)));
        f.set(
            "app.needs_chroma",
            c.needs_chroma.map_or(J::Null, |x| enum_name(&x)),
        );
    }
    // Driver gaps are per GPU and the same on every endpoint: take them once.
    let mut gaps: Vec<String> = vec![];
    let mut decode_read = false;
    for e in &s.endpoints {
        if let Some(LayerDetail::Decode(d)) =
            paths::layer(e, LayerKind::Decode).and_then(|l| l.detail.as_ref())
        {
            decode_read = true;
            for dev in &d.devices {
                if let Some(g) = &dev.driver_gap {
                    let api = match dev.api {
                        displaycaps_model::DecodeApi::VaApi => "VA-API",
                        displaycaps_model::DecodeApi::VulkanVideo => "Vulkan Video",
                        displaycaps_model::DecodeApi::D3d11 => "Direct3D 11",
                    };
                    let line = format!(
                        "{api} driver {} for {} ({})",
                        g.expected_driver,
                        dev.card
                            .as_deref()
                            .or(dev.render_node.as_deref())
                            .unwrap_or("a GPU"),
                        g.kernel_driver
                    );
                    if !gaps.contains(&line) {
                        gaps.push(line);
                    }
                }
            }
        }
    }
    if decode_read {
        f.set("g.decode.gaps", json!(gaps));
    }
    f
}

fn hz(millihz: u32) -> J {
    json!(f64::from(millihz) / 1000.0)
}

/// Facts about one endpoint. `prev` is the same endpoint in the previous snapshot, if any.
pub fn endpoint(s: &Snapshot, e: &Endpoint, prev: Option<&Endpoint>) -> Facts {
    let mut f = Facts::default();
    f.set("e.class", enum_name(&e.class));
    f.set_value("e.connector", &e.connector, enum_name);
    f.set_value("e.status", &e.status, enum_name);
    match paths::session(s, e) {
        paths::Session::Wayland => f.set("e.session", json!("wayland")),
        paths::Session::X11 => f.set("e.session", json!("x11")),
        paths::Session::Windows => f.set("e.session", json!("windows")),
        paths::Session::None => f.set("e.session", json!("none")),
        paths::Session::Unknown => {}
    }
    sink_facts(&mut f, e, prev);
    kms_facts(&mut f, s, e);
    compositor_facts(&mut f, s, e);
    path_facts(&mut f, s, e);
    f
}

fn sink_facts(f: &mut Facts, e: &Endpoint, prev: Option<&Endpoint>) {
    // "No sink" only when the sink layer says the kernel has no EDID (or read it and found none),
    // not when the sink is out of scope or its EDID couldn't be read (a sandbox, an I/O error).
    let Some(sink) = &e.sink else {
        let connected = e.status.known().map(enum_name) == Some(json!("connected"));
        let no_edid = match paths::layer(e, LayerKind::SinkChain).map(|l| &l.availability) {
            Some(Availability::Read) => true,
            Some(Availability::Unknown {
                reason: displaycaps_model::UnknownReason::NotExposed,
                detail: Some(d),
            }) => d.contains("no EDID"),
            _ => false,
        };
        if connected && no_edid {
            f.set("e.sink.present", json!(false));
        }
        return;
    };
    f.set("e.sink.present", json!(true));
    f.set_value("e.sink.edid_valid", &sink.edid, |i| {
        json!(i.checksums_valid)
    });
    if let (Some(p), Some(now)) = (
        prev.and_then(|p| p.sink.as_ref())
            .and_then(|s| s.identity.sink_key.known()),
        sink.identity.sink_key.known(),
    ) {
        f.set("e.sink.changed", json!(p != now));
    } else if let Some(p) = prev
        && p.sink.is_none()
    {
        f.set("e.sink.changed", json!(true));
    }
    f.set_value("e.sink.model", &sink.identity.model_name, |m| json!(m));
    let v = &sink.video;
    if let Some(h) = &v.hdr {
        f.set_value("e.sink.hdr_formats", h, |h| {
            json!(h.formats.iter().map(enum_name).collect::<Vec<_>>())
        });
        f.set_value("e.sink.hdr_static", h, |h| {
            json!(h.eotfs.iter().any(|x| matches!(x, Eotf::Pq | Eotf::Hlg)))
        });
        f.set_value("e.sink.dynamic_hdr", h, |h| {
            let mut v: Vec<J> = h
                .formats
                .iter()
                .filter(|x| matches!(x, HdrFormat::DolbyVision | HdrFormat::Hdr10Plus))
                .map(enum_name)
                .collect();
            for d in &h.dynamic {
                let n = match d {
                    DynamicHdr::Hdr10Plus { .. } => json!("hdr10_plus"),
                    DynamicHdr::DolbyVision { .. } => json!("dolby_vision"),
                    DynamicHdr::Other { metadata_type } => json!(format!("type_{metadata_type}")),
                };
                if !v.contains(&n) {
                    v.push(n);
                }
            }
            json!(v)
        });
        f.set_value("e.sink.max_luminance_nits", h, |h| {
            h.max_luminance_nits.map_or(J::Null, |n| json!(n))
        });
    }
    if let Some(vrr) = &v.vrr {
        f.set_value("e.sink.vrr_min_hz", vrr, |r| hz(r.min_millihz));
        f.set_value("e.sink.vrr_max_hz", vrr, |r| hz(r.max_millihz));
        f.set_value("e.sink.vrr_lfc", vrr, |r| json!(r.supports_lfc()));
    }
    if let Some(q) = &v.quantization {
        f.set_value("e.sink.rgb_range_selectable", q, |q| {
            json!(q.rgb_selectable)
        });
    }
    f.set_value("e.sink.allm", &sink.link, |l| {
        l.allm.map_or(J::Null, |a| json!(a))
    });
    f.set_value("e.sink.frl", &sink.link, |l| json!(l.max_frl.is_some()));
    f.set_value("e.sink.max_tmds_mhz", &sink.link, |l| {
        l.max_tmds_character_rate_khz
            .map_or(J::Null, |k| json!(k / 1000))
    });
    f.set_value("e.sink.chain", &sink.chain, |c| {
        json!(c.iter().map(|d| enum_name(&d.kind)).collect::<Vec<_>>())
    });
    f.set(
        "e.sink.quirks",
        json!(sink.quirks.iter().map(|q| &q.id).collect::<Vec<_>>()),
    );
    // Implausible data: a zero peak luminance, an EDID 1.4 without range limits, a quirk that
    // corrects the EDID.
    let mut suspect = vec![];
    if let Some(Value::Known { value: h, .. }) = &v.hdr
        && h.eotfs.iter().any(|x| matches!(x, Eotf::Pq | Eotf::Hlg))
        && h.max_luminance_nits.is_some_and(|n| n < 1.0)
    {
        suspect.push(json!("zero_peak_luminance"));
    }
    if let Some(i) = sink.edid.known()
        && i.range_limits.is_none()
        // Required in EDID 1.3; optional in 1.4 (unless continuous frequency, not kept here).
        && i.version.starts_with("1.3")
        && !e.class.eq(&displaycaps_model::EndpointClass::Internal)
    {
        suspect.push(json!("no_range_limits"));
    }
    if sink.quirks.iter().any(|q| {
        q.effects
            .iter()
            .any(|x| matches!(x, QuirkEffect::PeakLuminance { .. }))
    }) {
        suspect.push(json!("quirk_corrects_edid"));
    }
    if sink.edid.known().is_some() {
        f.set("e.sink.suspect", json!(suspect));
    }
}

fn kms_facts(f: &mut Facts, s: &Snapshot, e: &Endpoint) {
    if let Some(k) = paths::kms(e) {
        if let Some(v) = &k.max_bpc {
            f.set_value("e.kms.max_bpc", v, |b| json!(b));
        }
        if let Some(v) = &k.broadcast_rgb {
            f.set_value("e.kms.broadcast_rgb", v, |b| json!(b));
        }
        if let Some(v) = &k.vrr_capable {
            f.set_value("e.kms.vrr_capable", v, |b| json!(b));
        }
        if let Some(v) = &k.vrr_enabled {
            f.set_value("e.kms.vrr_enabled", v, |b| json!(b));
        }
        if let Some(v) = &k.colorspace {
            f.set_value("e.kms.colorspace", v, |b| json!(b));
        }
        if let Some(v) = &k.hdr_output_metadata {
            f.set_value("e.kms.hdr_metadata", v, |m| match m {
                None => json!("none"),
                Some(h) => enum_name(&h.eotf),
            });
        }
        // The active mode is a CE mode (a VIC the sink lists): HDMI expects limited-range RGB.
        if let (Some(Some(m)), Some(sink)) = (k.active_mode.known(), &e.sink)
            && let Some(Value::Known { value: modes, .. }) = &sink.video.modes
        {
            // The sink lists CTA modes at whole-hertz rates; 59.94 Hz is the same CTA mode.
            let ce = modes.iter().any(|x| {
                (x.vic.is_some() || x.hdmi_vic.is_some())
                    && (paths::same_mode(x, m)
                        || (x.width == m.width
                            && x.height == m.height
                            && x.interlaced == m.interlaced
                            && paths::alternate_rate(x)
                                .is_some_and(|a| paths::same_rate(a, m.refresh_millihz))))
            });
            f.set("e.mode.ce", json!(ce));
        }
    }
    if let Some(l) = paths::link(e) {
        f.set_value("e.link.signal", &l.signal, |sig| {
            json!(match sig {
                LinkSignal::Tmds { .. } => "tmds",
                LinkSignal::Frl { .. } => "frl",
                LinkSignal::DisplayPort { .. } => "display_port",
                LinkSignal::Virtual => "virtual",
            })
        });
        f.set_value("e.link.color_format", &l.color_format, enum_name);
        f.set_value("e.link.chroma_subsampled", &l.color_format, |c| {
            json!(matches!(c, ColorFormat::Ycbcr422 | ColorFormat::Ycbcr420))
        });
        f.set_value("e.link.bit_depth", &l.bit_depth, |b| json!(b));
        if let Some(r) = &l.range {
            f.set_value("e.link.range", r, |r| {
                json!(match r {
                    QuantRange::Limited => "limited",
                    QuantRange::Full => "full",
                })
            });
        }
        // Better formats rejected because TMDS can't carry them (and no FRL link is up).
        let tmds = l.rejected.iter().any(|r| r.reason.contains("TMDS needs"));
        let not_frl = !matches!(l.signal.known(), Some(LinkSignal::Frl { .. }));
        f.set("e.link.tmds_capped", json!(tmds && not_frl));
        f.set(
            "e.link.rejected",
            json!(l.rejected.iter().map(|r| &r.reason).collect::<Vec<_>>()),
        );
    }
    // The driver's HDMI FRL gate, from its name, module parameters and the kernel version.
    if let Some(d) = paths::driver(e)
        && let (Some(name), Some(params)) = (d.driver.known(), d.parameters.known())
    {
        let kernel = s
            .environment
            .as_ref()
            .and_then(|env| env.kernel.known())
            .and_then(|k| displaycaps_link::policy::kernel_version(k));
        let gate = displaycaps_link::policy::frl_gate(Some(name), kernel, params);
        f.set(
            "e.driver.frl",
            match gate {
                displaycaps_link::FrlGate::Enabled => json!("enabled"),
                displaycaps_link::FrlGate::DisabledByDriver(_) => json!("disabled_by_driver"),
                displaycaps_link::FrlGate::Unsupported => json!("unsupported"),
                displaycaps_link::FrlGate::Unknown => J::Null,
            },
        );
        f.set("e.driver.name", json!(name));
    }
}

fn compositor_facts(f: &mut Facts, s: &Snapshot, e: &Endpoint) {
    if let Some(cm) = paths::color_managed(s, e) {
        f.set("e.compositor.color_managed", json!(cm));
    }
    let Some(c) = paths::compositor(e) else {
        return;
    };
    f.set("e.compositor.kind", enum_name(&c.compositor));
    if let Some(v) = &c.hdr_enabled {
        f.set_value("e.compositor.hdr_enabled", v, |b| json!(b));
    }
    if let Some(v) = &c.hdr_available {
        f.set_value("e.compositor.hdr_available", v, |b| json!(b));
    }
    if let Some(v) = &c.wide_color_enabled {
        f.set_value("e.compositor.wide_color_enabled", v, |b| json!(b));
    }
    if let Some(v) = &c.vrr_policy {
        f.set_value("e.compositor.vrr_policy", v, enum_name);
    }
    if let Some(v) = &c.rgb_range {
        f.set_value("e.compositor.rgb_range", v, |b| json!(b));
    }
}

fn path_facts(f: &mut Facts, s: &Snapshot, e: &Endpoint) {
    let Some(path) = paths::preferred_path(e, s.content.as_ref()) else {
        return;
    };
    let Some(eff) = e.effective.iter().find(|x| x.presentation_path == path) else {
        return;
    };
    f.set("e.path.kind", enum_name(&path));
    f.set(
        "e.path.partial",
        json!(eff.availability == Availability::Partial),
    );
    if let Some(Value::Known { value: h, .. }) = &eff.caps.hdr {
        f.set(
            "e.path.hdr_formats",
            json!(h.formats.iter().map(enum_name).collect::<Vec<_>>()),
        );
        let dynamic: Vec<J> = h
            .formats
            .iter()
            .filter(|x| matches!(x, HdrFormat::DolbyVision | HdrFormat::Hdr10Plus))
            .map(enum_name)
            .collect();
        f.set("e.path.dynamic_hdr", json!(dynamic));
    }
    // Dynamic HDR on any path (none carries it today, but a path that did would count).
    let any_dynamic = e.effective.iter().any(|x| {
        x.caps
            .hdr
            .as_ref()
            .and_then(|h| h.known())
            .is_some_and(|h| {
                h.formats
                    .iter()
                    .any(|f| matches!(f, HdrFormat::DolbyVision | HdrFormat::Hdr10Plus))
            })
    });
    // On Windows nothing states whether dynamic metadata is passed on, so the fact stays unknown.
    let known = any_dynamic || paths::session(s, e) != paths::Session::Windows;
    if !e.effective.is_empty() && known {
        f.set("e.paths.dynamic_hdr", json!(any_dynamic));
    }
    let Some(c) = &s.content else {
        return;
    };
    match crate::query::can_show(s, &e.id, path, c) {
        crate::query::Answer::Yes => f.set("e.path.can_show", json!("yes")),
        crate::query::Answer::No { hop, reason } => {
            f.set("e.path.can_show", json!("no"));
            f.set("e.path.blocked_at", enum_name(&hop));
            f.set("e.path.blocked_reason", json!(reason));
        }
        crate::query::Answer::Unknown(_) => f.set("e.path.can_show", json!("unknown")),
    }
    if let Some(hw) = paths::hw_decode(&eff.caps, c) {
        f.set("app.decode_hw", json!(hw));
    }
    // Refresh against the content's frame rate.
    if let Some(fr) = c.frame_rate_millihz
        && let Some(m) = paths::active_mode(e)
    {
        f.set(
            "e.path.refresh_fits",
            json!(paths::rate_fits(m.refresh_millihz, fr)),
        );
        f.set("e.mode.refresh_hz", hz(m.refresh_millihz));
        if let Some(Value::Known { value: modes, .. }) = &eff.caps.modes {
            let better = modes.iter().find_map(|x| {
                (x.width == m.width && x.height == m.height && !x.interlaced)
                    .then(|| paths::fitting_rate(x, fr).map(|r| (x, r)))
                    .flatten()
            });
            f.set("e.path.fitting_mode_exists", json!(better.is_some()));
            if let Some((b, r)) = better {
                f.set(
                    "e.path.fitting_mode",
                    json!(format!(
                        "{}×{} at {:.3} Hz",
                        b.width,
                        b.height,
                        f64::from(r) / 1000.0
                    )),
                );
            }
        }
    }
    if let Ok(r) = crate::recommend::best_mode_for(s, &e.id, path, c) {
        f.set(
            "e.recommended",
            json!(format!(
                "{}×{} at {:.3} Hz, {:?} {}-bit{}",
                r.mode.width,
                r.mode.height,
                f64::from(r.mode.refresh_millihz) / 1000.0,
                r.color_format,
                r.bit_depth,
                r.hdr.map(|h| format!(", {h:?}")).unwrap_or_default()
            )),
        );
    }
}

/// A provenance for facts derived by the engine.
pub fn derived(layer: LayerKind, at: u64, what: &str) -> Provenance {
    Provenance {
        layer,
        source: Source::derived(what.to_string()),
        read_at_ms: at,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use displaycaps_model::PermissionGap;
    use serde_json::json;

    #[test]
    fn set_get_extend_and_prefix() {
        let mut a = Facts::from_json(&json!({"g.x": 1, "e.y": 2, "n": null}));
        assert!(a.get("n").is_none(), "null facts are absent");
        assert_eq!(a.get("g.x").unwrap().value, json!(1));
        let b = Facts::from_json(&json!({"e.y": 3, "e.z": 4}));
        a.extend(&b);
        assert_eq!(a.get("e.y").unwrap().value, json!(3));
        let g = a.without_prefix("e.");
        assert_eq!(g.names().collect::<Vec<_>>(), ["g.x"]);
    }

    #[test]
    fn unknown_values_leave_facts_absent() {
        let mut f = Facts::default();
        let v: Value<u32> = Value::unknown(displaycaps_model::UnknownReason::NotExposed, None);
        f.set_value("e.n", &v, |n| json!(n));
        assert!(f.get("e.n").is_none());
    }

    #[test]
    fn enum_names() {
        assert_eq!(
            enum_name(&displaycaps_model::ConnectorType::DisplayPort),
            json!("display_port")
        );
        assert_eq!(
            enum_name(&displaycaps_model::ConnectorType::Other("X".into())),
            json!("other")
        );
    }

    #[test]
    fn sandbox_facts_split_required_from_optional() {
        let gap = |p: &str, required| PermissionGap {
            permission: p.into(),
            layers: vec![LayerKind::Kms],
            fix: format!("fix {p}"),
            required,
        };
        let s = crate::tests::snapshot_with_sandbox(Sandbox::Flatpak {
            granted: vec![],
            missing: vec![gap("--device=dri", true), gap("--talk-name=x", false)],
        });
        let g = global(&s);
        assert_eq!(g.get("g.sandbox.kind").unwrap().value, json!("flatpak"));
        assert_eq!(
            g.get("g.sandbox.missing").unwrap().value,
            json!(["--device=dri", "--talk-name=x"])
        );
        assert_eq!(
            g.get("g.sandbox.required_missing").unwrap().value,
            json!(["--device=dri"])
        );
        assert_eq!(
            g.get("g.sandbox.required_fixes").unwrap().value,
            json!(["fix --device=dri"])
        );
        assert_eq!(g.get("g.os.family").unwrap().value, json!("debian"));
        assert_eq!(g.get("g.session.kind").unwrap().value, json!("wayland"));
        assert!(g.get("g.compositor.kind").is_none());
    }
}
