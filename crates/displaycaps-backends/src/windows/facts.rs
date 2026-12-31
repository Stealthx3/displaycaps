// SPDX-License-Identifier: LGPL-2.1-or-later
//! What Windows reports about its displays, as plain data: no Windows types, so it builds, is
//! tested and can be read back on every OS. [`super::live`] fills it in.
//!
//! Three sources describe the same display. [`WindowsFacts::displays`] joins them: the active
//! display path (`QueryDisplayConfig`) names the DXGI output by its GDI device name and the monitor
//! by its device path.

use serde::{Deserialize, Serialize};

/// Everything read in one pass.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct WindowsFacts {
    /// The Windows version, when readable.
    pub os: Option<OsFacts>,
    /// Whether the process runs in an AppContainer (MSIX or UWP package), when readable.
    pub app_container: Option<bool>,
    /// Whether DXGI allows tearing (`DXGI_FEATURE_PRESENT_ALLOW_TEARING`). Windowed variable refresh
    /// needs it, but it says nothing about the display: a display without VRR reports it too.
    pub allow_tearing: Option<bool>,
    /// The graphics adapters DXGI lists, with their outputs.
    pub adapters: Vec<AdapterFacts>,
    /// The active display paths.
    pub paths: Vec<PathFacts>,
    /// The display adapters' drivers, as SetupAPI lists them.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub drivers: Vec<DriverFacts>,
    /// The monitors that are present, with their EDIDs as read. [`WindowsFacts::redact`] clears
    /// the serial numbers before the facts are printed or saved; the sink key needs the raw EDID.
    pub monitors: Vec<MonitorFacts>,
    /// The Win32 error code when the display paths couldn't be read, from
    /// `GetDisplayConfigBufferSizes` or `QueryDisplayConfig`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub paths_error_code: Option<u32>,
    /// Sources that failed, one line each.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub errors: Vec<String>,
}

/// `ERROR_ACCESS_DENIED`.
const ACCESS_DENIED: u32 = 5;

impl WindowsFacts {
    /// Whether the display paths were refused because the process has no interactive desktop (a
    /// service or an SSH session): access denied from either display-config call.
    pub fn no_desktop(&self) -> bool {
        self.paths_error_code == Some(ACCESS_DENIED)
    }

    /// Zeroes the EDID serial numbers, as `compositor-facts` does, and hashes the monitors'
    /// container ids, so the facts can be printed or saved in a capture. Snapshots are built from
    /// the facts before this runs. An EDID whose hex doesn't decode can't be cleared, so it is
    /// dropped, with the reason in its `error`.
    pub fn redact(&mut self) {
        use crate::compositor::facts::{from_hex, to_hex};
        for m in &mut self.monitors {
            // The null container stands for no unit, so it stays readable.
            if let Some(hash) = m.container().map(displaycaps_model::redact::stable_hash) {
                m.container_id = Some(hash);
            }
            let Some(h) = m.edid_hex.as_deref() else {
                continue;
            };
            match from_hex(h) {
                Some(mut b) => {
                    displaycaps_parse::edid::redact_serials(&mut b);
                    m.edid_hex = Some(to_hex(&b));
                }
                None => {
                    m.edid_hex = None;
                    m.error = Some("the EDID isn't hex, so it was dropped".into());
                }
            }
        }
    }
}

/// The Windows version.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct OsFacts {
    /// Build number, e.g. `26200`.
    pub build: String,
    /// Feature release, e.g. `25H2`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub display_version: Option<String>,
}

/// A graphics adapter.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct AdapterFacts {
    /// Locally unique ID, valid until restart (`high:low` in hex); joins paths to adapters.
    pub luid: String,
    /// Adapter name.
    pub description: String,
    /// PCI vendor ID.
    pub vendor_id: u32,
    /// PCI device ID.
    pub device_id: u32,
    /// A software adapter (Microsoft's Basic Render Driver).
    pub software: bool,
    /// Its outputs.
    pub outputs: Vec<OutputFacts>,
}

