// SPDX-License-Identifier: LGPL-2.1-or-later
// Adapted from AudioCaps v1.0.0 (commit 24ef6cd) crates/audiocaps-rules/src/query.rs: the answer
// type and the effective-set lookup are kept; the audio checks (rates, channels, codecs) are
// replaced by video ones (size and frame rate, HDR, colorimetry, depth, chroma, decode).
//! Content queries on a snapshot: "can this endpoint show HEVC Main10, PQ, BT.2020, 3840×2160 at
//! 23.976 fps via a colour-managed Wayland surface?", answered from the effective set and the link
//! budget with the hop that blocks it. Hardware decode is not part of the answer (software decode
//! still shows it); see `paths::hw_decode`. Pure, no I/O, no locks.

use displaycaps_model::{
    Availability, ColorFormat, ContentRequest, Endpoint, EndpointId, HdrFormat, HopKind, LayerKind,
    PresentationPath, Snapshot,
};

use crate::paths::{Session, at_rate, chroma_rank, compositor, fitting_rate, session};
use crate::recommend::{link_format, link_kind};

/// The answer.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Answer {
    /// The path carries the content as asked.
    Yes,
    /// It doesn't: the hop that blocks it and why.
    No {
        /// The hop that blocks it.
        hop: HopKind,
        /// Why.
        reason: String,
    },
    /// Not enough is known, with what's missing.
    Unknown(String),
}

fn hop_of(l: LayerKind) -> HopKind {
    match l {
        LayerKind::SinkChain => HopKind::Sink,
        LayerKind::HostHardware | LayerKind::Kms => HopKind::KmsDriver,
        // Only Windows' own mode list limits a path from the driver layer.
        LayerKind::KernelDriver => HopKind::DisplayDriver,
        LayerKind::Link => HopKind::Link,
        LayerKind::Compositor => HopKind::Compositor,
        LayerKind::Decode => HopKind::Decoder,
        LayerKind::Environment => HopKind::Environment,
    }
}

/// Whether the sink's EDID lists the HDR format.
fn sink_takes(e: &Endpoint, f: HdrFormat) -> bool {
    e.sink
        .as_ref()
        .and_then(|s| s.video.hdr.as_ref())
        .and_then(|h| h.known())
        .is_some_and(|h| h.formats.contains(&f))
}

