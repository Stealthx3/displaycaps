// SPDX-License-Identifier: LGPL-2.1-or-later
//! The decode layer (opt-in): which video profiles the hardware decoders reachable from this
//! process offer, through VA-API and Vulkan Video, and on Windows through Direct3D 11 (DXVA) and
//! Vulkan Video.
//!
//! It runs only when the application asks ([`crate::ProbeOptions::with_decode_check`]) and the
//! decode layer is in scope; otherwise the layer is `unknown` with reason `not_requested`. Then:
//! - the GPUs' render nodes are listed from `/sys/class/drm` (driver, PCI ids, device number);
//! - libva and the Vulkan loader are loaded from the system at that moment, never before and
//!   never linked ([`vaapi`], [`vulkan`]); a missing library makes that API `unknown` with
//!   `library_missing`;
//! - where the process's drivers come from is noted: the host, a Flatpak runtime and its GL
//!   extensions, or a snap and its `gpu-2404` content; and which VA-API drivers libva can find.
//!
//! Each endpoint's decode layer lists every decoder (any GPU's decoder can feed any output, after
//! a copy when it's another GPU) and the union of their profiles. A GPU whose user-space driver
//! is missing from a sandbox runtime gets a [`DriverGap`]: the host has the decoder, the app
//! can't reach it. Results are kept for the process while the GPUs and the driver files stay the
//! same, so a watch doesn't re-initialise drivers on every change. A fixture replays the facts a
//! capture saved (`commands/displaycaps-decode.json`).

#[cfg(windows)]
mod d3d11;
pub mod facts;
#[cfg(target_os = "linux")]
mod vaapi;
mod vulkan;

use std::sync::{Mutex, mpsc};
use std::time::{Duration, UNIX_EPOCH};

use displaycaps_model::{
    Availability, ColorFormat, DecodeApi, DecodeDetail, DecodeDevice, DecodeProfile, DriverGap,
    DriverOrigin, Endpoint, FieldGroup, GraphicsDriverSource, LayerCapabilities, LayerDetail,
    LayerKind, ProbeScope, Provenance, Source, UnknownReason, Value, VideoCodec,
};

use crate::environment::{self, Env};
use crate::root::SystemRoot;
#[cfg(not(windows))]
use facts::VaDevice;
use facts::{D3dProfile, DecodeFacts, DriverEnv, Read, RenderNode, VaInfo, VkDevice};

/// The captured command name that holds a fixture's decode facts.
pub const CAPTURED: &str = "displaycaps-decode";

/// What the decode backend produced.
// One per probe, so its size doesn't matter.
#[allow(clippy::large_enum_variant)]
pub(crate) enum DecRead {
    /// Facts (each API may still have failed).
    Facts(DecodeFacts),
    /// Nothing was read.
    Unreadable(UnknownReason, String),
}

/// How the backend gets its facts.
pub(crate) enum Access {
    /// Facts already known (a fixture) or a reason none will be.
    Done(DecRead),
    /// Read live, with what was found in sysfs and the environment.
    Live(LivePlan),
}

/// The live read's inputs.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct LivePlan {
    gpus: Vec<RenderNode>,
    drivers: DriverEnv,
    /// `LIBVA_DRIVER_NAME`, which overrides libva's choice.
    va_override: Option<String>,
    /// Modification times of the VA-API drivers and Vulkan ICD files, and the loader's
    /// environment, so a driver install or upgrade starts a new read.
    stamp: Vec<(String, u64)>,
}

/// Plans the read. `requested` is the application's opt-in.
pub(crate) fn access(root: &SystemRoot, env: &Env, requested: bool) -> Access {
    if !requested {
        return Access::Done(DecRead::Unreadable(
            UnknownReason::NotRequested,
            "the application has not asked for the decode check".into(),
        ));
    }
    match root {
        SystemRoot::Fixture(_) => Access::Done(match root.captured_command(CAPTURED) {
            Some((_, Some(bytes))) => match serde_json::from_slice::<DecodeFacts>(&bytes) {
                Ok(f) => DecRead::Facts(f),
                Err(e) => DecRead::Unreadable(UnknownReason::ParseError, e.to_string()),
            },
            _ => DecRead::Unreadable(
                UnknownReason::NotExposed,
                "the capture has no decode facts".into(),
            ),
        }),
        SystemRoot::Live => {
            let gpus = render_nodes(root);
            let mut drivers = driver_env(root, env);
            if gpus
                .iter()
                .any(|g| matches!(g.kernel_driver.as_deref(), Some("nvidia" | "nvidia-drm")))
            {
                // Existence only: opening nvidiactl talks to the driver. (Not through `root`, which
                // refuses every /dev path.)
                drivers.nvidia_ctl = Some(std::path::Path::new("/dev/nvidiactl").exists());
            }
            Access::Live(LivePlan {
                stamp: stamp(&drivers),
                gpus,
                drivers,
                // libva reads the process environment, whatever the app gave the probe.
                va_override: proc_env("LIBVA_DRIVER_NAME"),
            })
        }
    }
}

/// Whether this process can open a render node, on the live system. `SystemRoot` refuses every
/// `/dev` path (its readers never open device nodes), so this asks the OS directly; opening a
/// render node can't set modes, and the decode check opens it anyway.
fn node_openable(root: &SystemRoot, path: &str) -> Option<bool> {
    match root {
        SystemRoot::Live => Some(std::fs::File::open(path).is_ok()),
        SystemRoot::Fixture(_) => None,
    }
}

