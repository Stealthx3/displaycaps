// SPDX-License-Identifier: LGPL-2.1-or-later
//! VA-API, loaded from the system at run time (`libva.so.2`, `libva-drm.so.2`) and never linked.
//!
//! Per render node: open it, `vaGetDisplayDRM`, `vaInitialize`, then for each profile with a
//! decode (VLD) entry point its render-target formats (`vaGetConfigAttributes`) and its largest
//! surface (`vaCreateConfig` + `vaQuerySurfaceAttributes`, as `vainfo -a` does; a config holds no
//! surfaces or GPU work), then `vaDestroyConfig` and `vaTerminate`. Render nodes can't set modes,
//! so nothing here touches the display. libva's messages are routed to a no-op callback instead
//! of stderr. The libraries stay loaded for the process's lifetime: unloading a library whose
//! driver may have registered process-wide state is not safe.
//!
//! This module and `vulkan` are the only places in the crate with `unsafe` code: calling C
//! through function pointers.
#![allow(unsafe_code)]

use std::ffi::{CStr, c_char, c_int, c_uint, c_void};
use std::os::fd::AsRawFd;
use std::sync::OnceLock;

use displaycaps_model::UnknownReason;

use super::facts::{Read, VaInfo, VaProfile};

type VaDisplay = *mut c_void;
type VaStatus = c_int;
type VaMessageCallback = Option<unsafe extern "C" fn(*mut c_void, *const c_char)>;

const VA_STATUS_SUCCESS: VaStatus = 0;
const VA_ENTRYPOINT_VLD: c_int = 1;
const VA_CONFIG_ATTRIB_RT_FORMAT: c_int = 0;
const VA_ATTRIB_NOT_SUPPORTED: c_uint = 0x8000_0000;
const VA_SURFACE_ATTRIB_MAX_WIDTH: c_int = 3;
const VA_SURFACE_ATTRIB_MAX_HEIGHT: c_int = 5;
const VA_GENERIC_VALUE_TYPE_INTEGER: c_int = 1;

#[repr(C)]
#[derive(Clone, Copy)]
struct VaConfigAttrib {
    kind: c_int,
    value: c_uint,
}

#[repr(C)]
#[derive(Clone, Copy)]
union VaGenericUnion {
    i: i32,
    f: f32,
    p: *mut c_void,
}

#[repr(C)]
#[derive(Clone, Copy)]
struct VaGenericValue {
    kind: c_int,
    value: VaGenericUnion,
}

#[repr(C)]
#[derive(Clone, Copy)]
struct VaSurfaceAttrib {
    kind: c_int,
    flags: c_uint,
    value: VaGenericValue,
}

/// The libva entry points this module calls.
struct Api {
    get_display_drm: unsafe extern "C" fn(c_int) -> VaDisplay,
    initialize: unsafe extern "C" fn(VaDisplay, *mut c_int, *mut c_int) -> VaStatus,
    terminate: unsafe extern "C" fn(VaDisplay) -> VaStatus,
    max_profiles: unsafe extern "C" fn(VaDisplay) -> c_int,
    max_entrypoints: unsafe extern "C" fn(VaDisplay) -> c_int,
    query_profiles: unsafe extern "C" fn(VaDisplay, *mut c_int, *mut c_int) -> VaStatus,
    query_entrypoints: unsafe extern "C" fn(VaDisplay, c_int, *mut c_int, *mut c_int) -> VaStatus,
    get_config_attributes:
        unsafe extern "C" fn(VaDisplay, c_int, c_int, *mut VaConfigAttrib, c_int) -> VaStatus,
    create_config: unsafe extern "C" fn(
        VaDisplay,
        c_int,
        c_int,
        *mut VaConfigAttrib,
        c_int,
        *mut c_uint,
    ) -> VaStatus,
    destroy_config: unsafe extern "C" fn(VaDisplay, c_uint) -> VaStatus,
    query_surface_attributes:
        unsafe extern "C" fn(VaDisplay, c_uint, *mut VaSurfaceAttrib, *mut c_uint) -> VaStatus,
    vendor: unsafe extern "C" fn(VaDisplay) -> *const c_char,
    set_error_callback:
        unsafe extern "C" fn(VaDisplay, VaMessageCallback, *mut c_void) -> VaMessageCallback,
    set_info_callback:
        unsafe extern "C" fn(VaDisplay, VaMessageCallback, *mut c_void) -> VaMessageCallback,
}

// SAFETY: `Api` holds plain function pointers into libraries that stay loaded; libva's entry
// points may be called from any thread.
unsafe impl Send for Api {}
unsafe impl Sync for Api {}

unsafe extern "C" fn quiet(_: *mut c_void, _: *const c_char) {}