/// A DXGI output (`IDXGIOutput6::GetDesc1`).
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct OutputFacts {
    /// GDI device name, e.g. `\\.\DISPLAY1`.
    pub device_name: String,
    /// Part of the desktop.
    pub attached_to_desktop: bool,
    /// Desktop size in pixels, after rotation and scaling.
    pub desktop_size: (u32, u32),
    /// Bits per colour the desktop is sent with, as DXGI states it (`None`: only the older
    /// interface is available).
    pub bits_per_color: Option<u32>,
    /// `DXGI_COLOR_SPACE_TYPE` of the desktop.
    pub color_space: Option<i32>,
    /// Red, green, blue and white chromaticities (CIE 1931 x, y).
    pub chromaticities: Option<[(f32, f32); 4]>,
    /// Lowest luminance in nits.
    pub min_luminance: Option<f32>,
    /// Highest luminance of a small area, in nits.
    pub max_luminance: Option<f32>,
    /// Highest luminance of the full screen, in nits.
    pub max_full_frame_luminance: Option<f32>,
    /// The modes Windows offers on this output (`GetDisplayModeList`), read with the driver layer.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub modes: Vec<OutputMode>,
    /// Which formats' lists couldn't be read, and why. `modes` holds the others'.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub modes_error: Option<String>,
}

/// A mode Windows offers, with the exact refresh rate DXGI states (e.g. 60000/1001).
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct OutputMode {
    /// Width and height in pixels.
    pub size: (u32, u32),
    /// Refresh rate.
    pub refresh: Rational,
    /// Interlaced.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub interlaced: bool,
    /// Bits per colour of the formats whose list has this mode: 8 (B8G8R8A8), 10 (R10G10B10A2).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub bits: Vec<u8>,
}

/// Joins the lists of several formats (each with its bits per colour) into one: a mode is listed
/// once, with the formats that have it. A format whose list failed is left out and named in the
/// error, so an output that refuses one format keeps the others' modes.
pub fn join_mode_lists(
    lists: impl IntoIterator<Item = (u8, Result<Vec<OutputMode>, String>)>,
) -> (Vec<OutputMode>, Option<String>) {
    let mut out: Vec<OutputMode> = vec![];
    let mut errors = vec![];
    for (bits, list) in lists {
        let list = match list {
            Ok(l) => l,
            Err(e) => {
                errors.push(format!("{bits}-bit list: {e}"));
                continue;
            }
        };
        for mut m in list {
            // The same mode is listed once per scaling (centred, stretched) and per format.
            match out.iter_mut().find(|x| x.same_mode(&m)) {
                Some(x) if x.bits.contains(&bits) => {}
                Some(x) => x.bits.push(bits),
                None => {
                    m.bits = vec![bits];
                    out.push(m);
                }
            }
        }
    }
    out.sort_by_key(|m| (m.size, m.refresh.millihertz(), m.interlaced));
    (out, (!errors.is_empty()).then(|| errors.join("; ")))
}

impl OutputMode {
    /// The same size, rate and scan order, whatever the formats.
    pub fn same_mode(&self, other: &Self) -> bool {
        self.size == other.size
            && self.refresh == other.refresh
            && self.interlaced == other.interlaced
    }
}

/// An exact rate.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Rational {
    /// Numerator.
    pub numerator: u32,
    /// Denominator.
    pub denominator: u32,
}

/// A number of Windows' display timing, unless it is one of the markers for "no value": 0,
/// `D3DKMDT_FREQUENCY_NOTSPECIFIED` / `D3DKMDT_DIMENSION_NOTSPECIFIED` (0xFFFFFFFE) or
/// `D3DKMDT_DIMENSION_UNINITIALIZED` (0xFFFFFFFF). Display-only drivers without vertical sync
/// control, such as Windows' Basic Display, have to send the marker for every rate.
pub fn stated(v: u32) -> Option<u32> {
    (v != 0 && v < 0xFFFF_FFFE).then_some(v)
}

/// A size of which both sides are [`stated`].
pub fn stated_size(s: (u32, u32)) -> Option<(u32, u32)> {
    stated(s.0).zip(stated(s.1))
}

impl Rational {
    /// In thousandths of a hertz, rounded; `None` when Windows doesn't specify it (0/0, x/0 or
    /// a marker, see [`stated`]).
    pub fn millihertz(self) -> Option<u32> {
        if stated(self.numerator).is_none() || stated(self.denominator).is_none() {
            return None;
        }
        let (n, d) = (u64::from(self.numerator), u64::from(self.denominator));
        u32::try_from((n * 1000 + d / 2) / d).ok()
    }
}