/// A variable from the process environment, which libva and the Vulkan loader read (not the
/// environment the application gave the probe).
fn proc_env(key: &str) -> Option<String> {
    std::env::var(key).ok().filter(|v| !v.is_empty())
}

/// The modification times of the driver files and the loader's environment (live only).
fn stamp(d: &DriverEnv) -> Vec<(String, u64)> {
    let mtime = |p: &std::path::Path| {
        std::fs::metadata(p)
            .and_then(|m| m.modified())
            .ok()
            .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
            .map_or(0, |d| d.as_secs())
    };
    let mut out = vec![];
    for dir in &d.va_dirs {
        for n in &d.va_drivers {
            let p = std::path::Path::new(dir).join(format!("{n}_drv_video.so"));
            if p.exists() {
                out.push((p.display().to_string(), mtime(&p)));
            }
        }
    }
    for dir in [
        "/usr/share/vulkan/icd.d",
        "/etc/vulkan/icd.d",
        "/usr/local/share/vulkan/icd.d",
    ] {
        if let Ok(rd) = std::fs::read_dir(dir) {
            for e in rd.flatten() {
                out.push((e.path().display().to_string(), mtime(&e.path())));
            }
        }
    }
    for k in ["VK_DRIVER_FILES", "VK_ICD_FILENAMES", "VK_ADD_DRIVER_FILES"] {
        if let Some(v) = proc_env(k) {
            out.push((format!("${k}={v}"), 0));
        }
    }
    #[cfg(windows)]
    out.extend(d3d11::stamp());
    out.sort();
    out
}

/// The GPUs' render nodes from `/sys/class/drm`.
fn render_nodes(root: &SystemRoot) -> Vec<RenderNode> {
    let Ok(entries) = root.read_dir("/sys/class/drm") else {
        return vec![];
    };
    let device_of = |n: &str| root.read_link(&format!("/sys/class/drm/{n}/device")).ok();
    let cards: Vec<(String, String)> = entries
        .iter()
        .filter(|e| e.name.starts_with("card") && !e.name.contains('-'))
        .filter_map(|e| device_of(&e.name).map(|d| (e.name.clone(), d)))
        .collect();
    let hex = |p: String| {
        root.read_string(&p)
            .ok()
            .and_then(|s| u16::from_str_radix(s.trim().trim_start_matches("0x"), 16).ok())
    };
    let mut out: Vec<RenderNode> = entries
        .iter()
        .filter(|e| e.name.starts_with("renderD"))
        .map(|e| {
            let n = &e.name;
            let dev = device_of(n);
            RenderNode {
                node: n.clone(),
                card: dev
                    .as_ref()
                    .and_then(|d| cards.iter().find(|(_, cd)| cd == d))
                    .map(|(c, _)| c.clone()),
                kernel_driver: root
                    .read_link(&format!("/sys/class/drm/{n}/device/driver"))
                    .ok()
                    .and_then(|l| l.rsplit('/').next().map(String::from)),
                pci_vendor: hex(format!("/sys/class/drm/{n}/device/vendor")),
                pci_device: hex(format!("/sys/class/drm/{n}/device/device")),
                dev: root
                    .read_string(&format!("/sys/class/drm/{n}/dev"))
                    .ok()
                    .and_then(|s| {
                        let (a, b) = s.trim().split_once(':')?;
                        Some((a.parse().ok()?, b.parse().ok()?))
                    }),
                accessible: node_openable(root, &format!("/dev/dri/{n}")),
            }
        })
        .collect();
    out.sort_by(|a, b| a.node.cmp(&b.node));
    out
}

/// The multiarch directory libraries live in, e.g. `x86_64-linux-gnu`.
fn triplet() -> &'static str {
    match std::env::consts::ARCH {
        "x86_64" => "x86_64-linux-gnu",
        "aarch64" => "aarch64-linux-gnu",
        "arm" => "arm-linux-gnueabihf",
        "riscv64" => "riscv64-linux-gnu",
        "powerpc64" => "powerpc64le-linux-gnu",
        _ => "x86_64-linux-gnu",
    }
}

/// Where the process's drivers come from and which VA-API drivers libva can find.
fn driver_env(root: &SystemRoot, env: &Env) -> DriverEnv {
    let t = triplet();
    let mut d = DriverEnv::default();
    if root.exists("/.flatpak-info") {
        d.sandbox = Some("flatpak".into());
        let gl = format!("/usr/lib/{t}/GL");
        if let Ok(es) = root.read_dir(&gl) {
            d.gl_extensions = es
                .iter()
                .map(|e| e.name.clone())
                .filter(|n| n != "lib" && !n.starts_with('.'))
                .collect();
            d.gl_extensions.sort();
        }
    } else if environment::in_snap(root, env) {
        d.sandbox = Some("snap".into());
        d.snap_gpu = proc_env("SNAP").map(|s| {
            root.read_dir(&format!("{s}/gpu-2404"))
                .is_ok_and(|e| !e.is_empty())
        });
    }
    let mut dirs: Vec<String> = match proc_env("LIBVA_DRIVERS_PATH") {
        Some(p) => p
            .split(':')
            .filter(|s| !s.is_empty())
            .map(String::from)
            .collect(),
        None => {
            let mut v = vec![
                format!("/usr/lib/{t}/dri"),
                "/usr/lib64/dri".into(),
                "/usr/lib/dri".into(),
            ];
            for x in &d.gl_extensions {
                v.push(format!("/usr/lib/{t}/GL/{x}/lib/dri"));
            }
            v
        }
    };
    dirs.dedup();
    for dir in dirs {
        let Ok(es) = root.read_dir(&dir) else {
            continue;
        };
        for e in es {
            if let Some(n) = e.name.strip_suffix("_drv_video.so")
                && !d.va_drivers.iter().any(|x| x == n)
            {
                d.va_drivers.push(n.to_string());
            }
        }
        d.va_dirs.push(dir);
    }
    d.va_drivers.sort();
    d
}

