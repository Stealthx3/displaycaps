// SPDX-License-Identifier: LGPL-2.1-or-later
// `container` is adapted from InputCaps main (commit 267b4cf)
// crates/inputcaps-backends/src/windows/live.rs.
// `monitors`, `reg_binary`, `reg_string` and `app_container` are adapted from AudioCaps main
// (commit e7a7113) crates/audiocaps-backends/src/wasapi/live.rs.
//! The live Windows reader. Everything here only asks:
//!
//! - DXGI: a factory, its adapters and outputs, their descriptions and the outputs' mode lists.
//!   No Direct3D device is created and no output is taken over (`FindClosestMatchingMode`, `TakeOwnership` and
//!   `SetFullscreenState` are never called).
//! - `QueryDisplayConfig` for the active paths and `DisplayConfigGetDeviceInfo` with the GET types.
//!   `SetDisplayConfig` and `DisplayConfigSetDeviceInfo` are never called.
//! - SetupAPI: present monitors, their containers and the EDID Windows keeps in the registry, and the display
//!   adapters' driver service and the version, provider and date in their driver keys. No DDC/CI,
//!   no I2C.

#![allow(unsafe_code)]

use std::mem::size_of;

use windows::Win32::Devices::DeviceAndDriverInstallation::{
    CM_Get_DevNode_PropertyW, CONFIGRET, CR_SUCCESS, DICS_FLAG_GLOBAL, DIGCF_PRESENT, DIREG_DEV,
    DIREG_DRV, GUID_DEVCLASS_DISPLAY, GUID_DEVCLASS_MONITOR, HDEVINFO, SP_DEVINFO_DATA,
    SPDRP_SERVICE, SetupDiCreateDeviceInfoList, SetupDiDestroyDeviceInfoList,
    SetupDiEnumDeviceInfo, SetupDiGetClassDevsW, SetupDiGetDeviceInstanceIdW,
    SetupDiGetDeviceRegistryPropertyW, SetupDiOpenDevRegKey, SetupDiOpenDeviceInfoW,
};
use windows::Win32::Devices::Display::{
    DISPLAYCONFIG_ADAPTER_NAME, DISPLAYCONFIG_DEVICE_INFO_GET_ADAPTER_NAME,
    DISPLAYCONFIG_DEVICE_INFO_GET_ADVANCED_COLOR_INFO,
    DISPLAYCONFIG_DEVICE_INFO_GET_SDR_WHITE_LEVEL, DISPLAYCONFIG_DEVICE_INFO_GET_SOURCE_NAME,
    DISPLAYCONFIG_DEVICE_INFO_GET_TARGET_NAME, DISPLAYCONFIG_DEVICE_INFO_HEADER,
    DISPLAYCONFIG_DEVICE_INFO_TYPE, DISPLAYCONFIG_GET_ADVANCED_COLOR_INFO, DISPLAYCONFIG_MODE_INFO,
    DISPLAYCONFIG_MODE_INFO_TYPE_SOURCE, DISPLAYCONFIG_MODE_INFO_TYPE_TARGET,
    DISPLAYCONFIG_PATH_INFO, DISPLAYCONFIG_RATIONAL,
    DISPLAYCONFIG_SCANLINE_ORDERING_INTERLACED_LOWERFIELDFIRST,
    DISPLAYCONFIG_SCANLINE_ORDERING_INTERLACED_UPPERFIELDFIRST, DISPLAYCONFIG_SDR_WHITE_LEVEL,
    DISPLAYCONFIG_SOURCE_DEVICE_NAME, DISPLAYCONFIG_TARGET_DEVICE_NAME, DisplayConfigGetDeviceInfo,
    GetDisplayConfigBufferSizes, QDC_ONLY_ACTIVE_PATHS, QueryDisplayConfig,
};
use windows::Win32::Devices::Properties::{
    DEVPKEY_Device_ContainerId, DEVPROP_TYPE_GUID, DEVPROPTYPE,
};
use windows::Win32::Foundation::{
    CloseHandle, ERROR_INSUFFICIENT_BUFFER, ERROR_SUCCESS, HANDLE, LUID, RECT,
};
use windows::Win32::Graphics::Dxgi::Common::{
    DXGI_FORMAT, DXGI_FORMAT_B8G8R8A8_UNORM, DXGI_FORMAT_R10G10B10A2_UNORM, DXGI_MODE_DESC,
    DXGI_MODE_SCANLINE_ORDER_LOWER_FIELD_FIRST, DXGI_MODE_SCANLINE_ORDER_UPPER_FIELD_FIRST,
};
use windows::Win32::Graphics::Dxgi::{
    CreateDXGIFactory1, DXGI_ADAPTER_FLAG_SOFTWARE, DXGI_ENUM_MODES_INTERLACED,
    DXGI_ERROR_MORE_DATA, DXGI_ERROR_NOT_FOUND, DXGI_FEATURE_PRESENT_ALLOW_TEARING, IDXGIAdapter1,
    IDXGIFactory1, IDXGIFactory5, IDXGIOutput, IDXGIOutput6,
};
use windows::Win32::Security::{GetTokenInformation, TOKEN_QUERY, TokenIsAppContainer};
use windows::Win32::System::Registry::{
    HKEY, HKEY_LOCAL_MACHINE, KEY_READ, RRF_RT_REG_SZ, RegCloseKey, RegGetValueW, RegQueryValueExW,
};
use windows::Win32::System::Threading::{GetCurrentProcess, OpenProcessToken};
use windows::core::{BOOL, Interface, PCWSTR, w};