/// An active display path: one desktop source on one target.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct PathFacts {
    /// The adapter that drives it (see [`AdapterFacts::luid`]).
    pub adapter_luid: String,
    /// Device path of the adapter (`DISPLAYCONFIG_ADAPTER_NAME`); joins the path to its driver.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub adapter_path: Option<String>,
    /// GDI device name of the source, e.g. `\\.\DISPLAY1`.
    pub source_name: Option<String>,
    /// Size of the source (the desktop's resolution).
    pub source_size: Option<(u32, u32)>,
    /// Monitor name as Windows shows it.
    pub monitor_name: Option<String>,
    /// Device path of the monitor.
    pub monitor_path: Option<String>,
    /// `DISPLAYCONFIG_VIDEO_OUTPUT_TECHNOLOGY`: the connector.
    pub output_technology: i32,
    /// Refresh rate of the path.
    pub refresh: Rational,
    /// The timing sent to the display, when Windows states it.
    pub signal: Option<SignalFacts>,
    /// Advanced Color (HDR and wide colour) state.
    pub advanced_color: Option<AdvancedColorFacts>,
    /// The same with HDR and wide colour apart, where Windows answers that query.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub advanced_color_2: Option<AdvancedColor2Facts>,
    /// SDR white level as Windows stores it (1000 = 80 nits).
    pub sdr_white_level: Option<u32>,
}

/// The video timing of a target.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct SignalFacts {
    /// Pixel clock in hertz.
    pub pixel_rate: u64,
    /// Active pixels.
    pub active: (u32, u32),
    /// Total pixels, blanking included.
    pub total: (u32, u32),
    /// Vertical refresh rate.
    pub refresh: Rational,
    /// Interlaced.
    pub interlaced: bool,
}

/// `DISPLAYCONFIG_GET_ADVANCED_COLOR_INFO`.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct AdvancedColorFacts {
    /// The display can take HDR or managed wide colour.
    pub supported: bool,
    /// It is on. This is HDR or automatic colour management; the output's colour space tells which.
    pub enabled: bool,
    /// Windows keeps it off (policy or an incompatible setup).
    pub force_disabled: bool,
    /// `DISPLAYCONFIG_COLOR_ENCODING` of the signal.
    pub color_encoding: i32,
    /// Bits per colour channel of the signal.
    pub bits_per_channel: u32,
}

impl AdvancedColorFacts {
    /// From the structure's bit field: bit 0 supported, bit 1 enabled, bit 3 forced off.
    pub fn from_bits(bits: u32, color_encoding: i32, bits_per_channel: u32) -> Self {
        Self {
            supported: bits & 1 != 0,
            enabled: bits & 2 != 0,
            force_disabled: bits & 8 != 0,
            color_encoding,
            bits_per_channel,
        }
    }
}

/// `DISPLAYCONFIG_GET_ADVANCED_COLOR_INFO_2`, in the Windows SDK's `wingdi.h` since the SDK for
/// Windows 11 24H2 (Microsoft's reference pages don't describe it). Older systems refuse the query.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct AdvancedColor2Facts {
    /// Advanced Color is on, as HDR or as automatic colour management.
    pub active: bool,
    /// Windows keeps it off by policy.
    pub limited_by_policy: bool,
    /// The display can be switched to HDR.
    pub hdr_supported: bool,
    /// The user has HDR switched on.
    pub hdr_user_enabled: bool,
    /// The display can take automatic colour management (wide colour on SDR).
    pub wide_supported: bool,
    /// The user has automatic colour management switched on.
    pub wide_user_enabled: bool,
    /// `DISPLAYCONFIG_ADVANCED_COLOR_MODE`: 0 SDR, 1 wide colour, 2 HDR.
    pub active_mode: i32,
}

impl AdvancedColor2Facts {
    /// From the structure's bit field: bit 0 supported, 1 active, 3 limited by policy, 4 and 5 HDR
    /// supported and on, 6 and 7 wide colour supported and on.
    pub fn from_bits(bits: u32, active_mode: i32) -> Self {
        let bit = |n: u32| bits & (1 << n) != 0;
        Self {
            active: bit(1),
            limited_by_policy: bit(3),
            hdr_supported: bit(4),
            hdr_user_enabled: bit(5),
            wide_supported: bit(6),
            wide_user_enabled: bit(7),
            active_mode,
        }
    }
}