/// The VA-API drivers libva tries for a kernel driver, in order (libva's own table).
#[cfg_attr(not(target_os = "linux"), allow(dead_code))]
fn va_drivers_for(kernel: &str) -> &'static [&'static str] {
    match kernel {
        "amdgpu" => &["radeonsi"],
        "radeon" => &["r600", "radeonsi"],
        "i915" => &["iHD", "i965"],
        "xe" => &["iHD"],
        "nouveau" => &["nouveau"],
        "nvidia" | "nvidia-drm" => &["nvidia"],
        "virtio_gpu" | "virtio-pci" => &["virtio_gpu"],
        _ => &[],
    }
}

/// The Vulkan driver a GPU's kernel driver goes with, for messages.
fn vk_driver_for(kernel: &str) -> Option<&'static str> {
    Some(match kernel {
        "amdgpu" => "radv",
        "i915" | "xe" => "anv",
        "nouveau" => "nvk",
        "nvidia" | "nvidia-drm" => "nvidia",
        _ => return None,
    })
}

/// Kernel drivers of GPUs that have a hardware video decoder (every GPU these drivers run on
/// since about 2012 has one), so a missing user-space driver means a decoder out of reach.
fn has_decoder(kernel: &str) -> bool {
    matches!(
        kernel,
        "amdgpu" | "radeon" | "i915" | "xe" | "nouveau" | "nvidia" | "nvidia-drm"
    )
}

/// Results kept for the process: the plan they were read under and the facts.
static CACHE: Mutex<Option<(LivePlan, DecodeFacts)>> = Mutex::new(None);

/// The read in progress, if any: its plan and everyone waiting for it. A probe whose deadline
/// passes leaves the read running; later probes for the same plan wait on it instead of starting
/// another (a driver that never returns holds one thread, not one per probe).
type Waiters = Vec<mpsc::Sender<DecRead>>;
static PENDING: Mutex<Option<(LivePlan, Waiters)>> = Mutex::new(None);

fn cached(plan: &LivePlan) -> Option<DecodeFacts> {
    let c = CACHE.lock().ok()?;
    let (p, f) = c.as_ref()?;
    (p == plan).then(|| f.clone())
}

/// Reads on a helper thread (or joins the read in progress); the backend task polls the channel.
pub(crate) fn start_live(plan: LivePlan) -> mpsc::Receiver<DecRead> {
    let (tx, rx) = mpsc::channel();
    if let Some(f) = cached(&plan) {
        let _ = tx.send(DecRead::Facts(f));
        return rx;
    }
    let Ok(mut pending) = PENDING.lock() else {
        let _ = tx.send(DecRead::Unreadable(
            UnknownReason::ReadError,
            "the decode reader's state is poisoned".into(),
        ));
        return rx;
    };
    match &mut *pending {
        Some((p, waiters)) if *p == plan => {
            waiters.push(tx);
            return rx;
        }
        Some(_) => {
            // Another plan is being read (the GPUs or drivers changed meanwhile): read this one
            // on its own, without sharing.
            drop(pending);
            spawn_read(plan, false, tx);
            return rx;
        }
        None => *pending = Some((plan.clone(), vec![])),
    }
    drop(pending);
    spawn_read(plan, true, tx);
    rx
}

/// `shared`: this read is the pending one, whose waiters get its result too.
fn spawn_read(plan: LivePlan, shared: bool, tx: mpsc::Sender<DecRead>) {
    let fail = tx.clone();
    let spawned = std::thread::Builder::new()
        .name("displaycaps-decode".into())
        .spawn(move || {
            let f = read_live(&plan);
            let mut all = vec![tx];
            if shared
                && let Ok(mut p) = PENDING.lock()
                && let Some((_, waiters)) = p.take()
            {
                all.extend(waiters);
            }
            for t in all {
                let _ = t.send(DecRead::Facts(f.clone()));
            }
        });
    if spawned.is_err() {
        if shared && let Ok(mut p) = PENDING.lock() {
            *p = None;
        }
        let _ = fail.send(DecRead::Unreadable(
            UnknownReason::ReadError,
            "could not start the decode reader".into(),
        ));
    }
}

/// Whether a result may be kept: failures that a permission change or a slow driver could undo
/// are read again next time.
fn keep(f: &DecodeFacts) -> bool {
    let passing =
        |r: UnknownReason| !matches!(r, UnknownReason::NotGranted | UnknownReason::Timeout);
    let va = match &f.vaapi {
        Some(Read::Err { reason, .. }) => passing(*reason),
        Some(Read::Ok(v)) => v.iter().all(|d| match &d.result {
            Read::Err { reason, .. } => passing(*reason),
            Read::Ok(_) => true,
        }),
        None => true,
    };
    let vk = !matches!(&f.vulkan, Some(Read::Err { reason, .. }) if !passing(*reason));
    va && vk
}

