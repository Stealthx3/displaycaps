// SPDX-License-Identifier: LGPL-2.1-or-later
// Adapted from AudioCaps v1.0.0 (commit 24ef6cd) crates/audiocaps-rules/src/paths.rs: the
// accumulate-per-layer shape (intersect, note the limiting layer, mark gaps partial) is kept; the
// audio fields and access paths are replaced by display fields and presentation paths, and path
// reports describe video hops.
//! Effective sets and path reports, computed from a snapshot's per-layer capabilities. Pure, no
//! I/O.
//!
//! - **Presentation paths.** Every endpoint with a sink gets one effective set per
//!   [`PresentationPath`]. A path this session can't offer (direct KMS under a compositor, Wayland
//!   in an X11 session, colour-managed surfaces without color-management-v1) is `unknown` with the
//!   reason; a path that can only be guessed at (session unknown, Xwayland) is `partial`. A
//!   Windows endpoint gets Windows' paths, any other the Linux ones.
//! - **Effective set.** Layers, far end first: the sink's EDID, KMS (the driver's mode list and
//!   `max bpc`, `vrr_capable`, the HDR and colorspace properties), the link (its `max bpc`), and
//!   for compositor paths the compositor (its modes, HDR and wide-colour switches, VRR policy).
//!   On Windows the mode list is the one Windows offers (driver layer) and KMS is left out.
//!   `limited_by` names the layer that narrowed each field group. A layer that couldn't be read is
//!   skipped and the set is `partial`.
//! - **Path report**: [`report`] lists the hops from the application to the sink with the format
//!   each carries, data rates on the link, the losses at each hop and the bottleneck (the first
//!   hop that loses something).

use displaycaps_model::{
    Availability, CapabilitySet, ColorFormat, ColorFormatSupport, Colorimetry, CompositorKind,
    CompositorOutput, ContentRequest, DecodeProfile, DriverDetail, EffectiveSet, Endpoint, Eotf,
    FieldGroup, HdrCapabilities, HdrFormat, Hop, HopKind, KmsState, LayerCapabilities, LayerDetail,
    LayerKind, Limit, LinkLimits, LinkSignal, LinkState, Loss, LossKind, Mode, PathReport,
    PresentationPath, Provenance, QuantRange, SessionKind, Snapshot, UnknownReason, Value,
    VideoFormat, VrrPolicy, VrrRange,
};

use crate::facts::derived;

/// The layer of an endpoint, if reported.
pub fn layer(e: &Endpoint, k: LayerKind) -> Option<&LayerCapabilities> {
    e.layers.iter().find(|l| l.layer == k)
}

/// The KMS state, when read.
pub fn kms(e: &Endpoint) -> Option<&KmsState> {
    match layer(e, LayerKind::Kms).and_then(|l| l.detail.as_ref()) {
        Some(LayerDetail::Kms(k)) => Some(k),
        _ => None,
    }
}

/// The inferred link state, when worked out.
pub fn link(e: &Endpoint) -> Option<&LinkState> {
    match layer(e, LayerKind::Link).and_then(|l| l.detail.as_ref()) {
        Some(LayerDetail::Link(k)) => Some(k),
        _ => None,
    }
}

/// The compositor's view of the output, when read.
pub fn compositor(e: &Endpoint) -> Option<&CompositorOutput> {
    match layer(e, LayerKind::Compositor).and_then(|l| l.detail.as_ref()) {
        Some(LayerDetail::Compositor(c)) => Some(c),
        _ => None,
    }
}

/// The kernel driver detail, when read.
pub fn driver(e: &Endpoint) -> Option<&DriverDetail> {
    match layer(e, LayerKind::KernelDriver).and_then(|l| l.detail.as_ref()) {
        Some(LayerDetail::KernelDriver(d)) => Some(d),
        _ => None,
    }
}

/// The mode the output runs: KMS' active mode, or on Windows the desktop's (DWM's) mode.
pub fn active_mode(e: &Endpoint) -> Option<&Mode> {
    if let Some(k) = kms(e) {
        return k.active_mode.known()?.as_ref();
    }
    compositor(e)
        .filter(|c| c.compositor == CompositorKind::Dwm)
        .and_then(|c| known(&c.mode))
}

/// The session the application runs in, as far as the snapshot tells.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Session {
    /// A Wayland session.
    Wayland,
    /// An X11 session.
    X11,
    /// The Windows desktop.
    Windows,
    /// No display session (console, service, kiosk).
    None,
    /// Not known (environment layer out of scope or unreadable, no compositor seen).
    Unknown,
}

/// The session: from the environment layer, else from the compositor that reported the output
/// (Xorg means X11, DWM Windows, any other compositor Wayland) or from a Windows endpoint's id.
pub fn session(s: &Snapshot, e: &Endpoint) -> Session {
    if let Some(si) = s.environment.as_ref().and_then(|env| env.session.known()) {
        return match si.kind {
            SessionKind::Wayland => Session::Wayland,
            SessionKind::X11 => Session::X11,
            SessionKind::Windows => Session::Windows,
            SessionKind::None => Session::None,
        };
    }
    match compositor(e).map(|c| c.compositor) {
        Some(CompositorKind::Xorg) => Session::X11,
        Some(CompositorKind::Dwm) => Session::Windows,
        Some(_) => Session::Wayland,
        None if e.id.0.starts_with("win:") => Session::Windows,
        None => Session::Unknown,
    }
}