impl PathFacts {
    /// Whether HDR can be switched on for the display, or why that isn't known. Advanced Color on
    /// its own doesn't say: since Windows 11 22H2 an SDR display with automatic colour management
    /// supports it too. The newer query tells the two apart; without it, `edid_hdr` (the display's
    /// EDID lists HDR10; `None`: not read) has to agree.
    pub fn hdr_available(&self, edid_hdr: Option<bool>) -> Result<bool, &'static str> {
        if let Some(a) = self.advanced_color_2 {
            return Ok(a.hdr_supported && !a.limited_by_policy);
        }
        let Some(a) = self.advanced_color else {
            return Err("Windows doesn't state Advanced Color for this display");
        };
        if !a.supported || a.force_disabled {
            return Ok(false);
        }
        match edid_hdr {
            Some(true) => Ok(true),
            Some(false) => Err(
                "Advanced Color is supported, but the EDID lists no HDR10: it may be automatic \
                 colour management on an SDR display",
            ),
            None => Err(
                "Advanced Color is supported, which can also mean automatic colour management on \
                 an SDR display, and no EDID was read to tell",
            ),
        }
    }
}

/// The driver of a display adapter.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct DriverFacts {
    /// Plug and Play instance ID of the adapter, e.g. `PCI\VEN_1002&DEV_744C&...\...`.
    pub instance_id: String,
    /// The kernel driver's service name, e.g. `amdkmdag`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub service: Option<String>,
    /// Driver version, e.g. `31.0.21921.1000`; Windows' own fallback drivers state none here.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub version: Option<String>,
    /// Driver provider, e.g. `Advanced Micro Devices, Inc.`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub provider: Option<String>,
    /// Driver date as the driver states it (`m-d-yyyy`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub date: Option<String>,
}

impl DriverFacts {
    /// Windows' own Basic Display or Basic Render driver: no graphics driver for the GPU is in
    /// use.
    pub fn is_fallback(&self) -> bool {
        self.service.as_deref().is_some_and(|s| {
            s.eq_ignore_ascii_case("BasicDisplay") || s.eq_ignore_ascii_case("BasicRender")
        })
    }
}

/// A monitor device.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct MonitorFacts {
    /// Plug and Play instance ID, `DISPLAY\<model>\<instance>`.
    pub instance_id: String,
    /// Its EDID in hex, as read (serial numbers cleared by [`WindowsFacts::redact`]).
    pub edid_hex: Option<String>,
    /// Why there is no EDID.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
    /// The device's Plug and Play container (`DEVPKEY_Device_ContainerId`), lower case without
    /// braces, as read: [`MonitorFacts::container`] leaves out the null container, and
    /// [`WindowsFacts::redact`] hashes it, since it is often derived from the serial number.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub container_id: Option<String>,
    /// Why there is no container.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub container_error: Option<String>,
}

/// The container Windows gives devices that are part of the computer itself.
pub const NULL_CONTAINER: &str = "00000000-0000-0000-ffff-ffffffffffff";

impl MonitorFacts {
    /// The container that stands for this monitor as one unit: not the computer's own (the null
    /// container) and not an all-zero GUID, which join nothing.
    pub fn container(&self) -> Option<&str> {
        self.container_id
            .as_deref()
            .filter(|c| *c != NULL_CONTAINER && c.contains(|x: char| x != '0' && x != '-'))
    }
}

/// A GUID as Windows stores it (a little-endian u32, two little-endian u16 and eight bytes), in
/// lower case without braces.
pub fn guid_text(b: &[u8]) -> Option<String> {
    let b: &[u8; 16] = b.try_into().ok()?;
    let d1 = u32::from_le_bytes([b[0], b[1], b[2], b[3]]);
    let d2 = u16::from_le_bytes([b[4], b[5]]);
    let d3 = u16::from_le_bytes([b[6], b[7]]);
    let tail: String = b[10..].iter().map(|x| format!("{x:02x}")).collect();
    Some(format!(
        "{d1:08x}-{d2:04x}-{d3:04x}-{:02x}{:02x}-{tail}",
        b[8], b[9]
    ))
}

/// One display, joined from the three sources, in words.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct DisplaySummary {
    /// The monitor's name.
    pub name: Option<String>,
    /// The adapter that drives it.
    pub adapter: Option<String>,
    /// Connector type, e.g. `hdmi`.
    pub connector: &'static str,
    /// Resolution sent to the display.
    pub resolution: Option<(u32, u32)>,
    /// Refresh rate in thousandths of a hertz.
    pub refresh_millihertz: Option<u32>,
    /// Bits per colour channel of the signal.
    pub bits_per_channel: Option<u32>,
    /// Signal encoding, e.g. `rgb`.
    pub color_encoding: Option<&'static str>,
    /// Whether HDR is on: the desktop's colour space is PQ. `None` when DXGI doesn't say.
    pub hdr_active: Option<bool>,
    /// Whether the display can be switched to HDR or managed wide colour.
    pub advanced_color_supported: Option<bool>,
    /// SDR white level in nits (HDR displays).
    pub sdr_white_nits: Option<f64>,
    /// Peak luminance in nits.
    pub max_luminance: Option<f32>,
    /// Whether an EDID was found for the monitor.
    pub has_edid: bool,
}