/// Reads VA-API on every render node and Vulkan, or returns the kept result for the same plan.
pub(crate) fn read_live(plan: &LivePlan) -> DecodeFacts {
    if let Some(f) = cached(plan) {
        return f;
    }
    let mut f = DecodeFacts {
        gpus: plan.gpus.clone(),
        drivers: plan.drivers.clone(),
        ..DecodeFacts::default()
    };
    #[cfg(windows)]
    {
        f.d3d11 = Some(d3d11::read());
    }
    #[cfg(not(windows))]
    {
        f.vaapi = Some(va_devices(plan));
    }
    f.vulkan = Some(vulkan::read());
    if keep(&f)
        && let Ok(mut c) = CACHE.lock()
    {
        *c = Some((plan.clone(), f.clone()));
    }
    f
}

/// VA-API on every render node.
#[cfg(target_os = "linux")]
fn va_devices(plan: &LivePlan) -> Read<Vec<VaDevice>> {
    match vaapi::available() {
        Err(e) => Read::err(UnknownReason::LibraryMissing, format!("libva: {e}")),
        Ok(()) => Read::Ok(plan.gpus.iter().map(|g| va_device(plan, g)).collect()),
    }
}

/// VA-API is Linux's.
#[cfg(not(any(target_os = "linux", windows)))]
fn va_devices(_: &LivePlan) -> Read<Vec<VaDevice>> {
    Read::err(UnknownReason::NotExposed, "VA-API exists on Linux only")
}

/// VA-API on one render node: libva decides; the directory listing only explains a failure.
#[cfg(target_os = "linux")]
fn va_device(plan: &LivePlan, g: &RenderNode) -> VaDevice {
    let driver = plan.va_override.clone().or_else(|| {
        let c = va_drivers_for(g.kernel_driver.as_deref().unwrap_or(""));
        c.iter()
            .find(|d| plan.drivers.va_drivers.iter().any(|x| x == *d))
            .or(c.first())
            .map(|s| s.to_string())
    });
    let path = format!("/dev/dri/{}", g.node);
    let result = if g.accessible == Some(false) {
        Read::err(
            UnknownReason::NotGranted,
            format!("{path} can't be opened (a sandbox needs --device=dri or the opengl plug)"),
        )
    } else {
        match vaapi::read(&path) {
            Read::Err { reason, detail } => {
                let listed = !plan.drivers.va_dirs.is_empty();
                let absent = driver
                    .as_ref()
                    .is_some_and(|d| !plan.drivers.va_drivers.iter().any(|x| x == d));
                if reason == UnknownReason::ReadError && listed && absent {
                    Read::err(
                        UnknownReason::LibraryMissing,
                        format!(
                            "no VA-API driver {} in {} ({detail})",
                            driver.as_deref().unwrap_or("?"),
                            plan.drivers.va_dirs.join(", ")
                        ),
                    )
                } else {
                    Read::Err { reason, detail }
                }
            }
            ok => ok,
        }
    };
    VaDevice {
        node: g.node.clone(),
        driver,
        result,
    }
}

/// The live facts, for `displaycaps decode-facts` and captures. Uses the process environment.
pub fn live_facts() -> DecodeFacts {
    match access(&SystemRoot::Live, &Env::Process, true) {
        Access::Live(p) => read_live(&p),
        Access::Done(DecRead::Facts(f)) => f,
        Access::Done(DecRead::Unreadable(r, d)) => DecodeFacts::unreadable(r, &d),
    }
}

// ----- the model ----------------------------------------------------------------------------

fn prov(source: Source, now: u64) -> Provenance {
    Provenance {
        layer: LayerKind::Decode,
        source,
        read_at_ms: now,
    }
}

/// The codec and profile name of a VA-API profile (`HEVCMain10` → HEVC, `Main10`).
fn va_codec(p: &str) -> Option<(VideoCodec, &str)> {
    [
        ("MPEG2", VideoCodec::Mpeg2),
        ("H264", VideoCodec::H264),
        ("HEVC", VideoCodec::Hevc),
        ("VP8", VideoCodec::Vp8),
        ("VP9", VideoCodec::Vp9),
        ("AV1", VideoCodec::Av1),
        ("VVC", VideoCodec::Vvc),
        ("VC1", VideoCodec::Vc1),
    ]
    .into_iter()
    .find_map(|(pre, c)| p.strip_prefix(pre).map(|rest| (c, rest)))
}

fn chroma_of(s: &str) -> Option<ColorFormat> {
    match s {
        "420" => Some(ColorFormat::Ycbcr420),
        "422" => Some(ColorFormat::Ycbcr422),
        "444" => Some(ColorFormat::Ycbcr444),
        _ => None,
    }
}

fn push_unique<T: PartialEq>(v: &mut Vec<T>, x: T) {
    if !v.contains(&x) {
        v.push(x);
    }
}