/// Whether the compositor offers color-management-v1: from the session's protocol list, else from
/// an output image description (which only color-management-v1 or the compositor's own colour
/// API gives). `None` when not known.
pub fn color_managed(s: &Snapshot, e: &Endpoint) -> Option<bool> {
    if let Some(si) = s.environment.as_ref().and_then(|env| env.session.known())
        && si.kind == SessionKind::Wayland
        && !si.protocols.is_empty()
    {
        return Some(
            si.protocols
                .iter()
                .any(|p| p.starts_with("wp_color_manager_v1")),
        );
    }
    let c = compositor(e)?;
    match &c.image_description {
        Some(Value::Known { .. }) => Some(true),
        _ => None,
    }
}

/// Whether `path` can be used in this session: `Ok(partial)`, or why not.
fn path_state(
    path: PresentationPath,
    session: Session,
    cm: Option<bool>,
) -> Result<bool, (UnknownReason, String)> {
    use PresentationPath as P;
    let no_session = || {
        Err((
            UnknownReason::NoSession,
            "no Wayland or X11 session is reachable".to_string(),
        ))
    };
    match (path, session) {
        (_, Session::Unknown) => Ok(true),
        (P::DxgiFlipHdr | P::DxgiFlip | P::DxgiExclusiveFullscreen | P::Gdi, s) => {
            if s == Session::Windows {
                Ok(false)
            } else {
                Err((
                    UnknownReason::NotExposed,
                    "a presentation path of Windows".into(),
                ))
            }
        }
        (_, Session::Windows) => Err((
            UnknownReason::NotExposed,
            "Windows has none of the Linux presentation paths".into(),
        )),
        (P::WaylandColorManaged, Session::Wayland) => match cm {
            Some(true) => Ok(false),
            None => Ok(true),
            Some(false) => Err((
                UnknownReason::NotExposed,
                "the compositor offers no color-management-v1".into(),
            )),
        },
        (P::WaylandColorManaged | P::Wayland, Session::X11) => Err((
            UnknownReason::NotExposed,
            "an X11 session has no Wayland surfaces".into(),
        )),
        (P::Wayland, Session::Wayland) => Ok(false),
        (P::X11, Session::X11) => Ok(false),
        // Xwayland, when the compositor runs it.
        (P::X11, Session::Wayland) => Ok(true),
        (P::DirectKms, Session::None) => Ok(false),
        (P::DirectKms, _) => Err((
            UnknownReason::NotExposed,
            "the compositor is DRM master; direct KMS needs a session of its own (a VT or a DRM \
             lease)"
                .into(),
        )),
        (_, Session::None) => no_session(),
    }
}

/// Whether the compositor composes the path's surfaces into its own mode.
pub(crate) fn is_compositor_path(p: PresentationPath) -> bool {
    !matches!(
        p,
        PresentationPath::DirectKms | PresentationPath::DxgiExclusiveFullscreen
    )
}

fn sdr_only(p: PresentationPath) -> bool {
    matches!(
        p,
        PresentationPath::Wayland
            | PresentationPath::X11
            | PresentationPath::DxgiFlip
            | PresentationPath::Gdi
    )
}

/// Two refresh rates are the same mode within 0.05% (75 Hz and 74.994 Hz; not 24 and 23.976).
pub fn same_rate(a: u32, b: u32) -> bool {
    u64::from(a.abs_diff(b)) * 2000 <= u64::from(a.max(b))
}

/// Two modes are the same size, scan and refresh.
pub fn same_mode(a: &Mode, b: &Mode) -> bool {
    a.width == b.width
        && a.height == b.height
        && a.interlaced == b.interlaced
        && same_rate(a.refresh_millihz, b.refresh_millihz)
}

fn wide(c: Colorimetry) -> bool {
    !matches!(
        c,
        Colorimetry::Default | Colorimetry::Xvycc601 | Colorimetry::Xvycc709 | Colorimetry::Sycc601
    )
}

/// What survives so far on one path.
#[derive(Debug, Default)]
struct Acc {
    modes: Option<Vec<Mode>>,
    vrr: Option<VrrRange>,
    vrr_known: bool,
    color_formats: Option<Vec<ColorFormatSupport>>,
    hdr: Option<HdrCapabilities>,
    colorimetry: Option<Vec<Colorimetry>>,
    quantization: Option<displaycaps_model::QuantizationSupport>,
    link: Option<LinkLimits>,
    decode: Option<Vec<DecodeProfile>>,
    limits: Vec<Limit>,
    partial: bool,
}

impl Acc {
    fn limit(&mut self, layer: LayerKind, field: FieldGroup) {
        let l = Limit { layer, field };
        if !self.limits.contains(&l) {
            self.limits.push(l);
        }
    }

    /// Caps depths at `max`; returns whether anything was cut.
    fn cap_depth(&mut self, max: u8) -> bool {
        let Some(cf) = &mut self.color_formats else {
            return false;
        };
        let mut cut = false;
        for c in cf.iter_mut() {
            let before = c.bit_depths.len();
            c.bit_depths.retain(|d| *d <= max);
            cut |= c.bit_depths.len() < before;
        }
        cf.retain(|c| !c.bit_depths.is_empty());
        cut
    }

    /// Leaves SDR only; returns whether anything was cut.
    fn sdr_only(&mut self) -> bool {
        let Some(h) = &mut self.hdr else {
            return false;
        };
        let had = !h.formats.is_empty() || h.eotfs.iter().any(|e| *e != Eotf::TraditionalSdr);
        *h = HdrCapabilities {
            eotfs: vec![Eotf::TraditionalSdr],
            ..HdrCapabilities::default()
        };
        had
    }