use super::facts::{
    AdapterFacts, AdvancedColor2Facts, AdvancedColorFacts, DriverFacts, MonitorFacts, OsFacts,
    OutputFacts, OutputMode, PathFacts, Rational, SignalFacts, WindowsFacts, guid_text,
    instance_of, join_mode_lists,
};

/// Reads everything. A source that fails leaves its part empty and a line in `errors`.
pub fn read() -> WindowsFacts {
    read_for(Want {
        edids: true,
        containers: true,
        drivers: true,
    })
}

/// What [`read_for`] reads besides the adapters, outputs and paths.
#[derive(Debug, Clone, Copy)]
pub struct Want {
    /// The monitors' EDIDs (the sink chain or the link is in scope).
    pub edids: bool,
    /// The monitors' containers (endpoint identity is in scope).
    pub containers: bool,
    /// The adapters' drivers and the outputs' mode lists (the driver layer is in scope).
    pub drivers: bool,
}

/// [`read`], with only the parts in `want`.
pub fn read_for(want: Want) -> WindowsFacts {
    let mut f = WindowsFacts {
        os: os(),
        app_container: app_container(),
        ..WindowsFacts::default()
    };
    if let Err(e) = dxgi(&mut f, want.drivers) {
        f.errors.push(e);
    }
    match paths() {
        Ok(p) => f.paths = p,
        Err((e, code)) => {
            f.errors.push(e);
            f.paths_error_code = code;
        }
    }
    if want.drivers {
        match adapter_drivers() {
            Ok(d) => f.drivers = d,
            Err(e) => f.errors.push(e),
        }
        // The adapters in use that aren't in the display class: Windows' Basic Display is a
        // system device.
        for p in &f.paths {
            let Some(id) = p.adapter_path.as_deref().and_then(instance_of) else {
                continue;
            };
            if f.drivers
                .iter()
                .any(|d| d.instance_id.eq_ignore_ascii_case(&id))
            {
                continue;
            }
            match device_driver(&id) {
                Ok(d) => f.drivers.push(d),
                Err(e) => f.errors.push(e),
            }
        }
    }
    if want.edids || want.containers {
        match monitors(want) {
            Ok(m) => f.monitors = m,
            Err(e) => f.errors.push(e),
        }
    }
    f
}

/// The text of a NUL-terminated buffer.
fn text(b: &[u16]) -> String {
    let n = b.iter().position(|&c| c == 0).unwrap_or(b.len());
    String::from_utf16_lossy(&b[..n])
}

fn luid(l: LUID) -> String {
    format!("{:x}:{:x}", l.HighPart, l.LowPart)
}

fn failed(what: &str, e: &windows::core::Error) -> String {
    format!("{what}: {:#010x}", e.code().0)
}

// ----- DXGI ------------------------------------------------------------------------------------