fn va_profiles(info: &VaInfo) -> Vec<DecodeProfile> {
    info.profiles
        .iter()
        .filter_map(|p| {
            let (codec, name) = va_codec(&p.profile)?;
            let mut d = DecodeProfile {
                api: DecodeApi::VaApi,
                codec,
                profile: name.to_string(),
                bit_depths: vec![],
                chroma: vec![],
                max_width: p.max_width,
                max_height: p.max_height,
            };
            for f in &p.rt_formats {
                let Some(rest) = f.strip_prefix("YUV") else {
                    continue;
                };
                let (sub, depth) = match rest.split_once('_') {
                    Some((s, d)) => (s, d.parse().unwrap_or(8)),
                    None => (rest, 8),
                };
                push_unique(&mut d.bit_depths, depth);
                if let Some(c) = chroma_of(sub) {
                    push_unique(&mut d.chroma, c);
                }
            }
            d.bit_depths.sort_unstable();
            Some(d)
        })
        .collect()
}

/// What a Direct3D 11 decoder profile decodes: the codec, its profiles by the names VA-API uses,
/// and the depths and chroma formats they allow. The H.264 modes take constrained baseline, main
/// and high streams.
type D3dMeaning = (
    VideoCodec,
    &'static [&'static str],
    &'static [u8],
    &'static [ColorFormat],
);

fn d3d_profile(name: &str) -> Option<D3dMeaning> {
    use ColorFormat::{Ycbcr420 as C420, Ycbcr422 as C422, Ycbcr444 as C444};
    use VideoCodec as V;
    Some(match name {
        "MPEG2_VLD" | "MPEG2AND1_VLD" => (V::Mpeg2, &["Simple", "Main"], &[8], &[C420]),
        "H264_VLD_NOFGT" | "H264_VLD_FGT" => (
            V::H264,
            &["ConstrainedBaseline", "Main", "High"],
            &[8],
            &[C420],
        ),
        "VC1_VLD" | "VC1_D2010" => (V::Vc1, &["Simple", "Main", "Advanced"], &[8], &[C420]),
        "HEVC_VLD_MAIN" => (V::Hevc, &["Main"], &[8], &[C420]),
        "HEVC_VLD_MAIN10" => (V::Hevc, &["Main10"], &[8, 10], &[C420]),
        "VP8_VLD" => (V::Vp8, &["Version0_3"], &[8], &[C420]),
        "VP9_VLD_PROFILE0" => (V::Vp9, &["Profile0"], &[8], &[C420]),
        "VP9_VLD_10BIT_PROFILE2" => (V::Vp9, &["Profile2"], &[10], &[C420]),
        "AV1_VLD_PROFILE0" => (V::Av1, &["Profile0"], &[8, 10], &[C420]),
        "AV1_VLD_PROFILE1" => (V::Av1, &["Profile1"], &[8, 10], &[C420, C444]),
        "AV1_VLD_PROFILE2" => (V::Av1, &["Profile2"], &[8, 10, 12], &[C420, C422, C444]),
        _ => return None,
    })
}

/// Depth and chroma of a decoder output format.
fn d3d_format(name: &str) -> Option<(u8, ColorFormat)> {
    use ColorFormat::{Ycbcr420, Ycbcr422, Ycbcr444};
    Some(match name {
        "NV12" => (8, Ycbcr420),
        "P010" => (10, Ycbcr420),
        "P016" => (12, Ycbcr420),
        "YUY2" => (8, Ycbcr422),
        "Y210" => (10, Ycbcr422),
        "Y216" => (12, Ycbcr422),
        "AYUV" => (8, Ycbcr444),
        "Y410" => (10, Ycbcr444),
        "Y416" => (12, Ycbcr444),
        _ => return None,
    })
}

fn d3d_profiles(list: &[D3dProfile]) -> Vec<DecodeProfile> {
    let mut out: Vec<DecodeProfile> = vec![];
    for p in list {
        let Some((codec, names, depths, chromas)) = d3d_profile(&p.profile) else {
            continue;
        };
        let (mut bit_depths, mut chroma) = (vec![], vec![]);
        // A driver can offer a deeper output than the profile has: that isn't deeper decoding.
        for (d, c) in p.formats.iter().filter_map(|f| d3d_format(f)) {
            if depths.contains(&d) && chromas.contains(&c) {
                push_unique(&mut bit_depths, d);
                push_unique(&mut chroma, c);
            }
        }
        if bit_depths.is_empty() {
            continue;
        }
        bit_depths.sort_unstable();
        for name in names {
            // Two modes of one codec (with and without film grain) are one profile.
            if out.iter().any(|o| o.codec == codec && o.profile == *name) {
                continue;
            }
            out.push(DecodeProfile {
                api: DecodeApi::D3d11,
                codec,
                profile: (*name).to_string(),
                bit_depths: bit_depths.clone(),
                chroma: chroma.clone(),
                max_width: p.max_width,
                max_height: p.max_height,
            });
        }
    }
    out
}

fn vk_profiles(dev: &VkDevice) -> Vec<DecodeProfile> {
    let mut out: Vec<DecodeProfile> = vec![];
    for p in &dev.profiles {
        let codec = match p.codec.as_str() {
            "h264" => VideoCodec::H264,
            "h265" => VideoCodec::Hevc,
            "av1" => VideoCodec::Av1,
            "vp9" => VideoCodec::Vp9,
            _ => continue,
        };
        let i = match out
            .iter()
            .position(|d| d.codec == codec && d.profile == p.profile)
        {
            Some(i) => i,
            None => {
                out.push(DecodeProfile {
                    api: DecodeApi::VulkanVideo,
                    codec,
                    profile: p.profile.clone(),
                    bit_depths: vec![],
                    chroma: vec![],
                    max_width: None,
                    max_height: None,
                });
                out.len() - 1
            }
        };
        let d = &mut out[i];
        push_unique(&mut d.bit_depths, p.bit_depth);
        d.bit_depths.sort_unstable();
        if let Some(c) = chroma_of(&p.chroma) {
            push_unique(&mut d.chroma, c);
        }
        d.max_width = d.max_width.max(Some(p.max_width));
        d.max_height = d.max_height.max(Some(p.max_height));
    }
    out
}