fn load() -> Result<Api, String> {
    // SAFETY: loading libva runs its constructors, which only set up its own state. The libraries
    // are leaked: they stay loaded for the process's lifetime.
    let va: &'static libloading::Library = Box::leak(Box::new(
        unsafe { libloading::Library::new("libva.so.2") }.map_err(|e| e.to_string())?,
    ));
    // SAFETY: as above.
    let drm: &'static libloading::Library = Box::leak(Box::new(
        unsafe { libloading::Library::new("libva-drm.so.2") }.map_err(|e| e.to_string())?,
    ));
    macro_rules! sym {
        ($lib:expr, $name:literal) => {
            // SAFETY: the symbol's type matches its declaration in va.h / va_drm.h.
            *unsafe { $lib.get(concat!($name, "\0").as_bytes()) }
                .map_err(|e| format!("{}: {e}", $name))?
        };
    }
    Ok(Api {
        get_display_drm: sym!(drm, "vaGetDisplayDRM"),
        initialize: sym!(va, "vaInitialize"),
        terminate: sym!(va, "vaTerminate"),
        max_profiles: sym!(va, "vaMaxNumProfiles"),
        max_entrypoints: sym!(va, "vaMaxNumEntrypoints"),
        query_profiles: sym!(va, "vaQueryConfigProfiles"),
        query_entrypoints: sym!(va, "vaQueryConfigEntrypoints"),
        get_config_attributes: sym!(va, "vaGetConfigAttributes"),
        create_config: sym!(va, "vaCreateConfig"),
        destroy_config: sym!(va, "vaDestroyConfig"),
        query_surface_attributes: sym!(va, "vaQuerySurfaceAttributes"),
        vendor: sym!(va, "vaQueryVendorString"),
        set_error_callback: sym!(va, "vaSetErrorCallback"),
        set_info_callback: sym!(va, "vaSetInfoCallback"),
    })
}

/// libva, loaded on first use and kept.
fn api() -> Result<&'static Api, String> {
    static API: OnceLock<Result<Api, String>> = OnceLock::new();
    API.get_or_init(load).as_ref().map_err(Clone::clone)
}

/// Whether libva can be loaded; `Err` says why not.
pub(crate) fn available() -> Result<(), String> {
    api().map(|_| ())
}

/// Reads one render node (`/dev/dri/renderD128`).
pub(crate) fn read(path: &str) -> Read<VaInfo> {
    let api = match api() {
        Ok(a) => a,
        Err(e) => return Read::err(UnknownReason::LibraryMissing, format!("libva: {e}")),
    };
    let file = match std::fs::OpenOptions::new()
        .read(true)
        .write(true)
        .open(path)
    {
        Ok(f) => f,
        Err(e) => {
            let reason = match e.kind() {
                std::io::ErrorKind::PermissionDenied => {
                    crate::access::refused_reason(path, crate::access::Want::ReadWrite)
                }
                std::io::ErrorKind::NotFound => UnknownReason::NotExposed,
                _ => UnknownReason::ReadError,
            };
            let hint = if reason == UnknownReason::PermissionDenied {
                " (the account isn't in the render group)"
            } else {
                ""
            };
            return Read::err(reason, format!("{path}: {e}{hint}"));
        }
    };
    // SAFETY: the fd stays open until after vaTerminate (`file` lives to the end of this
    // function); every pointer passed below points at a live, correctly sized buffer.
    unsafe {
        let dpy = (api.get_display_drm)(file.as_raw_fd());
        if dpy.is_null() {
            return Read::err(
                UnknownReason::ReadError,
                "vaGetDisplayDRM returned no display",
            );
        }
        (api.set_error_callback)(dpy, Some(quiet), std::ptr::null_mut());
        (api.set_info_callback)(dpy, Some(quiet), std::ptr::null_mut());
        let (mut major, mut minor) = (0, 0);
        let st = (api.initialize)(dpy, &mut major, &mut minor);
        if st != VA_STATUS_SUCCESS {
            (api.terminate)(dpy);
            return Read::err(
                UnknownReason::ReadError,
                format!("vaInitialize failed with status {st:#x}"),
            );
        }
        let info = query(api, dpy, major, minor);
        (api.terminate)(dpy);
        Read::Ok(info)
    }
}

