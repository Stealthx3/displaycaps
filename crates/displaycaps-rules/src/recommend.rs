// SPDX-License-Identifier: LGPL-2.1-or-later
//! Best-mode recommendations: for content on an endpoint and path, the mode, link format, bit depth
//! and HDR target to use, and what that gives up. DisplayCaps returns the recommendation; the
//! application or the compositor applies it. Nothing here changes a mode or a setting. Pure, no
//! I/O.
//!
//! - **Size:** the sink's native (preferred) size when it is at least the content's (players scale
//!   up and keep the panel native), else the smallest size that holds the content.
//! - **Refresh:** a whole multiple of the content's frame rate (within 0.05%, so 23.976 fps wants
//!   23.976, 47.952 or 119.88 Hz, not 24 Hz).
//! - **Link format:** worked out by `displaycaps-link` for each candidate mode, as the driver
//!   would choose it; the candidate that carries the content's depth and chroma wins, then the
//!   deeper format, then the higher refresh.

use displaycaps_link::policy::{normalize_driver, sink_formats, source_limits};
use displaycaps_link::{FrlGate, LinkKind, Request, SinkFormats};
use displaycaps_model::{
    Availability, ColorFormat, ConnectorType, ContentRequest, Endpoint, EndpointId, HdrFormat,
    Loss, LossKind, Mode, PresentationPath, Recommendation, Snapshot,
};

use crate::paths::{
    Session, active_mode, alternate_rate, at_rate, chroma_rank, compositor, driver,
    is_compositor_path, layer, rate_fits, same_mode, session,
};

pub(crate) fn link_kind(e: &Endpoint) -> Option<LinkKind> {
    match e.connector.known()? {
        ConnectorType::Hdmi => Some(LinkKind::Hdmi),
        ConnectorType::DisplayPort | ConnectorType::UsbC | ConnectorType::Edp => {
            Some(LinkKind::DisplayPort { mst: false })
        }
        ConnectorType::Virtual => Some(LinkKind::Virtual),
        _ => None,
    }
}

fn frl_gate(e: &Endpoint) -> FrlGate {
    let f = driver(e).and_then(|d| d.features.iter().find(|f| f.name == "hdmi_frl"));
    match f.and_then(|f| f.enabled.known()) {
        Some(true) => FrlGate::Enabled,
        Some(false) => FrlGate::DisabledByDriver("the driver has HDMI FRL off".into()),
        None => FrlGate::Unknown,
    }
}

/// Ranking of a candidate: refresh fits, carries the content's depth and chroma, depth, chroma,
/// refresh. Higher wins.
type RankKey = (bool, bool, u8, u8, u32);

/// A link format: colour format, depth, and whether it was worked out (not assumed).
pub(crate) type LinkFormat = (ColorFormat, u8, bool);

/// The link format for one mode: `(format, depth, worked out)`. When the link can't be worked
/// out (a DisplayPort rate, an unknown GPU limit), the sink's best format at the asked depth is
/// assumed and `worked out` is false.
pub(crate) fn link_format(
    e: &Endpoint,
    mode: &Mode,
    depth: u8,
    kind: Option<LinkKind>,
) -> Option<LinkFormat> {
    let sink = e.sink.as_ref()?;
    let drv = driver(e)
        .and_then(|d| d.driver.known())
        .map(|d| normalize_driver(d).to_string());
    let sf = match kind {
        Some(LinkKind::Virtual) => SinkFormats::default(),
        _ => sink_formats(sink, mode),
    };
    let source = source_limits(drv.as_deref(), frl_gate(e));
    let req = Request {
        max_bpc: depth,
        color_format: None,
    };
    let best_sink = || {
        let mut v: Vec<(ColorFormat, u8)> = sf
            .formats
            .iter()
            .flat_map(|(f, ds)| ds.iter().map(move |d| (*f, *d)))
            .filter(|(_, d)| *d <= depth)
            .collect();
        v.sort_by_key(|(f, d)| (chroma_rank(*f), *d));
        v.last().copied().unwrap_or((ColorFormat::Rgb, 8))
    };
    match kind {
        Some(k) => match displaycaps_link::choose(mode, k, &source, &sf, req) {
            Ok(c) if !c.uncertain() => Some((c.color_format, c.bpc, true)),
            Ok(c) => Some((c.color_format, c.bpc, false)),
            Err(all) if all.iter().all(|r| !r.unknown) => None,
            Err(_) => {
                let (f, d) = best_sink();
                Some((f, d, false))
            }
        },
        None => {
            let (f, d) = best_sink();
            Some((f, d, false))
        }
    }
}

