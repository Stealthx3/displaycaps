// SPDX-License-Identifier: LGPL-2.1-or-later
//! What the decode check found, as plain data: the live readers fill these, captures save them
//! (`commands/displaycaps-decode.json`) and fixtures replay them. Nothing here identifies a person
//! or a machine: device and driver names, PCI ids and profile lists only.
#![allow(missing_docs)]

use displaycaps_model::UnknownReason;
use serde::{Deserialize, Serialize};

pub use crate::compositor::facts::Read;

/// Everything one decode check read.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct DecodeFacts {
    /// The GPUs' render nodes, from `/sys/class/drm`.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub gpus: Vec<RenderNode>,
    /// VA-API, one entry per render node; an error when libva itself can't be loaded.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub vaapi: Option<Read<Vec<VaDevice>>>,
    /// Vulkan Video; an error when the Vulkan loader can't be loaded or makes no instance.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub vulkan: Option<Read<VulkanFacts>>,
    /// Direct3D 11 video on Windows, one entry per hardware adapter; absent elsewhere.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub d3d11: Option<Read<Vec<D3dDevice>>>,
    /// Where the process's drivers come from.
    #[serde(default)]
    pub drivers: DriverEnv,
}

/// One render node.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct RenderNode {
    /// `renderD128`.
    pub node: String,
    /// The card of the same device, `card1`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub card: Option<String>,
    /// The kernel driver, `amdgpu`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub kernel_driver: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pci_vendor: Option<u16>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pci_device: Option<u16>,
    /// The node's device number (`major`, `minor`), to match Vulkan devices.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub dev: Option<(u32, u32)>,
    /// Whether this process can open `/dev/dri/<node>` (a sandbox without `--device=dri` or the
    /// `opengl` plug can't).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub accessible: Option<bool>,
}

/// VA-API on one render node.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct VaDevice {
    pub node: String,
    /// The driver libva would load (`LIBVA_DRIVER_NAME` or the kernel driver's default).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub driver: Option<String>,
    pub result: Read<VaInfo>,
}

/// What an initialised VA display reported.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct VaInfo {
    /// `1.22`.
    pub version: String,
    /// `vaQueryVendorString`.
    pub vendor: String,
    /// Profiles with a decode (VLD) entry point.
    pub profiles: Vec<VaProfile>,
}

/// One VA-API decode profile.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct VaProfile {
    /// The profile without its prefix: `HEVCMain10` for `VAProfileHEVCMain10`.
    pub profile: String,
    /// Render-target formats without their prefix: `YUV420_10` for `VA_RT_FORMAT_YUV420_10`.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub rt_formats: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max_width: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max_height: Option<u32>,
}

/// Direct3D 11 video on one adapter.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct D3dDevice {
    /// The adapter's name, as DXGI gives it.
    pub name: String,
    pub vendor_id: u32,
    pub device_id: u32,
    pub result: Read<Vec<D3dProfile>>,
}

/// One decoder profile the driver lists.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct D3dProfile {
    /// Microsoft's name without `D3D11_DECODER_PROFILE_` (`HEVC_VLD_MAIN10`), or `other` for a
    /// GUID without one here (a GPU maker's own, or newer than this library). Never the GUID: a
    /// capture masks those.
    pub profile: String,
    /// Output formats without `DXGI_FORMAT_` (`NV12`, `P010`).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub formats: Vec<String>,
    /// The largest of a list of common sizes the driver has a decoder configuration for.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max_width: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max_height: Option<u32>,
}

/// The Vulkan instance's view.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct VulkanFacts {
    /// The loader's instance version, `1.4.309`.
    pub api_version: String,
    pub devices: Vec<VkDevice>,
}

/// One Vulkan physical device.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct VkDevice {
    pub name: String,
    /// `cpu`, `discrete`, `integrated`, `virtual` or `other`.
    pub kind: String,
    pub vendor_id: u32,
    pub device_id: u32,
    pub api_version: String,
    /// `VkPhysicalDeviceDriverProperties::driverName` (`radv`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub driver_name: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub driver_info: Option<String>,
    /// The render node's device number, from `VK_EXT_physical_device_drm`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub render: Option<(u32, u32)>,
    /// Whether a queue family offers video decode.
    pub decode_queue: bool,
    /// The codec operations the decode queue families list
    /// (`VkQueueFamilyVideoPropertiesKHR::videoCodecOperations`, raw bits: H.264 `0x1`, H.265
    /// `0x2`, AV1 `0x4`, VP9 `0x8`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub decode_ops: Option<u32>,
    /// Decode extensions the device offers (`VK_KHR_video_decode_h265`).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub extensions: Vec<String>,
    /// Profiles whose capabilities query succeeded.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub profiles: Vec<VkProfile>,
}

/// One Vulkan Video decode profile.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct VkProfile {
    /// `h264`, `h265`, `av1` or `vp9`.
    pub codec: String,
    /// The codec's profile: `High`, `Main10`, `Main`, `Profile2`.
    pub profile: String,
    /// `420`, `422`, `444` or `400`.
    pub chroma: String,
    pub bit_depth: u8,
    pub max_width: u32,
    pub max_height: u32,
}

/// Where the process's graphics drivers come from, and which VA-API drivers it can load.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct DriverEnv {
    /// `flatpak`, `snap`, or none (host drivers).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sandbox: Option<String>,
    /// Flatpak GL extensions mounted in the runtime (`default`, `nvidia-570-86-16`).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub gl_extensions: Vec<String>,
    /// The directories libva searches.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub va_dirs: Vec<String>,
    /// The VA-API drivers found there (`radeonsi` for `radeonsi_drv_video.so`).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub va_drivers: Vec<String>,
    /// For a snap: whether the `gpu-2404` content is mounted.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub snap_gpu: Option<bool>,
    /// With an NVIDIA GPU (proprietary driver): whether `/dev/nvidiactl` exists here; its
    /// user-space drivers need it besides the render node.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub nvidia_ctl: Option<bool>,
}

impl DecodeFacts {
    /// Facts that say nothing could be read, for one reason.
    pub fn unreadable(reason: UnknownReason, detail: &str) -> Self {
        Self {
            vaapi: Some(Read::err(reason, detail)),
            vulkan: Some(Read::err(reason, detail)),
            ..Self::default()
        }
    }
}
