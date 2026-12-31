// SPDX-License-Identifier: LGPL-2.1-or-later
//! Direct3D 11 video (DXVA) on Windows: which decoder profiles each adapter's driver lists. Part of
//! the opt-in decode check, never read otherwise.
//!
//! A Direct3D 11 device is created on each hardware adapter, which loads its driver and wakes a
//! sleeping GPU, and is only asked questions: no decoder, texture or swap chain is created and
//! nothing is decoded or shown.

#![allow(unsafe_code)]

use displaycaps_model::UnknownReason;
use windows::Win32::Foundation::HMODULE;
use windows::Win32::Graphics::Direct3D::D3D_DRIVER_TYPE_UNKNOWN;
use windows::Win32::Graphics::Direct3D11::*;
use windows::Win32::Graphics::Dxgi::Common::*;
use windows::Win32::Graphics::Dxgi::{
    CreateDXGIFactory1, DXGI_ADAPTER_DESC1, DXGI_ADAPTER_FLAG_SOFTWARE, IDXGIAdapter1,
    IDXGIFactory1,
};
use windows::core::{GUID, Interface};

use super::facts::{D3dDevice, D3dProfile, Read};

/// The profiles [`super::d3d_profile`] knows, with their GUIDs.
const PROFILES: &[(&GUID, &str)] = &[
    (&D3D11_DECODER_PROFILE_MPEG2_VLD, "MPEG2_VLD"),
    // `D3D12_VIDEO_DECODE_PROFILE_MPEG1_AND_MPEG2`, the DXVA2 mode MPEG2and1_VLD.
    (
        &GUID::from_u128(0x86695f12_340e_4f04_9fd3_9253dd327460),
        "MPEG2AND1_VLD",
    ),
    (&D3D11_DECODER_PROFILE_H264_VLD_NOFGT, "H264_VLD_NOFGT"),
    (&D3D11_DECODER_PROFILE_H264_VLD_FGT, "H264_VLD_FGT"),
    (&D3D11_DECODER_PROFILE_VC1_VLD, "VC1_VLD"),
    (&D3D11_DECODER_PROFILE_VC1_D2010, "VC1_D2010"),
    (&D3D11_DECODER_PROFILE_HEVC_VLD_MAIN, "HEVC_VLD_MAIN"),
    (&D3D11_DECODER_PROFILE_HEVC_VLD_MAIN10, "HEVC_VLD_MAIN10"),
    (&D3D11_DECODER_PROFILE_VP8_VLD, "VP8_VLD"),
    (&D3D11_DECODER_PROFILE_VP9_VLD_PROFILE0, "VP9_VLD_PROFILE0"),
    (
        &D3D11_DECODER_PROFILE_VP9_VLD_10BIT_PROFILE2,
        "VP9_VLD_10BIT_PROFILE2",
    ),
    (&D3D11_DECODER_PROFILE_AV1_VLD_PROFILE0, "AV1_VLD_PROFILE0"),
    (&D3D11_DECODER_PROFILE_AV1_VLD_PROFILE1, "AV1_VLD_PROFILE1"),
    (&D3D11_DECODER_PROFILE_AV1_VLD_PROFILE2, "AV1_VLD_PROFILE2"),
];

const FORMATS: &[(DXGI_FORMAT, &str)] = &[
    (DXGI_FORMAT_NV12, "NV12"),
    (DXGI_FORMAT_P010, "P010"),
    (DXGI_FORMAT_P016, "P016"),
    (DXGI_FORMAT_YUY2, "YUY2"),
    (DXGI_FORMAT_Y210, "Y210"),
    (DXGI_FORMAT_Y216, "Y216"),
    (DXGI_FORMAT_AYUV, "AYUV"),
    (DXGI_FORMAT_Y410, "Y410"),
    (DXGI_FORMAT_Y416, "Y416"),
];

/// Sizes to ask about, largest first. Direct3D 11 has no question for the largest size, only
/// whether one works.
const SIZES: &[(u32, u32)] = &[
    (16384, 16384),
    (8192, 8192),
    (8192, 4352),
    (8192, 4320),
    (7680, 4320),
    (4096, 4096),
    (4096, 2304),
    (4096, 2160),
    (3840, 2160),
    (2560, 1440),
    (2048, 2048),
    (1920, 1088),
    (1920, 1080),
    (1280, 720),
    (720, 576),
];

fn failed(what: &str, e: &windows::core::Error) -> String {
    format!("{what}: {:#010x}", e.code().0)
}