fn dxgi(f: &mut WindowsFacts, modes: bool) -> Result<(), String> {
    // SAFETY: creates a factory object; no device.
    let factory: IDXGIFactory1 =
        unsafe { CreateDXGIFactory1() }.map_err(|e| failed("CreateDXGIFactory1", &e))?;
    f.allow_tearing = factory.cast::<IDXGIFactory5>().ok().and_then(|f5| {
        let mut allow = BOOL(0);
        // SAFETY: this feature answers with one BOOL.
        unsafe {
            f5.CheckFeatureSupport(
                DXGI_FEATURE_PRESENT_ALLOW_TEARING,
                (&mut allow as *mut BOOL).cast(),
                size_of::<BOOL>() as u32,
            )
        }
        .ok()
        .map(|()| allow.as_bool())
    });
    for i in 0.. {
        // SAFETY: a valid factory; past the end it answers DXGI_ERROR_NOT_FOUND.
        match unsafe { factory.EnumAdapters1(i) } {
            Ok(a) => match adapter(&a, modes) {
                Ok(x) => f.adapters.push(x),
                Err(e) => f.errors.push(e),
            },
            Err(e) if e.code() == DXGI_ERROR_NOT_FOUND => break,
            Err(e) => return Err(failed("EnumAdapters1", &e)),
        }
    }
    Ok(())
}

fn adapter(a: &IDXGIAdapter1, modes: bool) -> Result<AdapterFacts, String> {
    // SAFETY: a valid adapter.
    let d = unsafe { a.GetDesc1() }.map_err(|e| failed("IDXGIAdapter1::GetDesc1", &e))?;
    let mut out = AdapterFacts {
        luid: luid(d.AdapterLuid),
        description: text(&d.Description),
        vendor_id: d.VendorId,
        device_id: d.DeviceId,
        software: d.Flags & DXGI_ADAPTER_FLAG_SOFTWARE.0 as u32 != 0,
        outputs: vec![],
    };
    // Ends at the first error: past the end it is DXGI_ERROR_NOT_FOUND, and in session 0 (a
    // service) DXGI has no outputs to list.
    for i in 0.. {
        // SAFETY: a valid adapter.
        let Ok(o) = (unsafe { a.EnumOutputs(i) }) else {
            break;
        };
        if let Some(mut x) = output(&o) {
            if modes {
                (x.modes, x.modes_error) = mode_list(&o);
            }
            out.outputs.push(x);
        }
    }
    Ok(out)
}

fn size(r: RECT) -> (u32, u32) {
    (r.right.abs_diff(r.left), r.bottom.abs_diff(r.top))
}

fn output(o: &IDXGIOutput) -> Option<OutputFacts> {
    if let Ok(o6) = o.cast::<IDXGIOutput6>() {
        // SAFETY: a valid output.
        if let Ok(d) = unsafe { o6.GetDesc1() } {
            let xy = |p: [f32; 2]| (p[0], p[1]);
            // All zeros is a driver that doesn't say, not a display that is black.
            let lit = d.MaxLuminance > 0.0;
            return Some(OutputFacts {
                device_name: text(&d.DeviceName),
                attached_to_desktop: d.AttachedToDesktop.as_bool(),
                desktop_size: size(d.DesktopCoordinates),
                bits_per_color: Some(d.BitsPerColor).filter(|b| *b != 0),
                color_space: Some(d.ColorSpace.0),
                chromaticities: Some([
                    xy(d.RedPrimary),
                    xy(d.GreenPrimary),
                    xy(d.BluePrimary),
                    xy(d.WhitePoint),
                ])
                .filter(|c| c.iter().any(|p| *p != (0.0, 0.0))),
                min_luminance: lit.then_some(d.MinLuminance),
                max_luminance: lit.then_some(d.MaxLuminance),
                max_full_frame_luminance: lit.then_some(d.MaxFullFrameLuminance),
                ..OutputFacts::default()
            });
        }
    }
    // SAFETY: a valid output.
    let d = unsafe { o.GetDesc() }.ok()?;
    Some(OutputFacts {
        device_name: text(&d.DeviceName),
        attached_to_desktop: d.AttachedToDesktop.as_bool(),
        desktop_size: size(d.DesktopCoordinates),
        ..OutputFacts::default()
    })
}

/// The modes the output offers (`IDXGIOutput::GetDisplayModeList`), with exact refresh rates:
/// one per size, rate and scan order, each with the bit depths whose formats list it (8:
/// B8G8R8A8, 10: R10G10B10A2). Asking changes nothing; no device is created.
fn mode_list(o: &IDXGIOutput) -> (Vec<OutputMode>, Option<String>) {
    let list = |format| {
        modes_for(o, format).map(|l| {
            l.iter()
                .map(|m| OutputMode {
                    size: (m.Width, m.Height),
                    refresh: Rational {
                        numerator: m.RefreshRate.Numerator,
                        denominator: m.RefreshRate.Denominator,
                    },
                    interlaced: [
                        DXGI_MODE_SCANLINE_ORDER_UPPER_FIELD_FIRST,
                        DXGI_MODE_SCANLINE_ORDER_LOWER_FIELD_FIRST,
                    ]
                    .contains(&m.ScanlineOrdering),
                    bits: vec![],
                })
                .collect()
        })
    };
    join_mode_lists([
        (8, list(DXGI_FORMAT_B8G8R8A8_UNORM)),
        (10, list(DXGI_FORMAT_R10G10B10A2_UNORM)),
    ])
}