    /// Drops dynamic HDR (HDR10+, Dolby Vision); returns whether anything was cut.
    fn static_hdr_only(&mut self) -> bool {
        let Some(h) = &mut self.hdr else {
            return false;
        };
        let before = h.formats.len() + h.dynamic.len();
        h.formats
            .retain(|f| matches!(f, HdrFormat::Hdr10 | HdrFormat::Hlg));
        h.dynamic.clear();
        h.formats.len() < before
    }

    fn narrow_colorimetry(&mut self) -> bool {
        let Some(c) = &mut self.colorimetry else {
            return false;
        };
        let before = c.len();
        c.retain(|x| !wide(*x));
        if !c.contains(&Colorimetry::Default) {
            c.insert(0, Colorimetry::Default);
        }
        c.len() < before
    }
}

/// The effective value, or the sink's own unknown (with its reason) when the path has none: a field
/// the sink couldn't state stays unknown, never "out of scope".
fn carry<T>(mine: Option<Value<T>>, sink: &Option<Value<T>>) -> Option<Value<T>> {
    match (mine, sink) {
        (Some(x), _) => Some(x),
        (None, Some(Value::Unknown { reason, detail })) => Some(Value::Unknown {
            reason: *reason,
            detail: detail.clone(),
        }),
        (None, _) => None,
    }
}

fn known<T>(v: &Option<Value<T>>) -> Option<&T> {
    v.as_ref().and_then(|v| v.known())
}

fn unreadable(l: Option<&LayerCapabilities>) -> bool {
    !matches!(l.map(|l| &l.availability), Some(Availability::Read))
}