/// # Safety
/// `dpy` is an initialised display.
unsafe fn query(api: &Api, dpy: VaDisplay, major: c_int, minor: c_int) -> VaInfo {
    // SAFETY: (all calls in this function) `dpy` is initialised; buffers are sized as libva
    // documents: vaMaxNumProfiles / vaMaxNumEntrypoints entries, or the count a first call gave.
    unsafe {
        let vendor = {
            let p = (api.vendor)(dpy);
            if p.is_null() {
                String::new()
            } else {
                CStr::from_ptr(p).to_string_lossy().into_owned()
            }
        };
        let mut info = VaInfo {
            version: format!("{major}.{minor}"),
            vendor,
            profiles: vec![],
        };
        let maxp = (api.max_profiles)(dpy).max(0) as usize;
        let mut profiles = vec![0 as c_int; maxp];
        let mut np: c_int = 0;
        if (api.query_profiles)(dpy, profiles.as_mut_ptr(), &mut np) != VA_STATUS_SUCCESS {
            return info;
        }
        profiles.truncate((np.max(0) as usize).min(maxp));
        let maxe = (api.max_entrypoints)(dpy).max(0) as usize;
        for p in profiles {
            let Some(name) = profile_name(p) else {
                continue;
            };
            let mut eps = vec![0 as c_int; maxe];
            let mut ne: c_int = 0;
            if (api.query_entrypoints)(dpy, p, eps.as_mut_ptr(), &mut ne) != VA_STATUS_SUCCESS {
                continue;
            }
            eps.truncate((ne.max(0) as usize).min(maxe));
            if !eps.contains(&VA_ENTRYPOINT_VLD) {
                continue;
            }
            let mut out = VaProfile {
                profile: name.to_string(),
                ..VaProfile::default()
            };
            let mut attr = VaConfigAttrib {
                kind: VA_CONFIG_ATTRIB_RT_FORMAT,
                value: 0,
            };
            if (api.get_config_attributes)(dpy, p, VA_ENTRYPOINT_VLD, &mut attr, 1)
                == VA_STATUS_SUCCESS
                && attr.value != VA_ATTRIB_NOT_SUPPORTED
            {
                out.rt_formats = rt_formats(attr.value);
            }
            let mut cfg: c_uint = 0;
            if (api.create_config)(dpy, p, VA_ENTRYPOINT_VLD, std::ptr::null_mut(), 0, &mut cfg)
                == VA_STATUS_SUCCESS
            {
                let mut n: c_uint = 0;
                if (api.query_surface_attributes)(dpy, cfg, std::ptr::null_mut(), &mut n)
                    == VA_STATUS_SUCCESS
                    && n > 0
                    && n < 4096
                {
                    let empty = VaSurfaceAttrib {
                        kind: 0,
                        flags: 0,
                        value: VaGenericValue {
                            kind: 0,
                            value: VaGenericUnion { i: 0 },
                        },
                    };
                    let mut list = vec![empty; n as usize];
                    if (api.query_surface_attributes)(dpy, cfg, list.as_mut_ptr(), &mut n)
                        == VA_STATUS_SUCCESS
                    {
                        for a in list.iter().take(n as usize) {
                            if a.value.kind != VA_GENERIC_VALUE_TYPE_INTEGER {
                                continue;
                            }
                            let v = u32::try_from(a.value.value.i).ok();
                            match a.kind {
                                VA_SURFACE_ATTRIB_MAX_WIDTH => out.max_width = v,
                                VA_SURFACE_ATTRIB_MAX_HEIGHT => out.max_height = v,
                                _ => {}
                            }
                        }
                    }
                }
                (api.destroy_config)(dpy, cfg);
            }
            info.profiles.push(out);
        }
        info
    }
}

/// `VAProfile` values (va.h) and their names without the `VAProfile` prefix. Image and still
/// profiles (JPEG) are left out.
pub(crate) fn profile_name(p: c_int) -> Option<&'static str> {
    Some(match p {
        0 => "MPEG2Simple",
        1 => "MPEG2Main",
        2 => "MPEG4Simple",
        3 => "MPEG4AdvancedSimple",
        4 => "MPEG4Main",
        6 => "H264Main",
        7 => "H264High",
        8 => "VC1Simple",
        9 => "VC1Main",
        10 => "VC1Advanced",
        11 => "H263Baseline",
        13 => "H264ConstrainedBaseline",
        14 => "VP8Version0_3",
        15 => "H264MultiviewHigh",
        16 => "H264StereoHigh",
        17 => "HEVCMain",
        18 => "HEVCMain10",
        19 => "VP9Profile0",
        20 => "VP9Profile1",
        21 => "VP9Profile2",
        22 => "VP9Profile3",
        23 => "HEVCMain12",
        24 => "HEVCMain422_10",
        25 => "HEVCMain422_12",
        26 => "HEVCMain444",
        27 => "HEVCMain444_10",
        28 => "HEVCMain444_12",
        29 => "HEVCSccMain",
        30 => "HEVCSccMain10",
        31 => "HEVCSccMain444",
        32 => "AV1Profile0",
        33 => "AV1Profile1",
        34 => "HEVCSccMain444_10",
        36 => "H264High10",
        37 => "VVCMain10",
        38 => "VVCMultilayerMain10",
        _ => return None,
    })
}

/// `VA_RT_FORMAT_*` bits and their names without the prefix.
const RT_FORMATS: &[(u32, &str)] = &[
    (0x1, "YUV420"),
    (0x2, "YUV422"),
    (0x4, "YUV444"),
    (0x8, "YUV411"),
    (0x10, "YUV400"),
    (0x100, "YUV420_10"),
    (0x200, "YUV422_10"),
    (0x400, "YUV444_10"),
    (0x1000, "YUV420_12"),
    (0x2000, "YUV422_12"),
    (0x4000, "YUV444_12"),
    (0x10000, "RGB16"),
    (0x20000, "RGB32"),
    (0x100000, "RGBP"),
    (0x200000, "RGB32_10"),
    (0x8000_0000, "PROTECTED"),
];

pub(crate) fn rt_formats(bits: u32) -> Vec<String> {
    RT_FORMATS
        .iter()
        .filter(|(b, _)| bits & b != 0)
        .map(|(_, n)| n.to_string())
        .collect()
}
