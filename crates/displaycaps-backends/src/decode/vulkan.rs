// SPDX-License-Identifier: LGPL-2.1-or-later
//! Vulkan Video, through the system's Vulkan loader (`libvulkan.so.1`) loaded at run time.
//!
//! One instance with no layers and no extensions; per physical device its properties (name,
//! driver, render node via `VK_EXT_physical_device_drm`), whether a queue family decodes video,
//! the decode extensions it offers, and `vkGetPhysicalDeviceVideoCapabilitiesKHR` for each codec
//! profile this library knows. No logical device is created, no memory is allocated and nothing
//! is submitted. The loader stays loaded for the process's lifetime (drivers may register
//! process-wide state).
//!
//! VP9 (`VK_KHR_video_decode_vp9`, Vulkan 1.4.317) is newer than the ash release used, so its two
//! structures are declared here.
//!
//! Known limits: the Vulkan loader and some drivers print to stderr on their own (a missing
//! driver, Mesa's lavapipe "not a conformant implementation" warning); only libva's messages can
//! be routed away. Creating an instance and enumerating devices resumes a runtime-suspended GPU
//! (a hybrid laptop's sleeping dGPU), as any Vulkan application does; results are kept, so that
//! happens once per process.
#![allow(unsafe_code)]

use std::ffi::{CStr, c_void};
use std::sync::OnceLock;

use ash::vk;
use displaycaps_model::UnknownReason;

use super::facts::{Read, VkDevice, VkProfile, VulkanFacts};

const EXT_DRM: &CStr = c"VK_EXT_physical_device_drm";
const EXT_DRIVER_PROPS: &CStr = c"VK_KHR_driver_properties";
const EXT_QUEUE: &CStr = c"VK_KHR_video_queue";
const EXT_DECODE: &CStr = c"VK_KHR_video_decode_queue";
const EXT_H264: &CStr = c"VK_KHR_video_decode_h264";
const EXT_H265: &CStr = c"VK_KHR_video_decode_h265";
const EXT_AV1: &CStr = c"VK_KHR_video_decode_av1";
const EXT_VP9: &CStr = c"VK_KHR_video_decode_vp9";

const VP9_CAPABILITIES: vk::StructureType = vk::StructureType::from_raw(1_000_514_001);
const VP9_PROFILE_INFO: vk::StructureType = vk::StructureType::from_raw(1_000_514_003);
const OP_DECODE_VP9: vk::VideoCodecOperationFlagsKHR =
    vk::VideoCodecOperationFlagsKHR::from_raw(0b1000);

#[repr(C)]
struct Vp9ProfileInfo {
    s_type: vk::StructureType,
    p_next: *const c_void,
    std_profile: i32,
}

#[repr(C)]
struct Vp9Capabilities {
    s_type: vk::StructureType,
    p_next: *mut c_void,
    max_level: i32,
}

/// The loader, loaded on first use and kept.
fn entry() -> Result<&'static ash::Entry, String> {
    static ENTRY: OnceLock<Result<ash::Entry, String>> = OnceLock::new();
    ENTRY
        // SAFETY: loading the Vulkan loader runs its constructors only.
        .get_or_init(|| unsafe { ash::Entry::load() }.map_err(|e| e.to_string()))
        .as_ref()
        .map_err(Clone::clone)
}

fn version(v: u32) -> String {
    format!(
        "{}.{}.{}",
        vk::api_version_major(v),
        vk::api_version_minor(v),
        vk::api_version_patch(v)
    )
}