/// The best mode for `content` on `endpoint` via `path`. Needs effective sets in the snapshot.
/// `Err` says why there is none.
pub fn best_mode_for(
    s: &Snapshot,
    endpoint: &EndpointId,
    path: PresentationPath,
    content: &ContentRequest,
) -> Result<Recommendation, String> {
    let e = s
        .endpoints
        .iter()
        .find(|e| &e.id == endpoint)
        .ok_or_else(|| format!("no endpoint {} in the snapshot", endpoint.0))?;
    let eff = e
        .effective
        .iter()
        .find(|x| x.presentation_path == path)
        .ok_or("no effective set for the path (no sink, or `effective` not in the scope)")?;
    if let Availability::Unknown { detail, .. } = &eff.availability {
        return Err(detail
            .clone()
            .unwrap_or_else(|| "path not available".into()));
    }
    let modes: Vec<&Mode> = eff
        .caps
        .modes
        .as_ref()
        .and_then(|m| m.known())
        .ok_or("the path's modes are not known")?
        .iter()
        .filter(|m| !m.interlaced)
        .collect();
    if modes.is_empty() {
        return Err("the path lists no progressive mode".into());
    }

    // Size.
    let native = modes
        .iter()
        .find(|m| m.preferred)
        .or_else(|| {
            modes
                .iter()
                .max_by_key(|m| u32::from(m.width) * u32::from(m.height))
        })
        .copied();
    let fits = |m: &Mode| {
        content.width.is_none_or(|w| m.width >= w) && content.height.is_none_or(|h| m.height >= h)
    };
    let size = match native {
        Some(n) if fits(n) => (n.width, n.height),
        _ => modes
            .iter()
            .filter(|m| fits(m))
            .min_by_key(|m| u32::from(m.width) * u32::from(m.height))
            .or(native.as_ref())
            .map(|m| (m.width, m.height))
            .ok_or("no mode")?,
    };

    // HDR target.
    let hdr_formats = eff
        .caps
        .hdr
        .as_ref()
        .and_then(|h| h.known())
        .map(|h| h.formats.clone())
        .unwrap_or_default();
    let hdr = content.hdr.and_then(|h| {
        if hdr_formats.contains(&h) {
            Some(h)
        } else if matches!(h, HdrFormat::DolbyVision | HdrFormat::Hdr10Plus)
            && hdr_formats.contains(&HdrFormat::Hdr10)
        {
            Some(HdrFormat::Hdr10)
        } else {
            None
        }
    });
    let want_depth = content
        .bit_depth
        .unwrap_or(if hdr.is_some() { 10 } else { 8 })
        .max(if hdr.is_some() { 10 } else { 8 });
    // The path's own depth limit (max bpc under a compositor, the compositor's request).
    let path_max = eff
        .caps
        .color_formats
        .as_ref()
        .and_then(|c| c.known())
        .and_then(|c| c.iter().flat_map(|x| x.bit_depths.iter().copied()).max());
    let asked_depth = want_depth;
    let want_depth = path_max.map_or(want_depth, |m| want_depth.min(m));
    let need_full = matches!(
        content.needs_chroma,
        Some(ColorFormat::Rgb | ColorFormat::Ycbcr444)
    );

    // Candidates at that size.
    let kind = link_kind(e);
    let mut best: Option<(RankKey, &Mode, LinkFormat)> = None;
    // Each mode at its own rate and, for a CTA-861 mode, at its 1000/1001 rate, but only when the
    // driver's mode list is not known (when it is, it already lists those rates; anything else
    // can't be set).
    // On Windows that list is in the driver layer.
    let listed = |k| {
        layer(e, k)
            .and_then(|l| l.caps.modes.as_ref())
            .is_some_and(|m| m.known().is_some())
    };
    let kms_listed = listed(displaycaps_model::LayerKind::Kms)
        || listed(displaycaps_model::LayerKind::KernelDriver);
    let mut candidates: Vec<Mode> = vec![];
    for m in modes.iter().filter(|m| (m.width, m.height) == size) {
        candidates.push((*m).clone());
        if !kms_listed
            && let Some(alt) = alternate_rate(m)
            && !modes
                .iter()
                .any(|x| x.width == m.width && x.height == m.height && x.refresh_millihz == alt)
        {
            candidates.push(at_rate(m, alt));
        }
    }
    for m in &candidates {
        let rate_ok = content
            .frame_rate_millihz
            .is_none_or(|fr| rate_fits(m.refresh_millihz, fr));
        let Some(lf) = link_format(e, m, want_depth, kind) else {
            continue;
        };
        let meets = lf.1 >= want_depth && (!need_full || chroma_rank(lf.0) == 3);
        let key = (rate_ok, meets, lf.1, chroma_rank(lf.0), m.refresh_millihz);
        if best.as_ref().is_none_or(|(k, _, _)| key > *k) {
            best = Some((key, m, lf));
        }
    }
    let Some(((rate_ok, _, _, _, _), mode, (cf, depth, worked_out))) = best else {
        return Err(format!(
            "no {}×{} mode fits the link at any format",
            size.0, size.1
        ));
    };

    let mut compromises = vec![];
    let loss = |kind, detail: String| Loss {
        kind,
        detail,
        finding: None,
    };
    if !rate_ok && let Some(fr) = content.frame_rate_millihz {
        compromises.push(loss(
            LossKind::Refresh,
            format!(
                "no {}×{} mode whose refresh is a whole multiple of {:.3} fps",
                size.0,
                size.1,
                f64::from(fr) / 1000.0
            ),
        ));
    }
    if let (Some(w), Some(h)) = (content.width, content.height)
        && (mode.width < w || mode.height < h)
    {
        compromises.push(loss(
            LossKind::Resolution,
            format!("{w}×{h} content on a {}×{} mode", mode.width, mode.height),
        ));
    }
    if depth < asked_depth {
        compromises.push(loss(
            LossKind::BitDepth,
            match path_max {
                Some(m) if m < asked_depth => {
                    format!("{asked_depth} → {depth} bit (the path allows {m} bits)")
                }
                _ => format!("{asked_depth} → {depth} bit on the link"),
            },
        ));
    }
    if chroma_rank(cf) < 3 && (need_full || content.needs_chroma.is_none()) {
        compromises.push(loss(
            LossKind::Chroma,
            format!("the link carries {cf:?} at this mode"),
        ));
    }
    match (content.hdr, hdr) {
        (Some(w), None) => compromises.push(loss(
            LossKind::Hdr,
            format!("{w:?} can't reach the display on this path: render SDR"),
        )),
        (Some(w), Some(g)) if w != g => compromises.push(loss(
            LossKind::DynamicHdr,
            format!("{w:?} is sent as {g:?}"),
        )),
        _ => {}
    }
    let mut unverified = vec![];
    if !worked_out {
        unverified.push(
            "the link format (the GPU's or the DisplayPort link's limits are not known): the \
             sink's formats were assumed"
                .to_string(),
        );
    }

    let target_peak_nits = hdr.and_then(|_| {
        let cd = compositor(e)
            .and_then(|c| c.image_description.as_ref())
            .and_then(|v| v.known())
            .and_then(|d| d.target_max_luminance_nits.or(d.max_luminance_nits));
        cd.or_else(|| {
            e.sink
                .as_ref()
                .and_then(|s| s.video.hdr.as_ref())
                .and_then(|h| h.known())
                .and_then(|h| h.max_luminance_nits)
        })
    });

    // Another mode than the desktop's on a composed path switches the whole desktop.
    let changes_desktop_mode = session(s, e) == Session::Windows
        && is_compositor_path(path)
        && active_mode(e).is_some_and(|m| !same_mode(m, mode));

    Ok(Recommendation {
        endpoint: e.id.clone(),
        presentation_path: path,
        mode: mode.clone(),
        color_format: cf,
        bit_depth: depth,
        hdr,
        target_peak_nits,
        compromises,
        unverified,
        changes_desktop_mode,
    })
}

/// Recommendations for the snapshot's content: one per endpoint with a sink, on its preferred
/// path.
pub fn compute(s: &Snapshot) -> Vec<Recommendation> {
    let Some(c) = &s.content else {
        return vec![];
    };
    s.endpoints
        .iter()
        .filter_map(|e| {
            let path = crate::paths::preferred_path(e, Some(c))?;
            best_mode_for(s, &e.id, path, c).ok()
        })
        .collect()
}