/// The effective set for one path, and what was accumulated (for the path report).
fn effective(s: &Snapshot, e: &Endpoint, path: PresentationPath) -> EffectiveSet {
    let unknown = |reason, detail: String| EffectiveSet {
        presentation_path: path,
        availability: Availability::Unknown {
            reason,
            detail: Some(detail),
        },
        caps: CapabilitySet::default(),
        limited_by: vec![],
    };
    let sess = session(s, e);
    let partial = match path_state(path, sess, color_managed(s, e)) {
        Ok(p) => p,
        Err((r, d)) => return unknown(r, d),
    };
    let Some(sink) = &e.sink else {
        return unknown(UnknownReason::NotExposed, "no sink is connected".into());
    };
    let mut acc = Acc {
        partial,
        ..Acc::default()
    };
    // The sink.
    let v = &sink.video;
    acc.modes = known(&v.modes).cloned();
    acc.vrr = known(&v.vrr).copied();
    acc.vrr_known = v.vrr.is_some();
    acc.color_formats = known(&v.color_formats).cloned();
    acc.hdr = known(&v.hdr).cloned();
    acc.colorimetry = known(&v.colorimetry).cloned();
    acc.quantization = known(&v.quantization).copied();
    acc.link = sink.link.known().cloned();
    if v.modes.is_none() || unreadable(layer(e, LayerKind::SinkChain)) {
        acc.partial = true;
    }

    // KMS: the driver's mode list (what passed its link checks) and properties. Windows has no
    // KMS: the modes it offers are in the driver layer.
    let win = sess == Session::Windows;
    let kl = layer(e, LayerKind::Kms);
    let k = kms(e);
    let (modes_kind, ml) = if win {
        (LayerKind::KernelDriver, layer(e, LayerKind::KernelDriver))
    } else {
        (LayerKind::Kms, kl)
    };
    let offered = ml.and_then(|l| l.caps.modes.as_ref());
    if (win && offered.is_none_or(|m| m.known().is_none())) || (!win && unreadable(kl)) {
        acc.partial = true;
    }
    if let Some(Value::Known { value: km, .. }) = offered {
        let sink_modes = acc.modes.take().unwrap_or_default();
        if sink_modes
            .iter()
            .any(|m| !km.iter().any(|x| same_mode(m, x)))
        {
            acc.limit(modes_kind, FieldGroup::Modes);
        }
        // KMS modes, carrying the sink's flags (VIC, preferred, 4:2:0) where the sink lists them.
        acc.modes = Some(
            km.iter()
                .map(|m| match sink_modes.iter().find(|x| same_mode(m, x)) {
                    Some(x) => Mode {
                        timing: m.timing.or(x.timing),
                        sources: m.sources.clone(),
                        ..x.clone()
                    },
                    None => m.clone(),
                })
                .collect(),
        );
    }
    if let Some(k) = k {
        if k.vrr_capable.as_ref().and_then(|v| v.known()) == Some(&false)
            && acc.vrr.take().is_some()
        {
            acc.limit(LayerKind::Kms, FieldGroup::Vrr);
        }
        // Dynamic HDR has no KMS property: only static metadata (HDR_OUTPUT_METADATA) is sent.
        if acc.static_hdr_only() {
            acc.limit(LayerKind::Kms, FieldGroup::Hdr);
        }
        // A connector without HDR_OUTPUT_METADATA can't signal HDR on any path.
        match &k.hdr_output_metadata {
            None if !unreadable(kl) => {
                if acc.sdr_only() {
                    acc.limit(LayerKind::Kms, FieldGroup::Hdr);
                }
            }
            Some(Value::Known { .. }) => {}
            _ => acc.partial = true,
        }
        if path == PresentationPath::DirectKms {
            if k.colorspace.is_none() && acc.narrow_colorimetry() {
                acc.limit(LayerKind::Kms, FieldGroup::Colorimetry);
            }
        } else if let Some(max) = k.max_bpc.as_ref().and_then(|v| v.known()).copied()
            && acc.cap_depth(max)
        {
            // Under a compositor, `max bpc` is the compositor's choice; a direct-KMS app sets it.
            acc.limit(LayerKind::Kms, FieldGroup::ColorFormats);
        }
    } else if acc.static_hdr_only() {
        if win {
            // Whether Windows passes HDR10+ or Dolby Vision on isn't known: left out, not denied.
            acc.partial = true;
        } else {
            acc.limit(LayerKind::Kms, FieldGroup::Hdr);
        }
    }
    // Windows doesn't say whether variable refresh is on for a display.
    if win && acc.vrr.is_some() {
        acc.partial = true;
    }

    // The link: its `max bpc` (a compositor path's current request).
    let ll = layer(e, LayerKind::Link);
    if unreadable(ll) {
        acc.partial = true;
    }
    if let Some(Value::Known { value: lim, .. }) = ll.and_then(|l| l.caps.link.as_ref()) {
        let mut merged = acc.link.take().unwrap_or_default();
        if is_compositor_path(path) {
            merged.max_bpc = match (merged.max_bpc, lim.max_bpc) {
                (Some(a), Some(b)) => Some(a.min(b)),
                (a, b) => a.or(b),
            };
        }
        acc.link = Some(merged);
    }

    // The compositor. Exclusive fullscreen isn't composed, but Windows' HDR switch holds for it.
    let composed = is_compositor_path(path);
    if composed || path == PresentationPath::DxgiExclusiveFullscreen {
        let cl = layer(e, LayerKind::Compositor);
        let c = compositor(e);
        if unreadable(cl) {
            acc.partial = true;
        }
        if let Some(Value::Known { value: cm, .. }) = cl.and_then(|l| l.caps.modes.as_ref())
            && let Some(modes) = &mut acc.modes
        {
            let before = modes.len();
            modes.retain(|m| cm.iter().any(|x| same_mode(m, x)));
            if modes.len() < before {
                acc.limit(LayerKind::Compositor, FieldGroup::Modes);
            }
        }
        if sdr_only(path) {
            if acc.sdr_only() {
                acc.limit(LayerKind::Compositor, FieldGroup::Hdr);
            }
            if acc.narrow_colorimetry() {
                acc.limit(LayerKind::Compositor, FieldGroup::Colorimetry);
            }
        } else {
            let hdr_on = c.and_then(|c| known(&c.hdr_enabled)).copied();
            let wide_on = c
                .and_then(|c| known(&c.wide_color_enabled))
                .copied()
                .or(hdr_on);
            match hdr_on {
                Some(false) => {
                    if acc.sdr_only() {
                        acc.limit(LayerKind::Compositor, FieldGroup::Hdr);
                    }
                }
                Some(true) => {
                    if let Some(ch) = c.and_then(|c| known(&c.hdr))
                        && let Some(h) = &mut acc.hdr
                    {
                        let before = h.formats.len() + h.eotfs.len();
                        h.formats.retain(|f| ch.formats.contains(f));
                        h.eotfs.retain(|f| ch.eotfs.contains(f));
                        if h.formats.len() + h.eotfs.len() < before {
                            acc.limit(LayerKind::Compositor, FieldGroup::Hdr);
                        }
                    }
                }
                None => acc.partial = true,
            }
            // Automatic colour management: wide colour is composed, but what is sent isn't known.
            if win
                && c.and_then(|c| c.wide_color_enabled.as_ref())
                    .is_some_and(|w| w.known().is_none())
            {
                acc.partial = true;
            }
            if wide_on == Some(false) && acc.narrow_colorimetry() {
                acc.limit(LayerKind::Compositor, FieldGroup::Colorimetry);
            }
        }
        // Windows: a window keeps no more bits than DWM composes in (8 without Advanced Color, FP16
        // with it). GDI surfaces are 8 bits either way.
        if win && composed {
            let max = if path == PresentationPath::Gdi {
                Some(8)
            } else {
                c.and_then(|c| known(&c.composition_bit_depth)).copied()
            };
            match max {
                Some(max) => {
                    if acc.cap_depth(max) {
                        acc.limit(LayerKind::Compositor, FieldGroup::ColorFormats);
                    }
                }
                None => acc.partial = true,
            }
        }
        if let Some(c) = c.filter(|_| composed) {
            if known(&c.vrr_policy) == Some(&VrrPolicy::Never) && acc.vrr.take().is_some() {
                acc.limit(LayerKind::Compositor, FieldGroup::Vrr);
            }
            if let Some(max) = known(&c.max_bpc).copied()
                && acc.cap_depth(max)
            {
                acc.limit(LayerKind::Compositor, FieldGroup::ColorFormats);
            }
        }
    }

    // Decode: the same on every path (any GPU's decoder can feed any output).
    if let Some(dl) = layer(e, LayerKind::Decode) {
        acc.decode = known(&dl.caps.decode).cloned();
    }

    let p = derived(
        LayerKind::Environment,
        s.taken_at_ms,
        "intersection of the path's layers",
    );
    let iv = |x| Value::inferred(x, p.clone());
    let sv = &sink.video;
    let caps = CapabilitySet {
        modes: carry(acc.modes.map(iv), &sv.modes),
        vrr: if acc.vrr_known || acc.vrr.is_some() {
            acc.vrr.map(|v| Value::inferred(v, p.clone()))
        } else {
            None
        },
        color_formats: carry(
            acc.color_formats.map(|v| Value::inferred(v, p.clone())),
            &sv.color_formats,
        ),
        hdr: carry(acc.hdr.map(|v| Value::inferred(v, p.clone())), &sv.hdr),
        colorimetry: carry(
            acc.colorimetry.map(|v| Value::inferred(v, p.clone())),
            &sv.colorimetry,
        ),
        quantization: carry(
            acc.quantization.map(|v| Value::inferred(v, p.clone())),
            &sv.quantization,
        ),
        link: acc.link.map(|v| Value::inferred(v, p.clone())),
        decode: acc.decode.map(|v| Value::inferred(v, p.clone())),
    };
    EffectiveSet {
        presentation_path: path,
        availability: if acc.partial {
            Availability::Partial
        } else {
            Availability::Read
        },
        caps,
        limited_by: acc.limits,
    }
}