fn origin(d: &DriverEnv) -> DriverOrigin {
    match d.sandbox.as_deref() {
        Some("flatpak") => DriverOrigin::FlatpakExtension,
        Some("snap") => DriverOrigin::SnapContent,
        _ => DriverOrigin::Host,
    }
}

/// Where the process's drivers come from, for the environment layer.
pub(crate) fn graphics_driver(read: &DecRead, now: u64) -> Option<Value<GraphicsDriverSource>> {
    let DecRead::Facts(f) = read else {
        return None;
    };
    // Windows: the driver layer names the driver.
    if f.d3d11.is_some() {
        return None;
    }
    let d = &f.drivers;
    let detail = match d.sandbox.as_deref() {
        Some("flatpak") if d.gl_extensions.is_empty() => Some("no GL extension mounted".into()),
        Some("flatpak") => Some(format!("GL extensions: {}", d.gl_extensions.join(", "))),
        Some("snap") => d.snap_gpu.map(|m| {
            if m {
                "gpu-2404 content mounted".into()
            } else {
                "gpu-2404 content not mounted".into()
            }
        }),
        _ => None,
    };
    Some(Value::measured(
        GraphicsDriverSource {
            origin: origin(d),
            detail,
        },
        prov(Source::derived("the process's driver directories"), now),
    ))
}