/// Reads every physical device.
pub(crate) fn read() -> Read<VulkanFacts> {
    let entry = match entry() {
        Ok(e) => e,
        Err(e) => {
            return Read::err(UnknownReason::LibraryMissing, format!("Vulkan loader: {e}"));
        }
    };
    // SAFETY: (this block) standard instance creation and queries with valid create infos; the
    // instance is destroyed before returning and no handle outlives it.
    unsafe {
        let loader = match entry.try_enumerate_instance_version() {
            Ok(v) => v.unwrap_or(vk::API_VERSION_1_0),
            Err(e) => return Read::err(UnknownReason::ReadError, format!("Vulkan loader: {e}")),
        };
        if loader < vk::API_VERSION_1_1 {
            return Read::err(
                UnknownReason::NotExposed,
                format!(
                    "the Vulkan loader offers {} (video needs 1.1 or later)",
                    version(loader)
                ),
            );
        }
        let instance_api = loader.min(vk::API_VERSION_1_3);
        let app = vk::ApplicationInfo::default()
            .application_name(c"displaycaps")
            .api_version(instance_api);
        let info = vk::InstanceCreateInfo::default().application_info(&app);
        let instance = match entry.create_instance(&info, None) {
            Ok(i) => i,
            Err(e) => {
                let reason = if e == vk::Result::ERROR_INCOMPATIBLE_DRIVER {
                    UnknownReason::LibraryMissing
                } else {
                    UnknownReason::ReadError
                };
                return Read::err(reason, format!("vkCreateInstance: {e}"));
            }
        };
        let out = match instance.enumerate_physical_devices() {
            Ok(devs) => {
                let video = ash::khr::video_queue::Instance::new(entry, &instance);
                Read::Ok(VulkanFacts {
                    api_version: version(loader),
                    devices: devs
                        .into_iter()
                        .map(|d| device(&instance, &video, d, instance_api))
                        .collect(),
                })
            }
            Err(e) => Read::err(
                UnknownReason::ReadError,
                format!("vkEnumeratePhysicalDevices: {e}"),
            ),
        };
        instance.destroy_instance(None);
        out
    }
}

/// # Safety
/// `pd` belongs to `instance`, which is live.
unsafe fn device(
    instance: &ash::Instance,
    video: &ash::khr::video_queue::Instance,
    pd: vk::PhysicalDevice,
    instance_api: u32,
) -> VkDevice {
    // SAFETY: (this block) queries on a valid physical device; structures in a pNext chain are
    // only chained when the device offers them (core 1.2 or the extension).
    unsafe {
        let exts: Vec<String> = instance
            .enumerate_device_extension_properties(pd)
            .unwrap_or_default()
            .iter()
            .filter_map(|e| e.extension_name_as_c_str().ok())
            .map(|c| c.to_string_lossy().into_owned())
            .collect();
        let has = |c: &CStr| exts.iter().any(|e| e.as_bytes() == c.to_bytes());
        let base = instance.get_physical_device_properties(pd);
        let mut drv = vk::PhysicalDeviceDriverProperties::default();
        let mut drm = vk::PhysicalDeviceDrmPropertiesEXT::default();
        // Core 1.2 needs both the device and the instance at 1.2; otherwise the extension.
        let with_driver =
            base.api_version.min(instance_api) >= vk::API_VERSION_1_2 || has(EXT_DRIVER_PROPS);
        let with_drm = has(EXT_DRM);
        {
            let mut p2 = vk::PhysicalDeviceProperties2::default();
            if with_driver {
                p2 = p2.push_next(&mut drv);
            }
            if with_drm {
                p2 = p2.push_next(&mut drm);
            }
            instance.get_physical_device_properties2(pd, &mut p2);
        }
        let s = |r: Result<&CStr, _>| r.ok().map(|c: &CStr| c.to_string_lossy().into_owned());
        let decode_queue = instance
            .get_physical_device_queue_family_properties(pd)
            .iter()
            .any(|q| q.queue_flags.contains(vk::QueueFlags::VIDEO_DECODE_KHR));
        let mut d = VkDevice {
            name: s(base.device_name_as_c_str()).unwrap_or_default(),
            kind: match base.device_type {
                vk::PhysicalDeviceType::CPU => "cpu",
                vk::PhysicalDeviceType::DISCRETE_GPU => "discrete",
                vk::PhysicalDeviceType::INTEGRATED_GPU => "integrated",
                vk::PhysicalDeviceType::VIRTUAL_GPU => "virtual",
                _ => "other",
            }
            .into(),
            vendor_id: base.vendor_id,
            device_id: base.device_id,
            api_version: version(base.api_version),
            driver_name: if with_driver {
                s(drv.driver_name_as_c_str())
            } else {
                None
            },
            driver_info: if with_driver {
                s(drv.driver_info_as_c_str()).filter(|i| !i.is_empty())
            } else {
                None
            },
            render: (with_drm && drm.has_render != 0).then(|| {
                (
                    u32::try_from(drm.render_major).unwrap_or(0),
                    u32::try_from(drm.render_minor).unwrap_or(0),
                )
            }),
            decode_queue,
            decode_ops: (decode_queue && has(EXT_QUEUE)).then(|| decode_ops(instance, pd)),
            extensions: [EXT_QUEUE, EXT_DECODE, EXT_H264, EXT_H265, EXT_AV1, EXT_VP9]
                .iter()
                .filter(|e| has(e))
                .map(|e| e.to_string_lossy().into_owned())
                .collect(),
            profiles: vec![],
        };
        if !(decode_queue && has(EXT_QUEUE) && has(EXT_DECODE)) {
            return d;
        }
        for c in CANDIDATES {
            let ext = match c.codec {
                "h264" => EXT_H264,
                "h265" => EXT_H265,
                "av1" => EXT_AV1,
                _ => EXT_VP9,
            };
            if !has(ext) {
                continue;
            }
            if let Some((w, h)) = capability(video, pd, c) {
                d.profiles.push(VkProfile {
                    codec: c.codec.into(),
                    profile: c.profile.into(),
                    chroma: c.chroma.into(),
                    bit_depth: c.depth,
                    max_width: w,
                    max_height: h,
                });
            }
        }
        d
    }
}