/// One format's list. The list can grow between the count and the read (Windows answers
/// `DXGI_ERROR_MORE_DATA`), so that is tried again.
fn modes_for(o: &IDXGIOutput, format: DXGI_FORMAT) -> Result<Vec<DXGI_MODE_DESC>, String> {
    let flags = DXGI_ENUM_MODES_INTERLACED;
    for _ in 0..4 {
        let mut n = 0u32;
        // SAFETY: a count query on a valid output.
        unsafe { o.GetDisplayModeList(format, flags, &mut n, None) }
            .map_err(|e| failed("IDXGIOutput::GetDisplayModeList", &e))?;
        let mut list = vec![DXGI_MODE_DESC::default(); n as usize];
        // SAFETY: `list` holds `n` entries.
        match unsafe { o.GetDisplayModeList(format, flags, &mut n, Some(list.as_mut_ptr())) } {
            Ok(()) => {
                list.truncate(n as usize);
                return Ok(list);
            }
            Err(e) if e.code() == DXGI_ERROR_MORE_DATA => continue,
            Err(e) => return Err(failed("IDXGIOutput::GetDisplayModeList", &e)),
        }
    }
    Err("IDXGIOutput::GetDisplayModeList: the list kept changing".into())
}

// ----- display paths ---------------------------------------------------------------------------

fn rational(r: DISPLAYCONFIG_RATIONAL) -> Rational {
    Rational {
        numerator: r.Numerator,
        denominator: r.Denominator,
    }
}

/// The active paths and their modes; on failure the error line and the Win32 code.
type Query = (Vec<DISPLAYCONFIG_PATH_INFO>, Vec<DISPLAYCONFIG_MODE_INFO>);

fn query() -> Result<Query, (String, Option<u32>)> {
    // The configuration can grow between the two calls, so a too-small buffer is tried again.
    for _ in 0..4 {
        let (mut np, mut nm) = (0u32, 0u32);
        // SAFETY: valid out-pointers.
        let r = unsafe { GetDisplayConfigBufferSizes(QDC_ONLY_ACTIVE_PATHS, &mut np, &mut nm) };
        if r != ERROR_SUCCESS {
            return Err((format!("GetDisplayConfigBufferSizes: {}", r.0), Some(r.0)));
        }
        let mut paths = vec![DISPLAYCONFIG_PATH_INFO::default(); np as usize];
        let mut modes = vec![DISPLAYCONFIG_MODE_INFO::default(); nm as usize];
        // SAFETY: the arrays hold the counts passed in.
        let r = unsafe {
            QueryDisplayConfig(
                QDC_ONLY_ACTIVE_PATHS,
                &mut np,
                paths.as_mut_ptr(),
                &mut nm,
                modes.as_mut_ptr(),
                None,
            )
        };
        if r == ERROR_SUCCESS {
            paths.truncate(np as usize);
            modes.truncate(nm as usize);
            return Ok((paths, modes));
        }
        if r != ERROR_INSUFFICIENT_BUFFER {
            return Err((format!("QueryDisplayConfig: {}", r.0), Some(r.0)));
        }
    }
    Err((
        "QueryDisplayConfig: the configuration kept changing".into(),
        None,
    ))
}

/// Asks for one device information packet. `T` starts with the header (`#[repr(C)]`).
///
/// # Safety
/// `kind` must be the GET type that belongs to `T`, and `header` must return `T`'s first field.
unsafe fn info<T: Default>(
    kind: DISPLAYCONFIG_DEVICE_INFO_TYPE,
    adapter: LUID,
    id: u32,
    header: fn(&mut T) -> &mut DISPLAYCONFIG_DEVICE_INFO_HEADER,
) -> Option<T> {
    let mut v = T::default();
    *header(&mut v) = DISPLAYCONFIG_DEVICE_INFO_HEADER {
        r#type: kind,
        size: size_of::<T>() as u32,
        adapterId: adapter,
        id,
    };
    // SAFETY: the packet is a whole `T` of the stated size, passed by its first field.
    let r = unsafe { DisplayConfigGetDeviceInfo((&mut v as *mut T).cast()) };
    (r == 0).then_some(v)
}