/// The hardware adapters, with what DXGI says of each.
fn adapters() -> Result<Vec<(IDXGIAdapter1, DXGI_ADAPTER_DESC1)>, String> {
    // SAFETY: creates a factory object; no device.
    let factory: IDXGIFactory1 =
        unsafe { CreateDXGIFactory1() }.map_err(|e| failed("CreateDXGIFactory1", &e))?;
    let mut out = vec![];
    for i in 0.. {
        // SAFETY: a valid factory; past the end it answers with an error.
        let Ok(a) = (unsafe { factory.EnumAdapters1(i) }) else {
            break;
        };
        // SAFETY: a valid adapter.
        if let Ok(d) = unsafe { a.GetDesc1() }
            && d.Flags & DXGI_ADAPTER_FLAG_SOFTWARE.0 as u32 == 0
        {
            out.push((a, d));
        }
    }
    Ok(out)
}

/// What changes when a GPU or its driver does: each adapter's id, which Windows renews with the
/// driver. For the kept result.
pub(super) fn stamp() -> Vec<(String, u64)> {
    adapters()
        .unwrap_or_default()
        .iter()
        .map(|(_, d)| {
            let l = d.AdapterLuid;
            (
                format!("luid {:x}:{:x}", l.HighPart, l.LowPart),
                u64::from(d.DeviceId),
            )
        })
        .collect()
}

/// Asks every hardware adapter.
pub(super) fn read() -> Read<Vec<D3dDevice>> {
    let list = match adapters() {
        Ok(l) => l,
        Err(e) => return Read::err(UnknownReason::ReadError, e),
    };
    Read::Ok(
        list.iter()
            .map(|(a, d)| {
                let n = d
                    .Description
                    .iter()
                    .position(|c| *c == 0)
                    .unwrap_or(d.Description.len());
                D3dDevice {
                    name: String::from_utf16_lossy(&d.Description[..n]),
                    vendor_id: d.VendorId,
                    device_id: d.DeviceId,
                    result: profiles(a),
                }
            })
            .collect(),
    )
}

fn profiles(adapter: &IDXGIAdapter1) -> Read<Vec<D3dProfile>> {
    let mut device: Option<ID3D11Device> = None;
    // SAFETY: a valid adapter (so the driver type is "unknown") and out-pointer; no window, no
    // swap chain, no immediate context asked for.
    let r = unsafe {
        D3D11CreateDevice(
            adapter,
            D3D_DRIVER_TYPE_UNKNOWN,
            HMODULE::default(),
            D3D11_CREATE_DEVICE_FLAG(0),
            None,
            D3D11_SDK_VERSION,
            Some(&mut device),
            None,
            None,
        )
    };
    if let Err(e) = r {
        return Read::err(UnknownReason::ReadError, failed("D3D11CreateDevice", &e));
    }
    let Some(video) = device.and_then(|d| d.cast::<ID3D11VideoDevice>().ok()) else {
        // A driver without video support, such as Windows' Basic Display: nothing to list.
        return Read::Ok(vec![]);
    };
    // SAFETY: a valid device.
    let n = unsafe { video.GetVideoDecoderProfileCount() };
    let mut out = vec![];
    for i in 0..n {
        // SAFETY: an index below the count.
        let Ok(guid) = (unsafe { video.GetVideoDecoderProfile(i) }) else {
            continue;
        };
        out.push(profile(&video, &guid));
    }
    Read::Ok(out)
}

fn profile(video: &ID3D11VideoDevice, guid: &GUID) -> D3dProfile {
    let Some((_, name)) = PROFILES.iter().find(|(g, _)| *g == guid) else {
        return D3dProfile {
            profile: "other".into(),
            ..D3dProfile::default()
        };
    };
    let offered: Vec<_> = FORMATS
        .iter()
        .filter(|(f, _)| {
            // SAFETY: a profile the device listed.
            unsafe { video.CheckVideoDecoderFormat(guid, *f) }.is_ok_and(|b| b.as_bool())
        })
        .collect();
    let largest = SIZES.iter().find(|(w, h)| {
        offered.iter().any(|(f, _)| {
            let desc = D3D11_VIDEO_DECODER_DESC {
                Guid: *guid,
                SampleWidth: *w,
                SampleHeight: *h,
                OutputFormat: *f,
            };
            // SAFETY: a valid description; only counts configurations.
            unsafe { video.GetVideoDecoderConfigCount(&desc) }.is_ok_and(|n| n > 0)
        })
    });
    D3dProfile {
        profile: (*name).to_string(),
        formats: offered.iter().map(|(_, n)| (*n).to_string()).collect(),
        max_width: largest.map(|s| s.0),
        max_height: largest.map(|s| s.1),
    }
}