/// The connector behind a `DISPLAYCONFIG_VIDEO_OUTPUT_TECHNOLOGY`.
pub fn connector_name(technology: i32) -> &'static str {
    match technology {
        0 => "vga",
        1 => "svideo",
        2 => "composite",
        3 => "component",
        4 => "dvi",
        5 => "hdmi",
        6 => "lvds",
        8 => "d_jpn",
        9 => "sdi",
        10 => "displayport",
        11 => "displayport_embedded",
        12 => "udi",
        13 => "udi_embedded",
        14 => "sdtv_dongle",
        15 => "miracast",
        16 => "indirect_wired",
        17 => "indirect_virtual",
        18 => "displayport_usb_tunnel",
        // DISPLAYCONFIG_OUTPUT_TECHNOLOGY_INTERNAL, 0x80000000.
        i32::MIN => "internal",
        _ => "other",
    }
}

/// The name of a `DISPLAYCONFIG_COLOR_ENCODING`.
pub fn encoding_name(encoding: i32) -> Option<&'static str> {
    Some(match encoding {
        0 => "rgb",
        1 => "ycbcr444",
        2 => "ycbcr422",
        3 => "ycbcr420",
        4 => "intensity",
        _ => return None,
    })
}

/// Whether a `DXGI_COLOR_SPACE_TYPE` uses the PQ curve (`…_G2084_…`), i.e. HDR10 output.
pub fn is_pq(color_space: i32) -> bool {
    matches!(color_space, 12 | 13 | 14 | 16)
}