fn paths() -> Result<Vec<PathFacts>, (String, Option<u32>)> {
    let (paths, modes) = query()?;
    Ok(paths.iter().map(|p| path(p, &modes)).collect())
}

/// `DISPLAYCONFIG_DEVICE_INFO_GET_ADVANCED_COLOR_INFO_2`: a GET query newer than the windows
/// crate's metadata.
const GET_ADVANCED_COLOR_INFO_2: DISPLAYCONFIG_DEVICE_INFO_TYPE =
    DISPLAYCONFIG_DEVICE_INFO_TYPE(15);

/// `DISPLAYCONFIG_GET_ADVANCED_COLOR_INFO_2` as the Windows SDK's `wingdi.h` declares it.
#[repr(C)]
#[derive(Clone, Copy, Default)]
struct AdvancedColorInfo2 {
    header: DISPLAYCONFIG_DEVICE_INFO_HEADER,
    /// The bit field, see [`AdvancedColor2Facts::from_bits`].
    value: u32,
    color_encoding: i32,
    bits_per_color_channel: u32,
    active_color_mode: i32,
}

fn path(p: &DISPLAYCONFIG_PATH_INFO, modes: &[DISPLAYCONFIG_MODE_INFO]) -> PathFacts {
    let (s, t) = (&p.sourceInfo, &p.targetInfo);
    // SAFETY: without QDC_VIRTUAL_MODE_AWARE the unions hold plain indexes; an invalid one
    // (0xffffffff) is past the end.
    let (si, ti) = unsafe { (s.Anonymous.modeInfoIdx, t.Anonymous.modeInfoIdx) };
    let source = modes
        .get(si as usize)
        .filter(|m| m.infoType == DISPLAYCONFIG_MODE_INFO_TYPE_SOURCE)
        // SAFETY: the type tag says the union holds a source mode.
        .map(|m| unsafe { m.Anonymous.sourceMode });
    let target = modes
        .get(ti as usize)
        .filter(|m| m.infoType == DISPLAYCONFIG_MODE_INFO_TYPE_TARGET)
        // SAFETY: the type tag says the union holds a target mode.
        .map(|m| unsafe { m.Anonymous.targetMode.targetVideoSignalInfo });
    // SAFETY (all four): the GET type belongs to the structure, whose first field is the header.
    let source_name = unsafe {
        info::<DISPLAYCONFIG_SOURCE_DEVICE_NAME>(
            DISPLAYCONFIG_DEVICE_INFO_GET_SOURCE_NAME,
            s.adapterId,
            s.id,
            |v| &mut v.header,
        )
    };
    // SAFETY: as above.
    let target_name = unsafe {
        info::<DISPLAYCONFIG_TARGET_DEVICE_NAME>(
            DISPLAYCONFIG_DEVICE_INFO_GET_TARGET_NAME,
            t.adapterId,
            t.id,
            |v| &mut v.header,
        )
    };
    // SAFETY: as above.
    let color = unsafe {
        info::<DISPLAYCONFIG_GET_ADVANCED_COLOR_INFO>(
            DISPLAYCONFIG_DEVICE_INFO_GET_ADVANCED_COLOR_INFO,
            t.adapterId,
            t.id,
            |v| &mut v.header,
        )
    };
    // SAFETY: as above; a system that doesn't know the query refuses it.
    let color2 = unsafe {
        info::<AdvancedColorInfo2>(GET_ADVANCED_COLOR_INFO_2, t.adapterId, t.id, |v| {
            &mut v.header
        })
    };
    // SAFETY: as above.
    let adapter_name = unsafe {
        info::<DISPLAYCONFIG_ADAPTER_NAME>(
            DISPLAYCONFIG_DEVICE_INFO_GET_ADAPTER_NAME,
            t.adapterId,
            0,
            |v| &mut v.header,
        )
    };
    // SAFETY: as above.
    let white = unsafe {
        info::<DISPLAYCONFIG_SDR_WHITE_LEVEL>(
            DISPLAYCONFIG_DEVICE_INFO_GET_SDR_WHITE_LEVEL,
            t.adapterId,
            t.id,
            |v| &mut v.header,
        )
    };
    PathFacts {
        adapter_luid: luid(t.adapterId),
        adapter_path: adapter_name
            .map(|n| text(&n.adapterDevicePath))
            .filter(|n| !n.is_empty()),
        source_name: source_name.map(|n| text(&n.viewGdiDeviceName)),
        source_size: source.map(|m| (m.width, m.height)),
        monitor_name: target_name
            .as_ref()
            .map(|n| text(&n.monitorFriendlyDeviceName))
            .filter(|n| !n.is_empty()),
        monitor_path: target_name
            .as_ref()
            .map(|n| text(&n.monitorDevicePath))
            .filter(|n| !n.is_empty()),
        output_technology: t.outputTechnology.0,
        refresh: rational(t.refreshRate),
        signal: target.map(|v| SignalFacts {
            pixel_rate: v.pixelRate,
            active: (v.activeSize.cx, v.activeSize.cy),
            total: (v.totalSize.cx, v.totalSize.cy),
            refresh: rational(v.vSyncFreq),
            interlaced: [
                DISPLAYCONFIG_SCANLINE_ORDERING_INTERLACED_UPPERFIELDFIRST,
                DISPLAYCONFIG_SCANLINE_ORDERING_INTERLACED_LOWERFIELDFIRST,
            ]
            .contains(&v.scanLineOrdering),
        }),
        advanced_color: color.map(|c| {
            AdvancedColorFacts::from_bits(
                // SAFETY: both union members are the same 32 bits.
                unsafe { c.Anonymous.value },
                c.colorEncoding.0,
                c.bitsPerColorChannel,
            )
        }),
        advanced_color_2: color2
            .map(|c| AdvancedColor2Facts::from_bits(c.value, c.active_color_mode)),
        sdr_white_level: white.map(|w| w.SDRWhiteLevel),
    }
}