/// The effective sets of an endpoint, one per presentation path of its system (none without a
/// sink).
pub fn effective_sets(s: &Snapshot, e: &Endpoint) -> Vec<EffectiveSet> {
    if e.sink.is_none() {
        return vec![];
    }
    let paths = if session(s, e) == Session::Windows {
        PresentationPath::WINDOWS
    } else {
        PresentationPath::LINUX
    };
    paths.iter().map(|&p| effective(s, e, p)).collect()
}

/// The path an application would use by default on this endpoint: the colour-managed Wayland path
/// for HDR content when it is offered, else plain Wayland, X11, then direct KMS. On Windows the
/// flip model (with an HDR colour space for HDR content), then exclusive fullscreen and GDI.
/// `None` when no path can be evaluated.
pub fn preferred_path(e: &Endpoint, content: Option<&ContentRequest>) -> Option<PresentationPath> {
    let usable = |p: PresentationPath| {
        e.effective.iter().any(|x| {
            x.presentation_path == p && !matches!(x.availability, Availability::Unknown { .. })
        })
    };
    let hdr = content.is_none_or(|c| c.hdr.is_some());
    let order: &[PresentationPath] = if hdr {
        &[
            PresentationPath::WaylandColorManaged,
            PresentationPath::Wayland,
            PresentationPath::X11,
            PresentationPath::DirectKms,
            PresentationPath::DxgiFlipHdr,
            PresentationPath::DxgiFlip,
            PresentationPath::DxgiExclusiveFullscreen,
            PresentationPath::Gdi,
        ]
    } else {
        &[
            PresentationPath::Wayland,
            PresentationPath::WaylandColorManaged,
            PresentationPath::X11,
            PresentationPath::DirectKms,
            PresentationPath::DxgiFlip,
            PresentationPath::DxgiFlipHdr,
            PresentationPath::DxgiExclusiveFullscreen,
            PresentationPath::Gdi,
        ]
    };
    order.iter().copied().find(|p| usable(*p))
}

/// Path reports for every endpoint's usable paths (effective sets must be computed first).
pub fn attach_reports(s: &mut Snapshot) {
    let reports: Vec<Vec<PathReport>> = s
        .endpoints
        .iter()
        .map(|e| {
            e.effective
                .iter()
                .filter(|x| !matches!(x.availability, Availability::Unknown { .. }))
                .map(|x| report(s, e, x, s.content.as_ref()))
                .collect()
        })
        .collect();
    for (e, r) in s.endpoints.iter_mut().zip(reports) {
        e.paths = r;
    }
}

// ---------------------------------------------------------------------------------------------
// Path reports.

fn unknown_v<T>(d: &str) -> Value<T> {
    Value::unknown(UnknownReason::NotExposed, Some(d.to_string()))
}

/// Chroma resolution: 4:4:4 (RGB or YCbCr) 3, 4:2:2 2, 4:2:0 1.
pub fn chroma_rank(f: ColorFormat) -> u8 {
    match f {
        ColorFormat::Rgb | ColorFormat::Ycbcr444 => 3,
        ColorFormat::Ycbcr422 => 2,
        ColorFormat::Ycbcr420 => 1,
    }
}

fn fmt_name(f: ColorFormat) -> &'static str {
    match f {
        ColorFormat::Rgb => "RGB",
        ColorFormat::Ycbcr444 => "YCbCr 4:4:4",
        ColorFormat::Ycbcr422 => "YCbCr 4:2:2",
        ColorFormat::Ycbcr420 => "YCbCr 4:2:0",
    }
}

/// A short label for the link signal, e.g. `HDMI TMDS 594 MHz`.
pub fn signal_label(sig: &LinkSignal) -> String {
    match sig {
        LinkSignal::Tmds { character_rate_khz } => {
            format!("HDMI TMDS {} MHz", character_rate_khz / 1000)
        }
        LinkSignal::Frl { rate } => {
            format!("HDMI FRL {}×{} Gbit/s", rate.lanes, rate.gbps_per_lane)
        }
        LinkSignal::DisplayPort { link } => {
            format!("DisplayPort {}× {:?}", link.lanes, link.rate)
        }
        LinkSignal::Virtual => "virtual".into(),
    }
}

/// Whether `rate` shows `frame` without judder: a whole multiple within 0.05%.
pub fn rate_fits(rate: u32, frame: u32) -> bool {
    if frame == 0 {
        return false;
    }
    let k = (u64::from(rate) + u64::from(frame) / 2) / u64::from(frame);
    k >= 1
        && same_rate(
            rate,
            u32::try_from(k * u64::from(frame)).unwrap_or(u32::MAX),
        )
}