/// The codec operations of the queue families that decode.
///
/// # Safety
/// `pd` is a live physical device that offers `VK_KHR_video_queue`.
unsafe fn decode_ops(instance: &ash::Instance, pd: vk::PhysicalDevice) -> u32 {
    // SAFETY: the arrays are sized by the first call and each element's chain lives across the
    // second.
    unsafe {
        let n = instance.get_physical_device_queue_family_properties2_len(pd);
        let mut video = vec![vk::QueueFamilyVideoPropertiesKHR::default(); n];
        let mut props: Vec<vk::QueueFamilyProperties2> = video
            .iter_mut()
            .map(|v| vk::QueueFamilyProperties2::default().push_next(v))
            .collect();
        instance.get_physical_device_queue_family_properties2(pd, &mut props);
        let flags: Vec<vk::QueueFlags> = props
            .iter()
            .map(|p| p.queue_family_properties.queue_flags)
            .collect();
        drop(props);
        flags
            .iter()
            .zip(&video)
            .filter(|(f, _)| f.contains(vk::QueueFlags::VIDEO_DECODE_KHR))
            .fold(0, |acc, (_, v)| acc | v.video_codec_operations.as_raw())
    }
}

/// One profile to ask about.
pub(crate) struct Candidate {
    pub codec: &'static str,
    pub profile: &'static str,
    /// The codec's own profile number (H.264 profile_idc, H.265 general_profile_idc, AV1
    /// seq_profile, VP9 profile).
    pub idc: i32,
    pub chroma: &'static str,
    pub depth: u8,
}

const fn cand(
    codec: &'static str,
    profile: &'static str,
    idc: i32,
    chroma: &'static str,
    depth: u8,
) -> Candidate {
    Candidate {
        codec,
        profile,
        idc,
        chroma,
        depth,
    }
}

/// The profiles asked about: the ones players use, by codec.
pub(crate) const CANDIDATES: &[Candidate] = &[
    cand("h264", "Baseline", 66, "420", 8),
    cand("h264", "Main", 77, "420", 8),
    cand("h264", "High", 100, "420", 8),
    cand("h265", "Main", 1, "420", 8),
    cand("h265", "Main10", 2, "420", 10),
    cand("h265", "FormatRangeExtensions", 4, "420", 12),
    cand("h265", "FormatRangeExtensions", 4, "422", 10),
    cand("h265", "FormatRangeExtensions", 4, "444", 8),
    cand("h265", "FormatRangeExtensions", 4, "444", 10),
    cand("av1", "Main", 0, "420", 8),
    cand("av1", "Main", 0, "420", 10),
    cand("av1", "High", 1, "444", 8),
    cand("av1", "High", 1, "444", 10),
    cand("vp9", "Profile0", 0, "420", 8),
    cand("vp9", "Profile1", 1, "444", 8),
    cand("vp9", "Profile2", 2, "420", 10),
    cand("vp9", "Profile2", 2, "420", 12),
    cand("vp9", "Profile3", 3, "444", 10),
];

fn depth_flag(d: u8) -> vk::VideoComponentBitDepthFlagsKHR {
    match d {
        8 => vk::VideoComponentBitDepthFlagsKHR::TYPE_8,
        10 => vk::VideoComponentBitDepthFlagsKHR::TYPE_10,
        _ => vk::VideoComponentBitDepthFlagsKHR::TYPE_12,
    }
}