// ----- monitors --------------------------------------------------------------------------------

fn monitors(want: Want) -> Result<Vec<MonitorFacts>, String> {
    let mut out = vec![];
    // SAFETY: lists present monitors; the list is destroyed below.
    let set = unsafe {
        SetupDiGetClassDevsW(
            Some(&GUID_DEVCLASS_MONITOR),
            PCWSTR::null(),
            None,
            DIGCF_PRESENT,
        )
    }
    .map_err(|e| failed("SetupDiGetClassDevs", &e))?;
    for i in 0.. {
        let mut data = SP_DEVINFO_DATA {
            cbSize: size_of::<SP_DEVINFO_DATA>() as u32,
            ..SP_DEVINFO_DATA::default()
        };
        // SAFETY: valid set and out-structure; fails past the end.
        if unsafe { SetupDiEnumDeviceInfo(set, i, &mut data) }.is_err() {
            break;
        }
        let mut id = [0u16; 512];
        // SAFETY: `id` has room for 512 characters.
        if unsafe { SetupDiGetDeviceInstanceIdW(set, &data, Some(&mut id), None) }.is_err() {
            continue;
        }
        let mut m = MonitorFacts {
            instance_id: text(&id),
            ..MonitorFacts::default()
        };
        if want.containers {
            match container(data.DevInst) {
                Ok(c) => m.container_id = Some(c),
                Err(e) => m.container_error = Some(e),
            }
        }
        if want.edids {
            // SAFETY: opens the device's hardware key read-only; closed below.
            match unsafe {
                SetupDiOpenDevRegKey(set, &data, DICS_FLAG_GLOBAL.0, 0, DIREG_DEV, KEY_READ.0)
            } {
                Ok(key) => {
                    match reg_binary(key, w!("EDID")) {
                        // Kept as read: the sink key comes from the raw EDID, as on Linux.
                        // `WindowsFacts::redact` clears the serials before anything is printed.
                        Ok(b) => m.edid_hex = Some(crate::compositor::facts::to_hex(&b)),
                        Err(e) => m.error = Some(e),
                    }
                    // SAFETY: the key came from SetupDiOpenDevRegKey.
                    let _ = unsafe { RegCloseKey(key) };
                }
                Err(e) => m.error = Some(failed("SetupDiOpenDevRegKey", &e)),
            }
        }
        out.push(m);
    }
    // SAFETY: the set came from SetupDiGetClassDevsW.
    let _ = unsafe { SetupDiDestroyDeviceInfoList(set) };
    Ok(out)
}