/// The refresh at which `m` shows `frame` without judder, if any: its own, or for a CTA-861 mode
/// (a VIC) at a whole-hertz rate, the 1000/1001 rate every such mode also runs at (24 and 23.976
/// Hz, 60 and 59.94 Hz), which the kernel lists as a mode of its own.
pub fn fitting_rate(m: &Mode, frame: u32) -> Option<u32> {
    if rate_fits(m.refresh_millihz, frame) {
        return Some(m.refresh_millihz);
    }
    let alt = alternate_rate(m)?;
    rate_fits(alt, frame).then_some(alt)
}

/// The 1000/1001 rate of a CTA-861 mode at a multiple of 6 Hz.
pub fn alternate_rate(m: &Mode) -> Option<u32> {
    // The kernel adds the 1000/1001 variant only for CTA modes whose rate is a multiple of 6 Hz
    // (24, 30, 60, 120, 240), never for the 25/50/100 Hz family.
    ((m.vic.is_some() || m.hdmi_vic.is_some()) && m.refresh_millihz.is_multiple_of(6000))
        .then(|| u32::try_from(u64::from(m.refresh_millihz) * 1000 / 1001).unwrap_or(0))
}

/// `m` at `rate` (its own or its 1000/1001 rate), with the pixel clock scaled to match.
pub fn at_rate(m: &Mode, rate: u32) -> Mode {
    if rate == m.refresh_millihz {
        return m.clone();
    }
    let mut out = m.clone();
    out.refresh_millihz = rate;
    if let Some(t) = &mut out.timing {
        t.pixel_clock_khz = u32::try_from(u64::from(t.pixel_clock_khz) * 1000 / 1001).unwrap_or(0);
    }
    out
}

/// A hardware decoder for the content, if the decode layer lists one: `Some(true)` with one,
/// `Some(false)` without, `None` when not known (decode check not run, or no codec given).
pub fn hw_decode(caps: &CapabilitySet, c: &ContentRequest) -> Option<bool> {
    let codec = c.codec?;
    let profiles = known(&caps.decode)?;
    Some(profiles.iter().any(|p| {
        p.codec == codec
            && c.profile
                .as_ref()
                .is_none_or(|want| p.profile.eq_ignore_ascii_case(want))
            && c.bit_depth
                .is_none_or(|d| p.bit_depths.is_empty() || p.bit_depths.contains(&d))
            && c.width
                .zip(p.max_width)
                .is_none_or(|(w, mw)| u32::from(w) <= mw)
            && c.height
                .zip(p.max_height)
                .is_none_or(|(h, mh)| u32::from(h) <= mh)
    }))
}

fn hdr_formats(caps: &CapabilitySet) -> Vec<HdrFormat> {
    known(&caps.hdr)
        .map(|h| h.formats.clone())
        .unwrap_or_default()
}