/// Whether `endpoint` can show `content` via `path`. Needs effective sets in the snapshot (scope
/// field group `effective`).
pub fn can_show(
    s: &Snapshot,
    endpoint: &EndpointId,
    path: PresentationPath,
    content: &ContentRequest,
) -> Answer {
    let Some(e) = s.endpoints.iter().find(|e| &e.id == endpoint) else {
        return Answer::Unknown(format!("no endpoint {} in the snapshot", endpoint.0));
    };
    let Some(eff) = e.effective.iter().find(|x| x.presentation_path == path) else {
        return Answer::Unknown(format!(
            "no effective set for {} (no sink, or `effective` not in the scope)",
            endpoint.0
        ));
    };
    if let Availability::Unknown { detail, .. } = &eff.availability {
        return Answer::Unknown(
            detail
                .clone()
                .unwrap_or_else(|| "path not available".into()),
        );
    }
    let by = |field| {
        eff.limited_by
            .iter()
            .find(|l| l.field == field)
            .map(|l| hop_of(l.layer))
    };
    use displaycaps_model::FieldGroup as F;
    let mut missing = vec![];

    // Size and frame rate: a mode at least as large whose refresh shows the frame rate.
    if let (Some(w), Some(h)) = (content.width, content.height) {
        match eff.caps.modes.as_ref().and_then(|m| m.known()) {
            None => missing.push("modes"),
            Some(modes) => {
                let big: Vec<_> = modes
                    .iter()
                    .filter(|m| m.width >= w && m.height >= h && !m.interlaced)
                    .collect();
                if big.is_empty() {
                    return Answer::No {
                        hop: by(F::Modes).unwrap_or(HopKind::Sink),
                        reason: format!("no mode of {w}×{h} or larger"),
                    };
                }
                if let Some(fr) = content.frame_rate_millihz
                    && !big.iter().any(|m| fitting_rate(m, fr).is_some())
                {
                    return Answer::No {
                        hop: by(F::Modes).unwrap_or(HopKind::Sink),
                        reason: format!(
                            "no {w}×{h} mode whose refresh is a whole multiple of {:.3} fps",
                            f64::from(fr) / 1000.0
                        ),
                    };
                }
            }
        }
    }

    // HDR.
    if let Some(want) = content.hdr {
        match eff.caps.hdr.as_ref().and_then(|h| h.known()) {
            None => missing.push("hdr"),
            // An HDR path on Windows: nothing states whether dynamic metadata is passed on.
            Some(h)
                if session(s, e) == Session::Windows
                    && matches!(want, HdrFormat::DolbyVision | HdrFormat::Hdr10Plus)
                    && h.formats.contains(&HdrFormat::Hdr10)
                    && sink_takes(e, want) =>
            {
                missing.push("whether Windows passes dynamic HDR metadata on");
            }
            Some(h) => {
                if !h.formats.contains(&want) {
                    // Which layer removed this format: the sink never had it; dynamic HDR stops at
                    // KMS; anything else the sink takes was dropped by the compositor.
                    let sink_has = sink_takes(e, want);
                    let dynamic = matches!(want, HdrFormat::DolbyVision | HdrFormat::Hdr10Plus)
                        && session(s, e) != Session::Windows;
                    let (hop, reason) = if !sink_has {
                        (HopKind::Sink, format!("the sink doesn't accept {want:?}"))
                    } else if dynamic {
                        (
                            HopKind::KmsDriver,
                            format!("{want:?} needs dynamic metadata, which KMS can't send"),
                        )
                    } else {
                        (
                            by(F::Hdr)
                                .filter(|h| *h != HopKind::KmsDriver)
                                .or_else(|| {
                                    eff.limited_by
                                        .iter()
                                        .find(|l| l.field == F::Hdr && l.layer != LayerKind::Kms)
                                        .map(|l| hop_of(l.layer))
                                })
                                .unwrap_or(HopKind::Compositor),
                            format!(
                                "{want:?} doesn't pass the compositor on this path (HDR off, or a \
                                 path without colour management)"
                            ),
                        )
                    };
                    return Answer::No { hop, reason };
                }
            }
        }
    }

    // Colorimetry.
    if let Some(want) = content.colorimetry
        && want != displaycaps_model::Colorimetry::Default
    {
        match eff.caps.colorimetry.as_ref().and_then(|c| c.known()) {
            None => missing.push("colorimetry"),
            Some(c) if !c.contains(&want) => {
                return Answer::No {
                    hop: by(F::Colorimetry).unwrap_or(HopKind::Sink),
                    reason: format!("{want:?} is not carried on this path"),
                };
            }
            Some(_) => {}
        }
    }

    // Depth and chroma.
    if content.bit_depth.is_some() || content.needs_chroma.is_some() {
        match eff.caps.color_formats.as_ref().and_then(|c| c.known()) {
            None => missing.push("color formats"),
            Some(cf) => {
                let need = content.needs_chroma;
                let ok_fmt = |f: ColorFormat| match need {
                    Some(ColorFormat::Rgb | ColorFormat::Ycbcr444) => {
                        matches!(f, ColorFormat::Rgb | ColorFormat::Ycbcr444)
                    }
                    Some(ColorFormat::Ycbcr422) => f != ColorFormat::Ycbcr420,
                    _ => true,
                };
                let depth = content.bit_depth.unwrap_or(8);
                if !cf
                    .iter()
                    .any(|c| ok_fmt(c.format) && c.bit_depths.iter().any(|d| *d >= depth))
                {
                    return Answer::No {
                        hop: by(F::ColorFormats).unwrap_or(HopKind::Sink),
                        reason: match need {
                            Some(n) => format!("no {n:?} format at {depth} bits"),
                            None => format!("no format carries {depth} bits"),
                        },
                    };
                }
            }
        }
    }

    // One mode that carries it all together over the link: size, frame rate, depth and chroma.
    if let (Some(w), Some(h)) = (content.width, content.height)
        && let Some(modes) = eff.caps.modes.as_ref().and_then(|m| m.known())
    {
        let depth = content
            .bit_depth
            .unwrap_or(if content.hdr.is_some() { 10 } else { 8 });
        let need = content.needs_chroma.map_or(1, chroma_rank);
        let kind = link_kind(e);
        let candidates: Vec<_> = modes
            .iter()
            .filter(|m| m.width >= w && m.height >= h && !m.interlaced)
            .filter_map(|m| match content.frame_rate_millihz {
                Some(fr) => fitting_rate(m, fr).map(|r| at_rate(m, r)),
                None => Some(m.clone()),
            })
            .collect();
        let mut unsure = false;
        let mut fits = false;
        for m in &candidates {
            match link_format(e, m, depth, kind) {
                Some((f, d, worked_out)) if d >= depth && chroma_rank(f) >= need => {
                    if worked_out {
                        fits = true;
                    } else {
                        unsure = true;
                    }
                }
                Some((_, _, false)) => unsure = true,
                _ => {}
            }
        }
        if !fits && !candidates.is_empty() {
            if unsure {
                missing.push("the link's capacity (the GPU's or DisplayPort limits)");
            } else {
                return Answer::No {
                    hop: HopKind::Link,
                    reason: format!(
                        "no {w}×{h} mode at this frame rate fits the link at {depth} bits{}",
                        match content.needs_chroma {
                            Some(c) => format!(" in {c:?}"),
                            None => String::new(),
                        }
                    ),
                };
            }
        }
    }

    // Hardware decode is not a block: software decode still shows the content (the
    // DECODE_SOFTWARE_ONLY finding says so).

    // What a partly read path can't vouch for.
    if session(s, e) == Session::Unknown {
        missing.push("the session (so whether this path exists)");
    }
    if matches!(
        path,
        PresentationPath::WaylandColorManaged
            | PresentationPath::DxgiFlipHdr
            | PresentationPath::DxgiExclusiveFullscreen
    ) && content.hdr.is_some()
        && compositor(e)
            .and_then(|c| c.hdr_enabled.as_ref())
            .and_then(|v| v.known())
            .is_none()
    {
        missing.push("the compositor's HDR switch");
    }

    // A partly read path answers from what is known; only a field the question needs and the
    // path lacks makes the answer unknown.
    if !missing.is_empty() {
        return Answer::Unknown(format!("not known: {}", missing.join(", ")));
    }
    Answer::Yes
}