/// A device's container id. The property is only read.
fn container(dev: u32) -> Result<String, String> {
    let failed = |r: CONFIGRET| format!("CM_Get_DevNode_PropertyW(ContainerId): {:#x}", r.0);
    let mut ty = DEVPROPTYPE::default();
    let mut buf = [0u8; 16];
    let mut size = buf.len() as u32;
    // SAFETY: `buf` has room for `size` bytes; a container id is a 16-byte GUID.
    let r = unsafe {
        CM_Get_DevNode_PropertyW(
            dev,
            &DEVPKEY_Device_ContainerId,
            &mut ty,
            Some(buf.as_mut_ptr()),
            &mut size,
            0,
        )
    };
    if r != CR_SUCCESS {
        return Err(failed(r));
    }
    if ty != DEVPROP_TYPE_GUID {
        return Err(format!("the container id has property type {:#x}", ty.0));
    }
    buf.get(..size as usize)
        .and_then(guid_text)
        .ok_or_else(|| format!("a container id of {size} bytes"))
}

/// The display adapters and their drivers.
fn adapter_drivers() -> Result<Vec<DriverFacts>, String> {
    let mut out = vec![];
    // SAFETY: lists present display adapters; the list is destroyed below.
    let set = unsafe {
        SetupDiGetClassDevsW(
            Some(&GUID_DEVCLASS_DISPLAY),
            PCWSTR::null(),
            None,
            DIGCF_PRESENT,
        )
    }
    .map_err(|e| failed("SetupDiGetClassDevs(display)", &e))?;
    for i in 0.. {
        let mut data = SP_DEVINFO_DATA {
            cbSize: size_of::<SP_DEVINFO_DATA>() as u32,
            ..SP_DEVINFO_DATA::default()
        };
        // SAFETY: valid set and out-structure; fails past the end.
        if unsafe { SetupDiEnumDeviceInfo(set, i, &mut data) }.is_err() {
            break;
        }
        let mut id = [0u16; 512];
        // SAFETY: `id` has room for 512 characters.
        if unsafe { SetupDiGetDeviceInstanceIdW(set, &data, Some(&mut id), None) }.is_err() {
            continue;
        }
        out.push(driver_of(set, &data, text(&id)));
    }
    // SAFETY: the set came from SetupDiGetClassDevsW.
    let _ = unsafe { SetupDiDestroyDeviceInfoList(set) };
    Ok(out)
}

/// The driver of one device of a set.
fn driver_of(set: HDEVINFO, data: &SP_DEVINFO_DATA, instance_id: String) -> DriverFacts {
    let mut d = DriverFacts {
        instance_id,
        service: service(set, data),
        ..DriverFacts::default()
    };
    // SAFETY: opens the device's driver (software) key read-only; closed below.
    if let Ok(key) =
        unsafe { SetupDiOpenDevRegKey(set, data, DICS_FLAG_GLOBAL.0, 0, DIREG_DRV, KEY_READ.0) }
    {
        d.version = key_string(key, w!("DriverVersion"));
        d.provider = key_string(key, w!("ProviderName"));
        d.date = key_string(key, w!("DriverDate"));
        // SAFETY: the key came from SetupDiOpenDevRegKey.
        let _ = unsafe { RegCloseKey(key) };
    }
    d
}

/// The driver of the device with this instance id, whatever its class. The device is only opened
/// for reading.
fn device_driver(id: &str) -> Result<DriverFacts, String> {
    let wide: Vec<u16> = id.encode_utf16().chain([0]).collect();
    // SAFETY: an empty set; destroyed below.
    let set = unsafe { SetupDiCreateDeviceInfoList(None, None) }
        .map_err(|e| failed("SetupDiCreateDeviceInfoList", &e))?;
    let mut data = SP_DEVINFO_DATA {
        cbSize: size_of::<SP_DEVINFO_DATA>() as u32,
        ..SP_DEVINFO_DATA::default()
    };
    // SAFETY: a valid set, a NUL-terminated id and a sized out-structure.
    let r = unsafe { SetupDiOpenDeviceInfoW(set, PCWSTR(wide.as_ptr()), None, 0, Some(&mut data)) }
        .map(|()| driver_of(set, &data, id.to_string()))
        .map_err(|e| failed("SetupDiOpenDeviceInfo(adapter)", &e));
    // SAFETY: the set came from SetupDiCreateDeviceInfoList.
    let _ = unsafe { SetupDiDestroyDeviceInfoList(set) };
    r
}