/// The path report for one effective set; `content` is what the application said it will show.
pub fn report(
    s: &Snapshot,
    e: &Endpoint,
    eff: &EffectiveSet,
    content: Option<&ContentRequest>,
) -> PathReport {
    let at = s.taken_at_ms;
    let p = || -> Provenance { derived(LayerKind::Environment, at, "path report") };
    let path = eff.presentation_path;
    let k = kms(e);
    let lk = link(e);
    let win = session(s, e) == Session::Windows;
    let active = active_mode(e).cloned();
    // On Windows the active mode is the desktop's; the GPU can scale it to another signal, so
    // past DWM it is inferred.
    let sent = |f: VideoFormat| {
        if win {
            Value::inferred(f, p())
        } else {
            Value::measured(f, p())
        }
    };
    let mut hops = vec![];

    // The application and its content.
    let app_format = content.and_then(|c| {
        Some(VideoFormat {
            width: c.width?,
            height: c.height?,
            rate_millihz: c.frame_rate_millihz?,
            color_format: None,
            bit_depth: c.bit_depth,
            hdr: c.hdr,
            colorimetry: c.colorimetry,
            range: None,
        })
    });
    hops.push(Hop {
        kind: HopKind::Application,
        label: "application".into(),
        format: match &app_format {
            Some(f) => Value::measured(f.clone(), p()),
            None => unknown_v("the application gave no content"),
        },
        rate_kbps: None,
        ceiling_kbps: None,
        losses: vec![],
    });

    // The decoder, when the content names a codec.
    if let Some(c) = content.filter(|c| c.codec.is_some()) {
        let mut losses = vec![];
        let label = match hw_decode(&eff.caps, c) {
            Some(true) => "hardware decoder".to_string(),
            Some(false) => {
                losses.push(Loss {
                    kind: LossKind::Decode,
                    detail: "no hardware decoder for the codec, profile, depth or size: software \
                             decode"
                        .into(),
                    finding: Some(displaycaps_model::FindingCode(
                        "DECODE_SOFTWARE_ONLY".into(),
                    )),
                });
                "software decoder".to_string()
            }
            None => "decoder (not checked: run the opt-in decode check)".to_string(),
        };
        hops.push(Hop {
            kind: HopKind::Decoder,
            label,
            format: match &app_format {
                Some(f) => Value::inferred(f.clone(), p()),
                None => unknown_v("the application gave no content"),
            },
            rate_kbps: None,
            ceiling_kbps: None,
            losses,
        });
    }

    // The renderer: HDR or SDR, as the path allows.
    let path_hdr = hdr_formats(&eff.caps);
    let render_hdr = match content {
        Some(c) => c.hdr.and_then(|h| {
            if path_hdr.contains(&h) {
                Some(h)
            } else if matches!(h, HdrFormat::DolbyVision | HdrFormat::Hdr10Plus)
                && path_hdr.contains(&HdrFormat::Hdr10)
            {
                Some(HdrFormat::Hdr10)
            } else {
                None
            }
        }),
        None => None,
    };
    let mut r_losses = vec![];
    if let Some(want) = content.and_then(|c| c.hdr) {
        match render_hdr {
            None => r_losses.push(Loss {
                kind: LossKind::Hdr,
                detail: format!("{want:?} content is tone-mapped to SDR"),
                finding: Some(displaycaps_model::FindingCode(
                    "CONTENT_EXCEEDS_PATH".into(),
                )),
            }),
            Some(got) if got != want && win => r_losses.push(Loss {
                kind: LossKind::DynamicHdr,
                detail: format!(
                    "{want:?} is taken as {got:?}: whether Windows passes its dynamic metadata \
                     isn't known"
                ),
                finding: None,
            }),
            Some(got) if got != want => r_losses.push(Loss {
                kind: LossKind::DynamicHdr,
                detail: format!("{want:?} is sent as {got:?} (static metadata only)"),
                finding: Some(displaycaps_model::FindingCode("DYNAMIC_HDR_NO_PATH".into())),
            }),
            _ => {}
        }
    }
    if let Some(cm) = content.and_then(|c| c.colorimetry)
        && wide(cm)
        && known(&eff.caps.colorimetry).is_some_and(|v| !v.contains(&cm))
    {
        r_losses.push(Loss {
            kind: LossKind::Gamut,
            detail: format!("{cm:?} content is mapped to a smaller gamut"),
            finding: None,
        });
    }
    hops.push(Hop {
        kind: HopKind::Renderer,
        label: match render_hdr {
            Some(h) => format!("render {h:?}"),
            None => "render SDR".into(),
        },
        format: match &app_format {
            Some(f) => Value::inferred(
                VideoFormat {
                    hdr: render_hdr,
                    ..f.clone()
                },
                p(),
            ),
            None => unknown_v("the application gave no content"),
        },
        rate_kbps: None,
        ceiling_kbps: None,
        losses: r_losses,
    });

    // The compositor.
    if is_compositor_path(path) {
        let c = compositor(e);
        let mut losses = vec![];
        if let Some(c) = c
            && content.is_some_and(|x| x.hdr.is_some())
            && known(&c.hdr_enabled) == Some(&false)
            && e.sink
                .as_ref()
                .and_then(|s| known(&s.video.hdr))
                .is_some_and(|h| !h.formats.is_empty())
        {
            // Windows can offer no switch for a display that takes HDR (the port, the GPU, a
            // switch in between, or battery power).
            let there = !win || known(&c.hdr_available) == Some(&true);
            losses.push(Loss {
                kind: LossKind::Hdr,
                detail: if there {
                    "the compositor's HDR mode is off".into()
                } else {
                    "HDR is off, and Windows doesn't offer it for this display".into()
                },
                finding: there.then(|| {
                    displaycaps_model::FindingCode("HDR_AVAILABLE_NOT_ENABLED".into())
                }),
            });
        }
        if let (Some(want), Some(max)) = (
            content.and_then(|c| c.bit_depth),
            c.and_then(|c| known(&c.max_bpc)).copied(),
        ) && want > max
        {
            losses.push(Loss {
                kind: LossKind::BitDepth,
                detail: format!("the compositor asks for {max} bits for {want}-bit content"),
                finding: Some(displaycaps_model::FindingCode("BIT_DEPTH_REDUCED".into())),
            });
        }
        let label = match c {
            Some(c) => format!(
                "{:?} {}",
                c.compositor,
                c.output_name.known().cloned().unwrap_or_default()
            )
            .trim()
            .to_string(),
            None => match path {
                PresentationPath::X11 => "X server".into(),
                _ => "compositor".into(),
            },
        };
        let mode = c.and_then(|c| known(&c.mode)).cloned().or(active.clone());
        hops.push(Hop {
            kind: HopKind::Compositor,
            label,
            format: match mode {
                Some(m) => Value::measured(
                    VideoFormat {
                        width: m.width,
                        height: m.height,
                        rate_millihz: m.refresh_millihz,
                        color_format: None,
                        bit_depth: c.and_then(|c| known(&c.max_bpc)).copied(),
                        hdr: match c.and_then(|c| known(&c.hdr_enabled)) {
                            Some(true) => Some(HdrFormat::Hdr10),
                            _ => None,
                        },
                        colorimetry: None,
                        range: None,
                    },
                    p(),
                ),
                None => unknown_v("the compositor's mode is not known"),
            },
            rate_kbps: None,
            ceiling_kbps: None,
            losses,
        });
    }

    // The driver: KMS on Linux.
    let mut k_losses = vec![];
    if let (Some(m), Some(fr)) = (&active, content.and_then(|c| c.frame_rate_millihz))
        && !rate_fits(m.refresh_millihz, fr)
    {
        k_losses.push(Loss {
            kind: LossKind::Refresh,
            detail: format!(
                "{:.3} fps content on a {:.3} Hz mode",
                f64::from(fr) / 1000.0,
                f64::from(m.refresh_millihz) / 1000.0
            ),
            finding: Some(displaycaps_model::FindingCode("REFRESH_MISMATCH".into())),
        });
    }
    let max_bpc = k
        .and_then(|k| k.max_bpc.as_ref())
        .and_then(|v| v.known())
        .copied();
    if let (Some(want), Some(max)) = (content.and_then(|c| c.bit_depth), max_bpc)
        && want > max
        && path != PresentationPath::DirectKms
    {
        k_losses.push(Loss {
            kind: LossKind::BitDepth,
            detail: format!("max bpc {max} for {want}-bit content"),
            finding: Some(displaycaps_model::FindingCode("BIT_DEPTH_REDUCED".into())),
        });
    }
    let drv = driver(e)
        .and_then(|d| d.driver.known())
        .cloned()
        .unwrap_or_else(|| if win { "display driver" } else { "KMS" }.into());
    hops.push(Hop {
        kind: if win {
            HopKind::DisplayDriver
        } else {
            HopKind::KmsDriver
        },
        label: match max_bpc {
            Some(b) => format!("{drv}, max bpc {b}"),
            None => drv,
        },
        format: match &active {
            Some(m) => sent(VideoFormat {
                width: m.width,
                height: m.height,
                rate_millihz: m.refresh_millihz,
                color_format: k
                    .and_then(|k| k.color_format.as_ref())
                    .and_then(|v| v.known())
                    .copied(),
                bit_depth: max_bpc,
                hdr: match k
                    .and_then(|k| k.hdr_output_metadata.as_ref())
                    .and_then(|v| v.known())
                {
                    Some(Some(h)) if h.eotf == Eotf::Pq => Some(HdrFormat::Hdr10),
                    Some(Some(h)) if h.eotf == Eotf::Hlg => Some(HdrFormat::Hlg),
                    _ => None,
                },
                colorimetry: None,
                range: None,
            }),
            None => unknown_v("no active mode is known"),
        },
        rate_kbps: None,
        ceiling_kbps: None,
        losses: k_losses,
    });

    // The link.
    if let Some(l) = lk {
        let mut losses = vec![];
        let cf = l.color_format.known().copied();
        let bd = l.bit_depth.known().copied();
        let needs = content.and_then(|c| c.needs_chroma);
        if let Some(f) = cf
            && chroma_rank(f) < chroma_rank(needs.unwrap_or(ColorFormat::Rgb))
        {
            losses.push(Loss {
                kind: LossKind::Chroma,
                detail: format!("the link carries {}", fmt_name(f)),
                finding: Some(displaycaps_model::FindingCode("CHROMA_SUBSAMPLED".into())),
            });
        }
        // A cut KMS already explains (max bpc below the content) is not counted again here.
        let want = match (content.and_then(|c| c.bit_depth), max_bpc) {
            (Some(c), Some(m)) => Some(c.min(m)),
            (c, m) => c.or(m),
        };
        if let (Some(b), Some(w)) = (bd, want)
            && b < w
        {
            losses.push(Loss {
                kind: LossKind::BitDepth,
                detail: format!("{w} → {b} bit on the link"),
                finding: Some(displaycaps_model::FindingCode("BIT_DEPTH_REDUCED".into())),
            });
        }
        hops.push(Hop {
            kind: HopKind::Link,
            label: match l.signal.known() {
                Some(sig) => signal_label(sig),
                None => "link (not worked out)".into(),
            },
            format: match (&active, cf) {
                (Some(m), Some(f)) => Value::inferred(
                    VideoFormat {
                        width: m.width,
                        height: m.height,
                        rate_millihz: m.refresh_millihz,
                        color_format: Some(f),
                        bit_depth: bd,
                        hdr: None,
                        colorimetry: None,
                        range: l.range.as_ref().and_then(|v| v.known()).copied(),
                    },
                    p(),
                ),
                _ => unknown_v("the link format is not known"),
            },
            rate_kbps: Some(l.required_kbps.clone()),
            ceiling_kbps: Some(l.capacity_kbps.clone()),
            losses,
        });
    }

    // The sink.
    if let Some(sink) = &e.sink {
        let label = sink
            .identity
            .model_name
            .known()
            .cloned()
            .unwrap_or_else(|| "sink".into());
        let mut losses = vec![];
        if let (Some(want), Some(h)) = (content.and_then(|c| c.hdr), known(&sink.video.hdr))
            && !h.formats.contains(&want)
            && !(want == HdrFormat::Hdr10Plus && h.formats.contains(&HdrFormat::Hdr10))
        {
            losses.push(Loss {
                kind: LossKind::Hdr,
                detail: format!("the sink doesn't accept {want:?}"),
                finding: None,
            });
        }
        hops.push(Hop {
            kind: HopKind::Sink,
            label,
            format: match &active {
                Some(m) => sent(VideoFormat {
                    width: m.width,
                    height: m.height,
                    rate_millihz: m.refresh_millihz,
                    color_format: None,
                    bit_depth: None,
                    hdr: None,
                    colorimetry: None,
                    range: None::<QuantRange>,
                }),
                None => unknown_v("no active mode is known"),
            },
            rate_kbps: None,
            ceiling_kbps: None,
            losses,
        });
    }

    let bottleneck = hops
        .iter()
        .position(|h| !h.losses.is_empty())
        .and_then(|i| u16::try_from(i).ok());
    PathReport {
        presentation_path: path,
        content: content.cloned(),
        hops,
        bottleneck,
    }
}

#[cfg(test)]
mod tests;