/// The Plug and Play instance ID inside a monitor's device path:
/// `\\?\DISPLAY#ABC1234#5&1&0&UID1#{guid}` → `DISPLAY\ABC1234\5&1&0&UID1`.
pub fn instance_of(path: &str) -> Option<String> {
    let rest = path.strip_prefix(r"\\?\")?;
    let (id, guid) = rest.rsplit_once('#')?;
    (guid.starts_with('{') && id.matches('#').count() == 2).then(|| id.replace('#', "\\"))
}

impl WindowsFacts {
    /// The driver of a path's adapter: by the adapter's device path, or else by its PCI vendor and
    /// device when exactly one listed adapter has them.
    pub fn driver_for(&self, p: &PathFacts) -> Option<&DriverFacts> {
        if let Some(id) = p.adapter_path.as_deref().and_then(instance_of) {
            return self
                .drivers
                .iter()
                .find(|d| d.instance_id.eq_ignore_ascii_case(&id));
        }
        let a = self.adapters.iter().find(|a| a.luid == p.adapter_luid)?;
        if a.vendor_id == 0 {
            return None;
        }
        let ids = format!("VEN_{:04X}&DEV_{:04X}", a.vendor_id, a.device_id);
        let mut hits = self
            .drivers
            .iter()
            .filter(|d| d.instance_id.to_ascii_uppercase().contains(&ids));
        match (hits.next(), hits.next()) {
            (Some(d), None) => Some(d),
            _ => None,
        }
    }

    /// The active displays, one per path, in Windows' order.
    pub fn displays(&self) -> Vec<DisplaySummary> {
        self.paths.iter().map(|p| self.display(p)).collect()
    }

    /// The DXGI output that shows a path. GDI names are unique across adapters. A hybrid laptop
    /// can list the output under another adapter than the path's, so all are searched.
    pub fn output_for(&self, p: &PathFacts) -> Option<&OutputFacts> {
        p.source_name.as_ref().and_then(|n| {
            self.adapters
                .iter()
                .flat_map(|a| &a.outputs)
                .find(|o| o.device_name == *n)
        })
    }

    fn display(&self, p: &PathFacts) -> DisplaySummary {
        let adapter = self.adapters.iter().find(|a| a.luid == p.adapter_luid);
        let output = self.output_for(p);
        let id = p.monitor_path.as_deref().and_then(instance_of);
        let monitor = id.and_then(|id| {
            self.monitors
                .iter()
                .find(|m| m.instance_id.eq_ignore_ascii_case(&id))
        });
        let color = p.advanced_color;
        DisplaySummary {
            name: p.monitor_name.clone().filter(|n| !n.is_empty()),
            adapter: adapter.map(|a| a.description.clone()),
            connector: connector_name(p.output_technology),
            resolution: p
                .signal
                .and_then(|s| stated_size(s.active))
                .or(p.source_size.and_then(stated_size)),
            refresh_millihertz: p
                .signal
                .and_then(|s| s.refresh.millihertz())
                .or(p.refresh.millihertz()),
            bits_per_channel: color.map(|c| c.bits_per_channel).filter(|b| *b != 0),
            color_encoding: color.and_then(|c| encoding_name(c.color_encoding)),
            hdr_active: output.and_then(|o| o.color_space).map(is_pq),
            advanced_color_supported: color.map(|c| c.supported),
            sdr_white_nits: p
                .sdr_white_level
                .filter(|l| *l != 0)
                .map(|l| f64::from(l) * 80.0 / 1000.0),
            max_luminance: output.and_then(|o| o.max_luminance).filter(|l| *l > 0.0),
            has_edid: monitor.is_some_and(|m| m.edid_hex.is_some()),
        }
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;

    #[test]
    fn redact_clears_edid_serials_and_leaves_the_rest() {
        let mut e = vec![0u8; 128];
        e[..8].copy_from_slice(&[0, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0]);
        e[12..16].copy_from_slice(&[1, 2, 3, 4]);
        let sum = e[..127].iter().fold(0u8, |a, b| a.wrapping_add(*b));
        e[127] = 0u8.wrapping_sub(sum);
        let raw = crate::compositor::facts::to_hex(&e);
        let mut f = WindowsFacts {
            monitors: vec![MonitorFacts {
                instance_id: r"DISPLAY\TST0001".into(),
                edid_hex: Some(raw.clone()),
                error: None,
                ..MonitorFacts::default()
            }],
            ..WindowsFacts::default()
        };
        let before = f.clone();
        f.redact();
        let h = f.monitors[0].edid_hex.as_deref().unwrap();
        assert_ne!(h, raw);
        assert_eq!(&h[24..32], "00000000");
        assert_eq!(f.monitors[0].instance_id, before.monitors[0].instance_id);
        // An EDID that can't be cleared isn't printed.
        f.monitors[0].edid_hex = Some("not hex".into());
        f.redact();
        assert_eq!(f.monitors[0].edid_hex, None);
        assert!(f.monitors[0].error.is_some());
    }

    #[test]
    fn containers_are_read_filtered_and_hashed() {
        let b = [
            0x2e, 0x3a, 0x5c, 0x6f, 0x4d, 0x1b, 0x8e, 0x4c, 0x9a, 0x7f, 0x2d, 0x3e, 0x4f, 0x5a,
            0x6b, 0x7c,
        ];
        let guid = guid_text(&b).unwrap();
        assert_eq!(guid, "6f5c3a2e-1b4d-4c8e-9a7f-2d3e4f5a6b7c");
        assert_eq!(guid_text(&b[..15]), None);
        let m = |c: &str| MonitorFacts {
            container_id: Some(c.into()),
            ..MonitorFacts::default()
        };
        assert_eq!(m(&guid).container(), Some(guid.as_str()));
        assert_eq!(m(NULL_CONTAINER).container(), None);
        assert_eq!(m("00000000-0000-0000-0000-000000000000").container(), None);
        let mut f = WindowsFacts {
            monitors: vec![m(&guid)],
            ..WindowsFacts::default()
        };
        f.redact();
        let shown = f.monitors[0].container_id.as_deref().unwrap();
        assert_eq!(shown, displaycaps_model::redact::stable_hash(&guid));
        let mut f = WindowsFacts {
            monitors: vec![m(NULL_CONTAINER)],
            ..WindowsFacts::default()
        };
        f.redact();
        assert_eq!(f.monitors[0].container(), None);
    }

    #[test]
    fn a_refused_format_keeps_the_other_formats_modes() {
        let mode = |w, h| OutputMode {
            size: (w, h),
            refresh: Rational {
                numerator: 60,
                denominator: 1,
            },
            ..OutputMode::default()
        };
        let eight = vec![mode(1920, 1080), mode(1280, 720), mode(1920, 1080)];
        let (modes, error) =
            join_mode_lists([(8, Ok(eight.clone())), (10, Err("0x887a0004".into()))]);
        assert_eq!(modes.len(), 2);
        assert!(modes.iter().all(|m| m.bits == [8]));
        assert_eq!(error.as_deref(), Some("10-bit list: 0x887a0004"));
        let (modes, error) = join_mode_lists([(8, Ok(eight)), (10, Ok(vec![mode(1920, 1080)]))]);
        let bits: Vec<_> = modes.iter().map(|m| m.bits.clone()).collect();
        assert_eq!(bits, [vec![8], vec![8, 10]]);
        assert_eq!(error, None);
    }

    /// The lab guest's display, as Windows sent it.
    pub(crate) fn basic_display() -> WindowsFacts {
        let p = concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/../../tests/fixtures/windows-facts/basic-display.json"
        );
        serde_json::from_str(&std::fs::read_to_string(p).unwrap()).unwrap()
    }

    #[test]
    fn advanced_color_alone_is_not_hdr() {
        let old = |bits| PathFacts {
            advanced_color: Some(AdvancedColorFacts::from_bits(bits, 0, 10)),
            ..PathFacts::default()
        };
        // An SDR display with automatic colour management on, on a system without the newer query.
        assert!(old(0b11).hdr_available(Some(false)).is_err());
        assert!(old(0b11).hdr_available(None).is_err());
        assert_eq!(old(0b1).hdr_available(Some(true)), Ok(true));
        // Not supported, or forced off.
        assert_eq!(old(0).hdr_available(Some(true)), Ok(false));
        assert_eq!(old(0b1001).hdr_available(Some(true)), Ok(false));
        assert!(PathFacts::default().hdr_available(Some(true)).is_err());
        // The newer query answers by itself, against either.
        let new = |bits, mode| PathFacts {
            advanced_color_2: Some(AdvancedColor2Facts::from_bits(bits, mode)),
            ..old(0b11)
        };
        let wide = new(0b1100_0011, 1);
        assert!(wide.advanced_color_2.unwrap().wide_user_enabled);
        assert_eq!(wide.hdr_available(Some(true)), Ok(false));
        assert_eq!(new(0b0001_0001, 0).hdr_available(None), Ok(true));
        assert_eq!(new(0b0001_1001, 0).hdr_available(None), Ok(false));
    }

    #[test]
    fn markers_for_no_value_are_not_numbers() {
        for v in [0, 0xFFFF_FFFE, 0xFFFF_FFFF] {
            assert_eq!(stated(v), None);
            assert_eq!(stated_size((1920, v)), None);
            let r = |numerator, denominator| Rational {
                numerator,
                denominator,
            };
            assert_eq!(r(v, v).millihertz(), None);
            assert_eq!(r(60, v).millihertz(), None);
        }
        let f = basic_display();
        let s = f.paths[0].signal.unwrap();
        assert_eq!(
            (s.pixel_rate, s.refresh.numerator),
            (4_294_967_294, 4_294_967_294)
        );
        let d = &f.displays()[0];
        assert_eq!(d.refresh_millihertz, Some(64_000));
        assert_eq!(d.resolution, Some((1280, 800)));
    }

    #[test]
    fn access_denied_from_either_call_means_no_desktop() {
        let mut f = WindowsFacts::default();
        assert!(!f.no_desktop());
        f.paths_error_code = Some(5);
        assert!(f.no_desktop());
        f.paths_error_code = Some(87);
        assert!(!f.no_desktop());
    }

    /// An HDR TV over HDMI at 59.94 Hz beside an SDR monitor over DisplayPort. Synthetic.
    fn facts() -> WindowsFacts {
        WindowsFacts {
            adapters: vec![AdapterFacts {
                luid: "0:1".into(),
                description: "Test GPU".into(),
                outputs: vec![
                    OutputFacts {
                        device_name: r"\\.\DISPLAY1".into(),
                        attached_to_desktop: true,
                        bits_per_color: Some(10),
                        color_space: Some(12),
                        max_luminance: Some(1000.0),
                        ..OutputFacts::default()
                    },
                    OutputFacts {
                        device_name: r"\\.\DISPLAY2".into(),
                        attached_to_desktop: true,
                        bits_per_color: Some(8),
                        color_space: Some(0),
                        ..OutputFacts::default()
                    },
                ],
                ..AdapterFacts::default()
            }],
            paths: vec![
                PathFacts {
                    adapter_luid: "0:1".into(),
                    adapter_path: None,
                    source_name: Some(r"\\.\DISPLAY1".into()),
                    source_size: Some((3840, 2160)),
                    monitor_name: Some("TEST TV".into()),
                    monitor_path: Some(r"\\?\DISPLAY#TST0001#5&1&0&UID1#{0}".into()),
                    output_technology: 5,
                    refresh: Rational {
                        numerator: 60_000,
                        denominator: 1001,
                    },
                    signal: Some(SignalFacts {
                        pixel_rate: 593_406_593,
                        active: (3840, 2160),
                        total: (4400, 2250),
                        refresh: Rational {
                            numerator: 60_000,
                            denominator: 1001,
                        },
                        interlaced: false,
                    }),
                    advanced_color: Some(AdvancedColorFacts::from_bits(0b11, 2, 10)),
                    advanced_color_2: None,
                    sdr_white_level: Some(2500),
                },
                PathFacts {
                    adapter_luid: "0:1".into(),
                    adapter_path: None,
                    source_name: Some(r"\\.\DISPLAY2".into()),
                    source_size: Some((2560, 1440)),
                    monitor_path: Some(r"\\?\DISPLAY#TST0002#5&1&0&UID2#{0}".into()),
                    output_technology: 10,
                    refresh: Rational {
                        numerator: 144,
                        denominator: 1,
                    },
                    advanced_color: Some(AdvancedColorFacts::from_bits(0b1000, 0, 8)),
                    ..PathFacts::default()
                },
            ],
            monitors: vec![MonitorFacts {
                // Windows writes the two in different cases on some systems.
                instance_id: r"DISPLAY\TST0001\5&1&0&uid1".into(),
                edid_hex: Some("00".into()),
                error: None,
                ..MonitorFacts::default()
            }],
            ..WindowsFacts::default()
        }
    }

    #[test]
    fn the_three_sources_join_into_displays() {
        let d = facts().displays();
        assert_eq!(d.len(), 2);
        let tv = &d[0];
        assert_eq!(tv.name.as_deref(), Some("TEST TV"));
        assert_eq!(tv.adapter.as_deref(), Some("Test GPU"));
        assert_eq!(tv.connector, "hdmi");
        assert_eq!(tv.resolution, Some((3840, 2160)));
        assert_eq!(tv.refresh_millihertz, Some(59_940));
        assert_eq!(tv.bits_per_channel, Some(10));
        assert_eq!(tv.color_encoding, Some("ycbcr422"));
        assert_eq!(tv.hdr_active, Some(true));
        assert_eq!(tv.sdr_white_nits, Some(200.0));
        assert!(tv.has_edid);
        let pc = &d[1];
        assert_eq!(pc.connector, "displayport");
        assert_eq!(pc.resolution, Some((2560, 1440)));
        assert_eq!(pc.refresh_millihertz, Some(144_000));
        assert_eq!(pc.hdr_active, Some(false));
        assert_eq!(pc.advanced_color_supported, Some(false));
        assert_eq!(pc.sdr_white_nits, None);
        assert!(!pc.has_edid);
    }

    #[test]
    fn advanced_color_on_is_not_taken_for_hdr() {
        // Automatic colour management on an SDR display: Advanced Color is on, the desktop isn't PQ.
        let mut f = facts();
        f.adapters[0].outputs[0].color_space = Some(0);
        let d = f.displays();
        assert_eq!(d[0].advanced_color_supported, Some(true));
        assert_eq!(d[0].hdr_active, Some(false));
        // Without the newer DXGI interface it isn't known.
        f.adapters[0].outputs[0].color_space = None;
        assert_eq!(f.displays()[0].hdr_active, None);
    }

    #[test]
    fn unspecified_rates_are_unknown() {
        let r = |numerator, denominator| {
            Rational {
                numerator,
                denominator,
            }
            .millihertz()
        };
        assert_eq!(r(0, 0), None);
        assert_eq!(r(60, 0), None);
        assert_eq!(r(24_000, 1001), Some(23_976));
        assert_eq!(r(60, 1), Some(60_000));
        assert_eq!(r(u32::MAX, 1), None);
    }

    #[test]
    fn instance_ids_come_out_of_device_paths() {
        assert_eq!(
            instance_of(r"\\?\DISPLAY#ABC1234#5&1&0&UID1#{e6f07b5f-ee97-4a90-b076-33f57bf4eaa7}")
                .as_deref(),
            Some(r"DISPLAY\ABC1234\5&1&0&UID1")
        );
        assert_eq!(instance_of(""), None);
        assert_eq!(instance_of(r"\\?\DISPLAY#ABC1234"), None);
        assert_eq!(instance_of(r"DISPLAY\ABC1234\5&1"), None);
    }

    #[test]
    fn facts_round_trip_through_json() {
        let f = facts();
        let text = serde_json::to_string(&f).unwrap();
        assert_eq!(serde_json::from_str::<WindowsFacts>(&text).unwrap(), f);
    }
}