/// The device's kernel driver service (`SPDRP_SERVICE`).
fn service(set: HDEVINFO, data: &SP_DEVINFO_DATA) -> Option<String> {
    let mut buf = [0u16; 256];
    // SAFETY: `buf` holds its own size in bytes; a NUL-terminated string comes back.
    let r = unsafe {
        SetupDiGetDeviceRegistryPropertyW(
            set,
            data,
            SPDRP_SERVICE,
            None,
            Some(std::slice::from_raw_parts_mut(
                buf.as_mut_ptr().cast::<u8>(),
                size_of_val(&buf),
            )),
            None,
        )
    };
    r.is_ok().then(|| text(&buf)).filter(|s| !s.is_empty())
}

/// A string value of an open key.
fn key_string(key: HKEY, name: PCWSTR) -> Option<String> {
    let mut buf = [0u16; 256];
    let mut len = size_of_val(&buf) as u32;
    // SAFETY: `buf` holds `len` bytes; a NUL-terminated string comes back.
    let r = unsafe {
        RegGetValueW(
            key,
            PCWSTR::null(),
            name,
            RRF_RT_REG_SZ,
            None,
            Some(buf.as_mut_ptr().cast()),
            Some(&mut len),
        )
    };
    r.is_ok().then(|| text(&buf)).filter(|s| !s.is_empty())
}

fn reg_binary(key: HKEY, name: PCWSTR) -> Result<Vec<u8>, String> {
    let mut len = 0u32;
    // SAFETY: size query.
    let r = unsafe { RegQueryValueExW(key, name, None, None, None, Some(&mut len)) };
    if r.is_err() {
        return Err(format!("RegQueryValueEx(EDID): {}", r.0));
    }
    let mut buf = vec![0u8; len as usize];
    // SAFETY: `buf` holds `len` bytes.
    let r = unsafe {
        RegQueryValueExW(
            key,
            name,
            None,
            None,
            Some(buf.as_mut_ptr()),
            Some(&mut len),
        )
    };
    if r.is_err() {
        return Err(format!("RegQueryValueEx(EDID): {}", r.0));
    }
    buf.truncate(len as usize);
    Ok(buf)
}

// ----- the system ------------------------------------------------------------------------------

fn reg_string(name: PCWSTR) -> Option<String> {
    let mut buf = [0u16; 256];
    let mut len = size_of_val(&buf) as u32;
    // SAFETY: `buf` holds `len` bytes; a NUL-terminated string comes back.
    let r = unsafe {
        RegGetValueW(
            HKEY_LOCAL_MACHINE,
            w!(r"SOFTWARE\Microsoft\Windows NT\CurrentVersion"),
            name,
            RRF_RT_REG_SZ,
            None,
            Some(buf.as_mut_ptr().cast()),
            Some(&mut len),
        )
    };
    r.is_ok().then(|| text(&buf))
}

/// The Windows version.
pub(crate) fn os() -> Option<OsFacts> {
    Some(OsFacts {
        build: reg_string(w!("CurrentBuildNumber"))?,
        display_version: reg_string(w!("DisplayVersion")),
    })
}

/// Whether this process runs in an AppContainer.
pub(crate) fn app_container() -> Option<bool> {
    let mut token = HANDLE::default();
    // SAFETY: the pseudo-handle of this process; the token is closed below.
    unsafe { OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY, &mut token) }.ok()?;
    let (mut value, mut ret) = (0u32, 0u32);
    // SAFETY: `value` holds the 4-byte answer.
    let r = unsafe {
        GetTokenInformation(
            token,
            TokenIsAppContainer,
            Some((&mut value as *mut u32).cast()),
            4,
            &mut ret,
        )
    };
    // SAFETY: the token came from OpenProcessToken.
    let _ = unsafe { CloseHandle(token) };
    r.ok().map(|()| value != 0)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_live_read_finishes_and_is_consistent() {
        let f = read();
        assert!(f.os.is_some(), "{:?}", f.errors);
        assert!(f.app_container.is_some());
        assert_eq!(f.displays().len(), f.paths.len());
        for p in &f.paths {
            assert!(
                p.source_name
                    .as_ref()
                    .is_none_or(|n| n.starts_with(r"\\.\"))
            );
        }
        for m in &f.monitors {
            assert!(m.edid_hex.is_some() || m.error.is_some());
        }
        // Read twice: nothing was changed by reading.
        assert_eq!(read().paths, f.paths);
    }
}