/// Every decoder the facts describe, without the per-endpoint `drives_endpoint`.
fn devices(f: &DecodeFacts, now: u64) -> Vec<DecodeDevice> {
    let sandboxed = f.drivers.sandbox.is_some();
    let gap = |g: &RenderNode, expected: &str, what: &str| -> Option<DriverGap> {
        let k = g.kernel_driver.as_deref()?;
        (sandboxed && has_decoder(k)).then(|| DriverGap {
            expected_driver: expected.to_string(),
            kernel_driver: k.to_string(),
            origin: origin(&f.drivers),
            detail: format!(
                "the {} runtime has no {what} {expected} for this GPU ({k}); the host's decoder \
                 is out of reach",
                f.drivers.sandbox.as_deref().unwrap_or("sandbox")
            ),
        })
    };
    let base = |api, g: &RenderNode| DecodeDevice {
        api,
        render_node: Some(g.node.clone()),
        card: g.card.clone(),
        kernel_driver: g.kernel_driver.clone(),
        name: None,
        driver: None,
        drives_endpoint: None,
        profiles: Value::unknown(UnknownReason::NotExposed, None),
        driver_gap: None,
    };
    // A Vulkan driver missing for a GPU is a runtime gap only when the GPU's device nodes are
    // reachable; otherwise it is a missing device permission.
    let blocked = |g: &RenderNode| -> Option<String> {
        if g.accessible == Some(false) {
            return Some(format!(
                "/dev/dri/{} can't be opened (a sandbox needs --device=dri or the opengl plug)",
                g.node
            ));
        }
        let nv = matches!(g.kernel_driver.as_deref(), Some("nvidia" | "nvidia-drm"));
        (nv && f.drivers.nvidia_ctl == Some(false))
            .then(|| "/dev/nvidiactl is not available to this process".to_string())
    };
    let mut out = vec![];
    // Direct3D 11 (Windows).
    if let Some(Read::Ok(devs)) = &f.d3d11 {
        for v in devs {
            // The adapter's name joins it to the endpoints it drives, unless two share it.
            let unique = devs.iter().filter(|o| o.name == v.name).count() == 1;
            out.push(DecodeDevice {
                api: DecodeApi::D3d11,
                render_node: None,
                card: unique.then(|| v.name.clone()),
                kernel_driver: None,
                name: Some(v.name.clone()),
                driver: None,
                drives_endpoint: None,
                profiles: match &v.result {
                    Read::Ok(p) => Value::measured(
                        d3d_profiles(p),
                        prov(
                            Source::api("Direct3D 11", "ID3D11VideoDevice::GetVideoDecoderProfile"),
                            now,
                        ),
                    ),
                    Read::Err { reason, detail } => Value::unknown(*reason, detail.clone()),
                },
                driver_gap: None,
            });
        }
    }
    // VA-API.
    match &f.vaapi {
        None => {}
        Some(Read::Err { reason, detail }) => {
            for g in &f.gpus {
                let mut d = base(DecodeApi::VaApi, g);
                d.profiles = Value::unknown(*reason, detail.clone());
                out.push(d);
            }
        }
        Some(Read::Ok(devs)) => {
            for g in &f.gpus {
                let mut d = base(DecodeApi::VaApi, g);
                let Some(v) = devs.iter().find(|v| v.node == g.node) else {
                    d.profiles = Value::unknown(UnknownReason::Timeout, "not reached".to_string());
                    out.push(d);
                    continue;
                };
                d.driver = v.driver.clone();
                match &v.result {
                    Read::Ok(info) => {
                        d.name = Some(info.vendor.clone()).filter(|s| !s.is_empty());
                        d.profiles = Value::measured(
                            va_profiles(info),
                            prov(Source::derived("VA-API (vaQueryConfigProfiles)"), now),
                        );
                    }
                    Read::Err { reason, detail } => {
                        d.profiles = Value::unknown(*reason, detail.clone());
                        if *reason == UnknownReason::LibraryMissing
                            && let Some(e) = &v.driver
                        {
                            d.driver_gap = gap(g, e, "VA-API driver");
                        }
                    }
                }
                out.push(d);
            }
        }
    }
    // Vulkan Video.
    match &f.vulkan {
        None => {}
        Some(Read::Err { reason, detail }) => {
            for g in &f.gpus {
                let mut d = base(DecodeApi::VulkanVideo, g);
                if let Some(why) = blocked(g) {
                    d.profiles = Value::unknown(UnknownReason::NotGranted, why);
                } else {
                    d.profiles = Value::unknown(*reason, detail.clone());
                    if *reason == UnknownReason::LibraryMissing
                        && let Some(e) = g.kernel_driver.as_deref().and_then(vk_driver_for)
                    {
                        d.driver_gap = gap(g, e, "Vulkan driver");
                    }
                }
                out.push(d);
            }
        }
        Some(Read::Ok(vkf)) => {
            let mut used = vec![false; vkf.devices.len()];
            for g in &f.gpus {
                // By render node, else by PCI ids (a driver without VK_EXT_physical_device_drm).
                let i = vkf
                    .devices
                    .iter()
                    .position(|v| v.render.is_some() && v.render == g.dev)
                    .or_else(|| {
                        vkf.devices.iter().enumerate().position(|(i, v)| {
                            !used[i]
                                && v.render.is_none()
                                && v.kind != "cpu"
                                && Some(v.vendor_id) == g.pci_vendor.map(u32::from)
                                && Some(v.device_id) == g.pci_device.map(u32::from)
                        })
                    });
                let mut d = base(DecodeApi::VulkanVideo, g);
                match i {
                    Some(i) => {
                        used[i] = true;
                        let v = &vkf.devices[i];
                        d.name = Some(v.name.clone());
                        d.driver = v.driver_name.clone();
                        d.profiles = Value::measured(
                            vk_profiles(v),
                            prov(
                                Source::derived(
                                    "Vulkan Video (vkGetPhysicalDeviceVideoCapabilitiesKHR)",
                                ),
                                now,
                            ),
                        );
                    }
                    None if let Some(why) = blocked(g) => {
                        d.profiles = Value::unknown(UnknownReason::NotGranted, why);
                    }
                    None => {
                        let e = g.kernel_driver.as_deref().and_then(vk_driver_for);
                        d.profiles = Value::unknown(
                            UnknownReason::LibraryMissing,
                            format!(
                                "no Vulkan driver{} for this GPU",
                                e.map(|e| format!(" ({e})")).unwrap_or_default()
                            ),
                        );
                        if let Some(e) = e {
                            d.driver_gap = gap(g, e, "Vulkan driver");
                        }
                    }
                }
                out.push(d);
            }
            // Further devices: a second driver for a GPU already listed (radv and amdvlk), filed
            // under that GPU; or a device with no render node in sysfs (a GPU the sandbox hides
            // from /sys). CPU implementations are left out.
            for (i, v) in vkf.devices.iter().enumerate() {
                if used[i] || v.kind == "cpu" {
                    continue;
                }
                let g = f.gpus.iter().find(|g| {
                    (v.render.is_some() && v.render == g.dev)
                        || (Some(v.vendor_id) == g.pci_vendor.map(u32::from)
                            && Some(v.device_id) == g.pci_device.map(u32::from))
                });
                out.push(DecodeDevice {
                    api: DecodeApi::VulkanVideo,
                    render_node: g.map(|g| g.node.clone()),
                    card: g.and_then(|g| g.card.clone()),
                    kernel_driver: g.and_then(|g| g.kernel_driver.clone()),
                    name: Some(v.name.clone()),
                    driver: v.driver_name.clone(),
                    drives_endpoint: None,
                    profiles: Value::measured(
                        vk_profiles(v),
                        prov(
                            Source::derived(
                                "Vulkan Video (vkGetPhysicalDeviceVideoCapabilitiesKHR)",
                            ),
                            now,
                        ),
                    ),
                    driver_gap: None,
                });
            }
        }
    }
    out
}

fn summarise(devs: &[DecodeDevice]) -> Availability {
    summarise_or(devs, UnknownReason::NotExposed, "no GPU render node")
}

/// [`summarise`], with the answer for no decoder at all.
fn summarise_or(devs: &[DecodeDevice], none: UnknownReason, why: &str) -> Availability {
    let known = devs.iter().filter(|d| d.profiles.known().is_some()).count();
    if devs.is_empty() {
        Availability::Unknown {
            reason: none,
            detail: Some(why.into()),
        }
    } else if known == devs.len() {
        Availability::Read
    } else if known > 0 {
        Availability::Partial
    } else {
        match &devs[0].profiles {
            Value::Unknown { reason, detail } => Availability::Unknown {
                reason: *reason,
                detail: detail.clone(),
            },
            Value::Known { .. } => Availability::Read,
        }
    }
}

