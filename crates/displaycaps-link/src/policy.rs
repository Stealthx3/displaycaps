// SPDX-License-Identifier: LGPL-2.1-or-later
//! What the sink accepts for one mode, and the driver policy the format choice follows. Pure: the
//! inputs are model values (the sink record) and driver names.

use displaycaps_model::{ColorFormat, Mode, ModuleParameter, SinkRecord, Ycbcr420};

use crate::{FrlGate, SinkFormats, SourceLimits};

/// Kernel version `(major, minor)` from a release string like `7.2.3-arch1-1`.
pub fn kernel_version(release: &str) -> Option<(u32, u32)> {
    let mut it = release.split(|c: char| !c.is_ascii_digit());
    Some((it.next()?.parse().ok()?, it.next()?.parse().ok()?))
}

fn param<'a>(params: &'a [ModuleParameter], name: &str) -> Option<&'a str> {
    params
        .iter()
        .find(|p| p.name == name)
        .map(|p| p.value.as_str())
}

fn parse_mask(v: &str) -> Option<u64> {
    let v = v.trim();
    match v.strip_prefix("0x").or_else(|| v.strip_prefix("0X")) {
        Some(h) => u64::from_str_radix(h, 16).ok(),
        None => v.parse().ok(),
    }
}

/// amdgpu's `dcfeaturemask` bit that turns HDMI FRL on in Linux 7.2 and 7.3.
const AMDGPU_DC_FRL: u64 = 0x400;

/// Whether the driver has HDMI 2.1 FRL on.
///
/// - amdgpu: FRL arrived in Linux 7.2, off unless `dcfeaturemask` has bit 0x400; on by default
///   since Linux 7.4 (Phoronix, "Initial AMDGPU HDMI 2.1 FRL support merged for Linux 7.2" and
///   "Patches ready for AMDGPU HDMI 2.1 enabled by default with Linux 7.4"). A kernel below 7.2
///   with the bit set may be a distribution backport: unknown.
/// - i915, xe, nouveau: no native HDMI FRL.
/// - nvidia: depends on the board: unknown.
pub fn frl_gate(
    driver: Option<&str>,
    kernel: Option<(u32, u32)>,
    params: &[ModuleParameter],
) -> FrlGate {
    let mask = param(params, "amdgpu.dcfeaturemask").and_then(parse_mask);
    match driver.map(normalize_driver) {
        Some("amdgpu") => match kernel {
            None => FrlGate::Unknown,
            Some(k) if k < (7, 2) => match mask {
                Some(m) if m & AMDGPU_DC_FRL != 0 => FrlGate::Unknown,
                _ => FrlGate::Unsupported,
            },
            Some(k) if k < (7, 4) => match mask {
                Some(m) if m & AMDGPU_DC_FRL != 0 => FrlGate::Enabled,
                Some(_) => FrlGate::DisabledByDriver(format!(
                    "amdgpu on Linux {}.{} turns FRL on only with dcfeaturemask bit 0x400",
                    k.0, k.1
                )),
                None => FrlGate::Unknown,
            },
            Some(_) => FrlGate::Enabled,
        },
        Some("i915" | "xe" | "nouveau") => FrlGate::Unsupported,
        _ => FrlGate::Unknown,
    }
}

/// The driver name the tables use: the proprietary NVIDIA driver calls itself `nvidia-drm` in
/// KMS and binds the PCI device as `nvidia`.
pub fn normalize_driver(name: &str) -> &str {
    match name {
        "nvidia-drm" | "nvidia_drm" => "nvidia",
        n => n,
    }
}

/// The source's limits for a driver. The GPU's own TMDS, FRL and DisplayPort limits are not
/// known here; only the driver's policy is.
pub fn source_limits(driver: Option<&str>, frl: FrlGate) -> SourceLimits {
    SourceLimits {
        max_tmds_khz: None,
        max_frl: None,
        frl,
        max_dp: None,
        dsc: None,
        // amdgpu turns DSC on at the requested depth before it lowers the depth.
        dsc_first: driver.map(normalize_driver) == Some("amdgpu"),
    }
}

/// What the sink accepts for `mode` (its formats and depths, 4:2:0 as the mode allows).
pub fn sink_formats(sink: &SinkRecord, mode: &Mode) -> SinkFormats {
    let limits = sink.link.known().cloned().unwrap_or_default();
    let all = sink
        .video
        .color_formats
        .as_ref()
        .and_then(|v| v.known())
        .cloned()
        .unwrap_or_default();
    // The sink's own entry for this mode (4:2:0 per mode), matched by size and refresh.
    let y420 = sink
        .video
        .modes
        .as_ref()
        .and_then(|m| m.known())
        .and_then(|modes| {
            modes.iter().find(|m| {
                m.width == mode.width
                    && m.height == mode.height
                    && m.interlaced == mode.interlaced
                    && m.refresh_millihz.abs_diff(mode.refresh_millihz) <= 500
            })
        })
        .map(|m| m.ycbcr420)
        .unwrap_or(Ycbcr420::No);
    let mut formats = vec![];
    for f in [
        ColorFormat::Rgb,
        ColorFormat::Ycbcr444,
        ColorFormat::Ycbcr422,
        ColorFormat::Ycbcr420,
    ] {
        let depths = all
            .iter()
            .find(|c| c.format == f)
            .map(|c| c.bit_depths.clone());
        let allowed = match (f, y420) {
            (ColorFormat::Ycbcr420, Ycbcr420::No) => false,
            (ColorFormat::Ycbcr420, _) => true,
            (_, Ycbcr420::Only) => false,
            _ => true,
        };
        if !allowed {
            continue;
        }
        match depths {
            Some(d) => formats.push((f, d)),
            // 4:2:0 allowed for the mode but no depth list: 8 bits.
            None if f == ColorFormat::Ycbcr420 => formats.push((f, vec![8])),
            None => {}
        }
    }
    SinkFormats {
        formats,
        max_tmds_khz: limits.max_tmds_character_rate_khz,
        max_frl: limits.max_frl,
        max_dp: limits.max_dp,
        dsc: limits.dsc.is_some(),
        dsc_max_frl: limits.dsc.as_ref().and_then(|d| d.max_frl),
        dsc_max_bpc: limits.dsc.as_ref().and_then(|d| d.max_bpc),
    }
}