fn chroma_flag(c: &str) -> vk::VideoChromaSubsamplingFlagsKHR {
    match c {
        "420" => vk::VideoChromaSubsamplingFlagsKHR::TYPE_420,
        "422" => vk::VideoChromaSubsamplingFlagsKHR::TYPE_422,
        "444" => vk::VideoChromaSubsamplingFlagsKHR::TYPE_444,
        _ => vk::VideoChromaSubsamplingFlagsKHR::MONOCHROME,
    }
}

/// The largest coded size for `c`, or `None` when the device doesn't decode it.
///
/// # Safety
/// `pd` is a live physical device that offers `VK_KHR_video_queue` and the codec's extension.
unsafe fn capability(
    video: &ash::khr::video_queue::Instance,
    pd: vk::PhysicalDevice,
    c: &Candidate,
) -> Option<(u32, u32)> {
    let mut h264 = vk::VideoDecodeH264ProfileInfoKHR::default()
        .std_profile_idc(c.idc as vk::native::StdVideoH264ProfileIdc)
        .picture_layout(vk::VideoDecodeH264PictureLayoutFlagsKHR::PROGRESSIVE);
    let mut h265 = vk::VideoDecodeH265ProfileInfoKHR::default()
        .std_profile_idc(c.idc as vk::native::StdVideoH265ProfileIdc);
    let mut av1 = vk::VideoDecodeAV1ProfileInfoKHR::default()
        .std_profile(c.idc as vk::native::StdVideoAV1Profile);
    let vp9 = Vp9ProfileInfo {
        s_type: VP9_PROFILE_INFO,
        p_next: std::ptr::null(),
        std_profile: c.idc,
    };
    let mut h264c = vk::VideoDecodeH264CapabilitiesKHR::default();
    let mut h265c = vk::VideoDecodeH265CapabilitiesKHR::default();
    let mut av1c = vk::VideoDecodeAV1CapabilitiesKHR::default();
    let mut vp9c = Vp9Capabilities {
        s_type: VP9_CAPABILITIES,
        p_next: std::ptr::null_mut(),
        max_level: 0,
    };
    let mut profile = vk::VideoProfileInfoKHR::default()
        .chroma_subsampling(chroma_flag(c.chroma))
        .luma_bit_depth(depth_flag(c.depth))
        .chroma_bit_depth(depth_flag(c.depth));
    let mut dec = vk::VideoDecodeCapabilitiesKHR::default();
    // Chain decode caps → codec caps by hand: ash's builders only chain its own structs.
    let codec_caps: *mut c_void = match c.codec {
        "h264" => {
            profile = profile
                .video_codec_operation(vk::VideoCodecOperationFlagsKHR::DECODE_H264)
                .push_next(&mut h264);
            (&mut h264c as *mut vk::VideoDecodeH264CapabilitiesKHR).cast()
        }
        "h265" => {
            profile = profile
                .video_codec_operation(vk::VideoCodecOperationFlagsKHR::DECODE_H265)
                .push_next(&mut h265);
            (&mut h265c as *mut vk::VideoDecodeH265CapabilitiesKHR).cast()
        }
        "av1" => {
            profile = profile
                .video_codec_operation(vk::VideoCodecOperationFlagsKHR::DECODE_AV1)
                .push_next(&mut av1);
            (&mut av1c as *mut vk::VideoDecodeAV1CapabilitiesKHR).cast()
        }
        _ => {
            profile = profile.video_codec_operation(OP_DECODE_VP9);
            profile.p_next = (&vp9 as *const Vp9ProfileInfo).cast();
            (&mut vp9c as *mut Vp9Capabilities).cast()
        }
    };
    dec.p_next = codec_caps;
    let mut caps = vk::VideoCapabilitiesKHR {
        p_next: (&mut dec as *mut vk::VideoDecodeCapabilitiesKHR).cast(),
        ..Default::default()
    };
    // SAFETY: every structure in both chains lives until after the call; the codec structures
    // match the codec operation, as the specification requires.
    let r =
        unsafe { (video.fp().get_physical_device_video_capabilities_khr)(pd, &profile, &mut caps) };
    (r == vk::Result::SUCCESS && !dec.flags.is_empty())
        .then_some((caps.max_coded_extent.width, caps.max_coded_extent.height))
}