/// The union of the decoders' profiles: one per API, codec and profile, with every bit depth and
/// chroma format and the largest size any device gives.
fn union(devs: &[DecodeDevice], now: u64) -> Value<Vec<DecodeProfile>> {
    let mut out: Vec<DecodeProfile> = vec![];
    let mut any = false;
    for d in devs {
        let Some(ps) = d.profiles.known() else {
            continue;
        };
        any = true;
        for p in ps {
            match out
                .iter_mut()
                .find(|o| o.api == p.api && o.codec == p.codec && o.profile == p.profile)
            {
                Some(o) => {
                    for b in &p.bit_depths {
                        push_unique(&mut o.bit_depths, *b);
                    }
                    o.bit_depths.sort_unstable();
                    for c in &p.chroma {
                        push_unique(&mut o.chroma, *c);
                    }
                    o.max_width = o.max_width.max(p.max_width);
                    o.max_height = o.max_height.max(p.max_height);
                }
                None => out.push(p.clone()),
            }
        }
    }
    if any {
        Value::measured(out, prov(Source::derived("every reachable decoder"), now))
    } else {
        match summarise(devs) {
            Availability::Unknown { reason, detail } => Value::unknown(reason, detail),
            _ => Value::unknown(UnknownReason::NotExposed, None),
        }
    }
}

/// The DRM card of an endpoint (`card1-HDMI-A-1` → `card1`), or the adapter that drives a Windows
/// one, when the hardware layer names it; `None` for compositor-only ones.
fn card_of(e: &Endpoint) -> Option<&str> {
    if e.id.0.starts_with("win:") {
        return e.layers.iter().find_map(|l| match &l.detail {
            Some(LayerDetail::HostHardware(h)) => h.gpu.known().map(|g| g.card.as_str()),
            _ => None,
        });
    }
    let (c, _) = e.id.0.split_once('-')?;
    c.starts_with("card").then_some(c)
}

/// Adds the decode layer to every endpoint; returns the system layer's availability.
pub(crate) fn attach(
    eps: &mut [Endpoint],
    read: &DecRead,
    scope: &ProbeScope,
    now: u64,
) -> Availability {
    // Why there may be no decoder to list: on Windows the adapters couldn't be listed, or none is
    // a hardware one.
    let (none, why) = match read {
        DecRead::Facts(DecodeFacts {
            d3d11: Some(Read::Err { reason, detail }),
            ..
        }) => (*reason, detail.clone()),
        DecRead::Facts(DecodeFacts { d3d11: Some(_), .. }) => (
            UnknownReason::NotExposed,
            "DXGI lists no hardware adapter".to_string(),
        ),
        _ => (UnknownReason::NotExposed, "no GPU render node".to_string()),
    };
    let devs = match read {
        DecRead::Unreadable(reason, detail) => {
            // Not asked for: said once, on the system layer, not on every endpoint.
            let per_endpoint = *reason != UnknownReason::NotRequested;
            for e in eps.iter_mut().filter(|_| per_endpoint) {
                e.layers.push(LayerCapabilities {
                    layer: LayerKind::Decode,
                    availability: Availability::Unknown {
                        reason: *reason,
                        detail: Some(detail.clone()),
                    },
                    caps: Default::default(),
                    detail: None,
                });
            }
            return Availability::Unknown {
                reason: *reason,
                detail: Some(detail.clone()),
            };
        }
        DecRead::Facts(f) => devices(f, now),
    };
    let field = scope.fields.includes(&FieldGroup::Decode);
    let profiles = union(&devs, now);
    for e in eps.iter_mut() {
        let card = card_of(e).map(String::from);
        let mine: Vec<DecodeDevice> = devs
            .iter()
            .cloned()
            .map(|mut d| {
                d.drives_endpoint = card.as_ref().zip(d.card.as_ref()).map(|(a, b)| a == b);
                d
            })
            .collect();
        let mut caps = displaycaps_model::CapabilitySet::default();
        if field {
            caps.decode = Some(profiles.clone());
        }
        e.layers.push(LayerCapabilities {
            layer: LayerKind::Decode,
            availability: summarise_or(&mine, none, &why),
            caps,
            detail: field.then_some(LayerDetail::Decode(DecodeDetail { devices: mine })),
        });
    }
    summarise_or(&devs, none, &why)
}

/// Fuzzing entry: facts JSON through the layer for two DRM-like endpoints.
pub(crate) fn fuzz(data: &[u8]) {
    let Ok(f) = serde_json::from_slice::<DecodeFacts>(data) else {
        return;
    };
    let mk = |id: &str| Endpoint {
        id: displaycaps_model::EndpointId(id.into()),
        class: displaycaps_model::EndpointClass::External,
        connector: Value::unknown(UnknownReason::NotExposed, None),
        status: Value::unknown(UnknownReason::NotExposed, None),
        name: None,
        correlation: vec![],
        sink: None,
        layers: vec![],
        effective: vec![],
        paths: vec![],
    };
    let mut eps = vec![mk("card1-HDMI-A-1"), mk("compositor-X")];
    let read = DecRead::Facts(f);
    let _ = attach(&mut eps, &read, &ProbeScope::everything(), 0);
    let _ = graphics_driver(&read, 0);
}

/// The deadline the opt-in uses unless the application sets one: driver initialisation takes
/// tens to hundreds of milliseconds.
pub const DEFAULT_DEADLINE: Duration = Duration::from_secs(2);

#[cfg(test)]
mod tests;
