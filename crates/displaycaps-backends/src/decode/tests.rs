// SPDX-License-Identifier: LGPL-2.1-or-later
use super::facts::*;
use super::*;
use displaycaps_model::{EndpointClass, EndpointId};

fn amd() -> RenderNode {
    RenderNode {
        node: "renderD128".into(),
        card: Some("card1".into()),
        kernel_driver: Some("amdgpu".into()),
        pci_vendor: Some(0x1002),
        pci_device: Some(0x0000),
        dev: Some((226, 128)),
        accessible: Some(true),
    }
}

fn intel() -> RenderNode {
    RenderNode {
        node: "renderD129".into(),
        card: Some("card2".into()),
        kernel_driver: Some("i915".into()),
        pci_vendor: Some(0x8086),
        pci_device: Some(0x9a49),
        dev: Some((226, 129)),
        accessible: Some(true),
    }
}

fn va_ok() -> VaDevice {
    VaDevice {
        node: "renderD128".into(),
        driver: Some("radeonsi".into()),
        result: Read::Ok(VaInfo {
            version: "1.22".into(),
            vendor: "Mesa Gallium driver for AMD Radeon (radeonsi)".into(),
            profiles: vec![
                VaProfile {
                    profile: "HEVCMain10".into(),
                    rt_formats: vec!["YUV420".into(), "YUV420_10".into()],
                    max_width: Some(8192),
                    max_height: Some(4352),
                },
                VaProfile {
                    profile: "AV1Profile0".into(),
                    rt_formats: vec!["YUV420".into(), "YUV420_10".into()],
                    max_width: Some(8192),
                    max_height: Some(4352),
                },
                VaProfile {
                    profile: "MPEG4Simple".into(),
                    ..VaProfile::default()
                },
            ],
        }),
    }
}

fn radv() -> VkDevice {
    VkDevice {
        name: "AMD Radeon (RADV)".into(),
        kind: "discrete".into(),
        vendor_id: 0x1002,
        device_id: 0x0000,
        api_version: "1.4.305".into(),
        driver_name: Some("radv".into()),
        driver_info: None,
        render: Some((226, 128)),
        decode_queue: true,
        decode_ops: Some(0b111),
        extensions: vec![],
        profiles: vec![
            VkProfile {
                codec: "h265".into(),
                profile: "Main10".into(),
                chroma: "420".into(),
                bit_depth: 10,
                max_width: 8192,
                max_height: 4352,
            },
            VkProfile {
                codec: "av1".into(),
                profile: "Main".into(),
                chroma: "420".into(),
                bit_depth: 8,
                max_width: 8192,
                max_height: 4352,
            },
            VkProfile {
                codec: "av1".into(),
                profile: "Main".into(),
                chroma: "420".into(),
                bit_depth: 10,
                max_width: 8192,
                max_height: 4352,
            },
        ],
    }
}

fn host() -> DecodeFacts {
    DecodeFacts {
        gpus: vec![amd()],
        vaapi: Some(Read::Ok(vec![va_ok()])),
        vulkan: Some(Read::Ok(VulkanFacts {
            api_version: "1.4.309".into(),
            devices: vec![
                radv(),
                VkDevice {
                    name: "llvmpipe".into(),
                    kind: "cpu".into(),
                    vendor_id: 0x10005,
                    ..VkDevice::default()
                },
            ],
        })),
        d3d11: None,
        drivers: DriverEnv {
            va_dirs: vec!["/usr/lib/x86_64-linux-gnu/dri".into()],
            va_drivers: vec!["radeonsi".into()],
            ..DriverEnv::default()
        },
    }
}

fn ep(id: &str) -> Endpoint {
    Endpoint {
        id: EndpointId(id.into()),
        class: EndpointClass::External,
        connector: Value::unknown(UnknownReason::NotExposed, None),
        status: Value::unknown(UnknownReason::NotExposed, None),
        name: None,
        correlation: vec![],
        sink: None,
        layers: vec![],
        effective: vec![],
        paths: vec![],
    }
}

fn layer(e: &Endpoint) -> &LayerCapabilities {
    e.layers
        .iter()
        .find(|l| l.layer == LayerKind::Decode)
        .unwrap()
}

fn detail(e: &Endpoint) -> &DecodeDetail {
    match layer(e).detail.as_ref().unwrap() {
        LayerDetail::Decode(d) => d,
        other => panic!("{other:?}"),
    }
}

#[test]
fn host_profiles_from_both_apis() {
    let mut eps = vec![ep("card1-HDMI-A-1"), ep("compositor-X")];
    let a = attach(
        &mut eps,
        &DecRead::Facts(host()),
        &ProbeScope::everything(),
        5,
    );
    assert_eq!(a, Availability::Read);
    let l = layer(&eps[0]);
    assert_eq!(l.availability, Availability::Read);
    let ps = l.caps.decode.as_ref().unwrap().known().unwrap();
    // VA-API: HEVC Main10 and AV1 Profile0; MPEG-4 Part 2 is not a codec the model carries.
    let va: Vec<_> = ps.iter().filter(|p| p.api == DecodeApi::VaApi).collect();
    assert_eq!(va.len(), 2);
    assert_eq!(va[0].codec, VideoCodec::Hevc);
    assert_eq!(va[0].profile, "Main10");
    assert_eq!(va[0].bit_depths, vec![8, 10]);
    assert_eq!(va[0].chroma, vec![ColorFormat::Ycbcr420]);
    assert_eq!(va[0].max_width, Some(8192));
    // Vulkan: AV1 Main merged over its two bit depths.
    let av1 = ps
        .iter()
        .find(|p| p.api == DecodeApi::VulkanVideo && p.codec == VideoCodec::Av1)
        .unwrap();
    assert_eq!(av1.bit_depths, vec![8, 10]);
    // The CPU device is not a hardware decoder and is left out.
    let d = detail(&eps[0]);
    assert_eq!(d.devices.len(), 2);
    assert!(d.devices.iter().all(|x| x.drives_endpoint == Some(true)));
    assert!(d.devices.iter().all(|x| x.driver_gap.is_none()));
    assert_eq!(d.devices[1].driver.as_deref(), Some("radv"));
    // A compositor-only endpoint has no card: whether the GPU drives it is unknown.
    assert!(
        detail(&eps[1])
            .devices
            .iter()
            .all(|x| x.drives_endpoint.is_none())
    );
}

#[test]
fn another_gpu_doesnt_drive_the_endpoint() {
    let mut f = host();
    f.gpus.push(intel());
    if let Some(Read::Ok(v)) = &mut f.vaapi {
        v.push(VaDevice {
            node: "renderD129".into(),
            driver: Some("iHD".into()),
            result: Read::Ok(VaInfo::default()),
        });
    }
    f.drivers.va_drivers.push("iHD".into());
    let mut eps = vec![ep("card2-eDP-1")];
    attach(&mut eps, &DecRead::Facts(f), &ProbeScope::everything(), 0);
    let d = detail(&eps[0]);
    let va: Vec<_> = d
        .devices
        .iter()
        .filter(|x| x.api == DecodeApi::VaApi)
        .collect();
    assert_eq!(va[0].drives_endpoint, Some(false));
    assert_eq!(va[1].drives_endpoint, Some(true));
    // The Intel GPU has no Vulkan device: unknown, and on the host that is not a sandbox gap.
    let vk_intel = d
        .devices
        .iter()
        .find(|x| x.api == DecodeApi::VulkanVideo && x.card.as_deref() == Some("card2"))
        .unwrap();
    assert!(matches!(
        vk_intel.profiles,
        Value::Unknown {
            reason: UnknownReason::LibraryMissing,
            ..
        }
    ));
    assert!(vk_intel.driver_gap.is_none());
    assert_eq!(layer(&eps[0]).availability, Availability::Partial);
}

#[test]
fn flatpak_without_the_driver_flags_a_gap() {
    let mut f = host();
    f.drivers = DriverEnv {
        sandbox: Some("flatpak".into()),
        gl_extensions: vec!["default".into()],
        va_dirs: vec!["/usr/lib/x86_64-linux-gnu/dri".into()],
        va_drivers: vec!["iHD".into()],
        snap_gpu: None,
        nvidia_ctl: None,
    };
    f.vaapi = Some(Read::Ok(vec![VaDevice {
        node: "renderD128".into(),
        driver: Some("radeonsi".into()),
        result: Read::err(UnknownReason::LibraryMissing, "no VA-API driver radeonsi"),
    }]));
    f.vulkan = Some(Read::Ok(VulkanFacts::default()));
    let mut eps = vec![ep("card1-HDMI-A-1")];
    let a = attach(
        &mut eps,
        &DecRead::Facts(f.clone()),
        &ProbeScope::everything(),
        0,
    );
    assert!(matches!(
        a,
        Availability::Unknown {
            reason: UnknownReason::LibraryMissing,
            ..
        }
    ));
    let d = detail(&eps[0]);
    for x in &d.devices {
        let g = x.driver_gap.as_ref().expect("gap");
        assert_eq!(g.kernel_driver, "amdgpu");
        assert_eq!(g.origin, DriverOrigin::FlatpakExtension);
    }
    assert_eq!(
        d.devices[0].driver_gap.as_ref().unwrap().expected_driver,
        "radeonsi"
    );
    assert_eq!(
        d.devices[1].driver_gap.as_ref().unwrap().expected_driver,
        "radv"
    );
    let g = graphics_driver(&DecRead::Facts(f), 0).unwrap();
    let g = g.known().unwrap();
    assert_eq!(g.origin, DriverOrigin::FlatpakExtension);
    assert_eq!(g.detail.as_deref(), Some("GL extensions: default"));
}

#[test]
fn a_driver_that_fails_to_start_is_not_a_gap() {
    let mut f = host();
    f.drivers.sandbox = Some("flatpak".into());
    f.vaapi = Some(Read::Ok(vec![VaDevice {
        node: "renderD128".into(),
        driver: Some("radeonsi".into()),
        result: Read::err(UnknownReason::ReadError, "vaInitialize failed"),
    }]));
    let d = devices(&f, 0);
    assert!(d.iter().all(|x| x.driver_gap.is_none()));
}

#[test]
fn missing_libraries_are_unknown_not_unsupported() {
    let f = DecodeFacts {
        gpus: vec![amd()],
        vaapi: Some(Read::err(UnknownReason::LibraryMissing, "libva: not found")),
        vulkan: Some(Read::err(
            UnknownReason::LibraryMissing,
            "Vulkan loader: not found",
        )),
        d3d11: None,
        drivers: DriverEnv::default(),
    };
    let mut eps = vec![ep("card1-DP-1")];
    let a = attach(&mut eps, &DecRead::Facts(f), &ProbeScope::everything(), 0);
    assert!(matches!(
        a,
        Availability::Unknown {
            reason: UnknownReason::LibraryMissing,
            ..
        }
    ));
    assert!(matches!(
        layer(&eps[0]).caps.decode,
        Some(Value::Unknown {
            reason: UnknownReason::LibraryMissing,
            ..
        })
    ));
}

#[test]
fn vulkan_devices_match_by_pci_ids_without_the_drm_extension() {
    let mut f = host();
    if let Some(Read::Ok(v)) = &mut f.vulkan {
        v.devices[0].render = None;
    }
    let d = devices(&f, 0);
    let vk = d.iter().find(|x| x.api == DecodeApi::VulkanVideo).unwrap();
    assert_eq!(vk.render_node.as_deref(), Some("renderD128"));
    assert!(vk.profiles.known().is_some());
}

#[test]
fn not_requested_is_said_once() {
    let mut eps = vec![ep("card1-HDMI-A-1")];
    let a = attach(
        &mut eps,
        &DecRead::Unreadable(UnknownReason::NotRequested, "not asked".into()),
        &ProbeScope::everything(),
        0,
    );
    assert!(matches!(
        a,
        Availability::Unknown {
            reason: UnknownReason::NotRequested,
            ..
        }
    ));
    assert!(eps[0].layers.is_empty());
    // A failure that was asked for is on every endpoint.
    attach(
        &mut eps,
        &DecRead::Unreadable(UnknownReason::Timeout, "deadline".into()),
        &ProbeScope::everything(),
        0,
    );
    assert_eq!(eps[0].layers.len(), 1);
}

#[test]
fn fields_outside_the_scope_are_left_out() {
    let mut eps = vec![ep("card1-HDMI-A-1")];
    let mut scope = ProbeScope::everything();
    scope.fields = displaycaps_model::Selection::Only(vec![FieldGroup::Identity]);
    attach(&mut eps, &DecRead::Facts(host()), &scope, 0);
    let l = layer(&eps[0]);
    assert!(l.caps.decode.is_none() && l.detail.is_none());
    assert_eq!(l.availability, Availability::Read);
}

#[test]
fn opt_in_is_required_even_for_fixtures() {
    let f = crate::testutil::TempFixture::new("ID=debian\n");
    let root = SystemRoot::fixture(f.path()).unwrap();
    assert!(matches!(
        access(&root, &Env::Absent, false),
        Access::Done(DecRead::Unreadable(UnknownReason::NotRequested, _))
    ));
    assert!(matches!(
        access(&root, &Env::Absent, true),
        Access::Done(DecRead::Unreadable(UnknownReason::NotExposed, _))
    ));
}

#[cfg(target_os = "linux")]
#[test]
fn va_names_and_formats() {
    assert_eq!(vaapi::profile_name(18), Some("HEVCMain10"));
    assert_eq!(vaapi::profile_name(32), Some("AV1Profile0"));
    assert_eq!(vaapi::profile_name(12), None, "JPEG is left out");
    assert_eq!(
        vaapi::rt_formats(0x1 | 0x100),
        vec!["YUV420".to_string(), "YUV420_10".to_string()]
    );
    assert_eq!(va_codec("VP9Profile2"), Some((VideoCodec::Vp9, "Profile2")));
    assert_eq!(va_codec("JPEGBaseline"), None);
}

#[test]
fn fuzz_entry_survives_garbage() {
    fuzz(b"{\"gpus\":[{\"node\":\"\"}],\"vaapi\":{\"ok\":[]}}");
    fuzz(b"not json");
}

fn fixture(name: &str) -> DecodeFacts {
    let p = format!(
        "{}/../../tests/fixtures/decode/{name}.json",
        env!("CARGO_MANIFEST_DIR")
    );
    serde_json::from_slice(&std::fs::read(&p).unwrap()).unwrap()
}

#[test]
fn workstation_nvidia_host_reads_both_apis() {
    let mut eps = vec![ep("card1-HDMI-A-1")];
    let a = attach(
        &mut eps,
        &DecRead::Facts(fixture("workstation-nvidia")),
        &ProbeScope::everything(),
        0,
    );
    assert_eq!(a, Availability::Read);
    let ps = layer(&eps[0]).caps.decode.clone().unwrap();
    let ps = ps.known().unwrap();
    let has = |api, codec, profile: &str, depth| {
        ps.iter().any(|p| {
            p.api == api
                && p.codec == codec
                && p.profile == profile
                && p.bit_depths.contains(&depth)
        })
    };
    assert!(has(DecodeApi::VaApi, VideoCodec::Hevc, "Main10", 10));
    assert!(has(DecodeApi::VaApi, VideoCodec::Av1, "Profile0", 10));
    assert!(has(DecodeApi::VaApi, VideoCodec::Vp9, "Profile2", 10));
    assert!(has(DecodeApi::VulkanVideo, VideoCodec::Hevc, "Main10", 10));
    assert!(has(DecodeApi::VulkanVideo, VideoCodec::Av1, "Main", 10));
    assert!(has(DecodeApi::VulkanVideo, VideoCodec::Vp9, "Profile2", 12));
    let d = detail(&eps[0]);
    assert_eq!(d.devices.len(), 2);
    assert!(d.devices.iter().all(|x| x.drives_endpoint == Some(true)));
    assert!(d.devices.iter().all(|x| x.driver_gap.is_none()));
}

#[test]
fn workstation_nvidia_in_a_flatpak_without_the_gl_extension_flags_the_gap() {
    let f = fixture("workstation-nvidia-flatpak-no-gl-extension");
    let mut eps = vec![ep("card1-HDMI-A-1")];
    let a = attach(
        &mut eps,
        &DecRead::Facts(f.clone()),
        &ProbeScope::everything(),
        0,
    );
    assert!(matches!(
        a,
        Availability::Unknown {
            reason: UnknownReason::LibraryMissing,
            ..
        }
    ));
    let d = detail(&eps[0]);
    assert_eq!(d.devices.len(), 2);
    for x in &d.devices {
        let g = x.driver_gap.as_ref().expect("gap");
        assert_eq!(
            (g.expected_driver.as_str(), g.kernel_driver.as_str()),
            ("nvidia", "nvidia")
        );
        assert_eq!(g.origin, DriverOrigin::FlatpakExtension);
    }
    let g = graphics_driver(&DecRead::Facts(f), 0).unwrap();
    assert_eq!(
        g.known().unwrap().detail.as_deref(),
        Some("no GL extension mounted")
    );
}

#[test]
fn lab_virtio_has_no_decoder_and_no_gap() {
    let mut eps = vec![ep("card0-Virtual-1")];
    let a = attach(
        &mut eps,
        &DecRead::Facts(fixture("lab-virtio")),
        &ProbeScope::everything(),
        0,
    );
    // VA-API's driver fails to start on a GPU without 3D; Vulkan has only llvmpipe (left out).
    assert!(
        matches!(
            a,
            Availability::Unknown {
                reason: UnknownReason::ReadError,
                ..
            }
        ) || a == Availability::Partial
    );
    let d = detail(&eps[0]);
    assert!(d.devices.iter().all(|x| x.driver_gap.is_none()));
    assert!(
        d.devices
            .iter()
            .any(|x| x.api == DecodeApi::VaApi && x.driver.as_deref() == Some("virtio_gpu"))
    );
}

#[test]
fn a_missing_device_permission_is_not_a_driver_gap() {
    // A Flatpak without --device=dri: no render node, so no Vulkan device for the GPU.
    let mut f = host();
    f.drivers.sandbox = Some("flatpak".into());
    f.gpus[0].accessible = Some(false);
    f.vaapi = Some(Read::Ok(vec![VaDevice {
        node: "renderD128".into(),
        driver: Some("radeonsi".into()),
        result: Read::err(UnknownReason::NotGranted, "can't be opened"),
    }]));
    f.vulkan = Some(Read::Ok(VulkanFacts::default()));
    let d = devices(&f, 0);
    assert!(d.iter().all(|x| x.driver_gap.is_none()));
    assert!(d.iter().all(|x| matches!(
        x.profiles,
        Value::Unknown {
            reason: UnknownReason::NotGranted,
            ..
        }
    )));
    // NVIDIA with the render node but no /dev/nvidiactl: also a permission, not a gap.
    let mut f = fixture("workstation-nvidia-flatpak-no-gl-extension");
    f.drivers.nvidia_ctl = Some(false);
    let vk = devices(&f, 0)
        .into_iter()
        .find(|x| x.api == DecodeApi::VulkanVideo)
        .unwrap();
    assert!(vk.driver_gap.is_none());
    assert!(matches!(
        vk.profiles,
        Value::Unknown {
            reason: UnknownReason::NotGranted,
            ..
        }
    ));
}

#[test]
fn a_second_driver_for_a_gpu_is_filed_under_it() {
    let mut f = host();
    if let Some(Read::Ok(v)) = &mut f.vulkan {
        let mut amdvlk = radv();
        amdvlk.name = "AMD Radeon (AMDVLK)".into();
        amdvlk.driver_name = Some("AMD open-source driver".into());
        v.devices.push(amdvlk);
    }
    let d = devices(&f, 0);
    let vk: Vec<_> = d
        .iter()
        .filter(|x| x.api == DecodeApi::VulkanVideo)
        .collect();
    assert_eq!(vk.len(), 2);
    assert!(
        vk.iter()
            .all(|x| x.render_node.as_deref() == Some("renderD128"))
    );
    assert!(vk.iter().all(|x| x.card.as_deref() == Some("card1")));
}

#[test]
fn failures_a_permission_could_undo_are_not_kept() {
    assert!(keep(&host()));
    let mut f = host();
    f.vaapi = Some(Read::Ok(vec![VaDevice {
        node: "renderD128".into(),
        driver: None,
        result: Read::err(UnknownReason::NotGranted, "no access"),
    }]));
    assert!(!keep(&f));
    let mut f = host();
    f.vulkan = Some(Read::err(UnknownReason::Timeout, "slow"));
    assert!(!keep(&f));
    // A missing library stays missing until the plan (driver files) changes.
    let mut f = host();
    f.vulkan = Some(Read::err(UnknownReason::LibraryMissing, "no loader"));
    assert!(keep(&f));
}

#[test]
fn live_render_nodes_say_whether_they_open() {
    // Regression: the check went through `SystemRoot`, which refuses /dev, so every node was
    // "not openable" on the live system.
    for g in render_nodes(&SystemRoot::Live) {
        let opens = std::fs::File::open(format!("/dev/dri/{}", g.node)).is_ok();
        assert_eq!(g.accessible, Some(opens), "{}", g.node);
    }
}

fn d3d(name: &str, profile: &str, formats: &[&str]) -> D3dDevice {
    D3dDevice {
        name: name.into(),
        vendor_id: 0x10de,
        device_id: 0x2684,
        result: Read::Ok(vec![D3dProfile {
            profile: profile.into(),
            formats: formats.iter().map(|f| f.to_string()).collect(),
            max_width: Some(8192),
            max_height: Some(8192),
        }]),
    }
}

#[test]
fn direct3d_profiles_become_codec_profiles() {
    let get = |profile: &str, formats: &[&str]| {
        let D3dDevice {
            result: Read::Ok(p),
            ..
        } = d3d("GPU", profile, formats)
        else {
            unreachable!()
        };
        d3d_profiles(&p)
            .into_iter()
            .map(|p| (p.codec, p.profile, p.bit_depths))
            .collect::<Vec<_>>()
    };
    assert_eq!(
        get("HEVC_VLD_MAIN10", &["NV12", "P010"]),
        [(VideoCodec::Hevc, "Main10".to_string(), vec![8, 10])]
    );
    // A 10-bit output of an 8-bit profile isn't 10-bit decoding.
    assert_eq!(
        get("HEVC_VLD_MAIN", &["NV12", "P010"]),
        [(VideoCodec::Hevc, "Main".to_string(), vec![8])]
    );
    let h264: Vec<_> = get("H264_VLD_NOFGT", &["NV12"])
        .into_iter()
        .map(|p| p.1)
        .collect();
    assert_eq!(h264, ["ConstrainedBaseline", "Main", "High"]);
    // A GPU maker's own profile, and one without a usable output.
    assert!(get("other", &["NV12"]).is_empty());
    assert!(get("AV1_VLD_PROFILE0", &[]).is_empty());
    // The film-grain mode next to the plain one adds nothing.
    let both = [
        d3d("GPU", "H264_VLD_NOFGT", &["NV12"]),
        d3d("GPU", "H264_VLD_FGT", &["NV12"]),
    ];
    let all: Vec<D3dProfile> = both
        .iter()
        .flat_map(|d| match &d.result {
            Read::Ok(p) => p.clone(),
            Read::Err { .. } => vec![],
        })
        .collect();
    assert_eq!(d3d_profiles(&all).len(), 3);
}

/// A hybrid laptop on Windows: the panel hangs off one adapter, and either can decode.
#[test]
fn direct3d_decoders_know_which_adapter_drives_the_display() {
    use displaycaps_model::{Gpu, HostDetail};
    let win = || {
        let mut e = ep(r"win:DISPLAY\TST0001\id1");
        e.layers.push(LayerCapabilities {
            layer: LayerKind::HostHardware,
            availability: Availability::Read,
            caps: Default::default(),
            detail: Some(LayerDetail::HostHardware(HostDetail {
                gpu: Value::measured(
                    Gpu {
                        card: "Integrated".into(),
                        pci_vendor: None,
                        pci_device: None,
                        pci_slot: None,
                        vendor_name: None,
                        driver: None,
                    },
                    prov(Source::derived("test"), 0),
                ),
                connector_index: None,
            })),
        });
        e
    };
    let run = |devs: Vec<D3dDevice>| {
        let mut eps = vec![win()];
        let f = DecodeFacts {
            d3d11: Some(Read::Ok(devs)),
            ..DecodeFacts::default()
        };
        let a = attach(&mut eps, &DecRead::Facts(f), &ProbeScope::everything(), 0);
        let drives: Vec<_> = match &layer(&eps[0]).detail {
            Some(LayerDetail::Decode(d)) => d.devices.iter().map(|d| d.drives_endpoint).collect(),
            d => panic!("{d:?}"),
        };
        (a, drives)
    };
    let (a, drives) = run(vec![
        d3d("Integrated", "HEVC_VLD_MAIN10", &["P010"]),
        d3d("Discrete", "AV1_VLD_PROFILE0", &["P010"]),
    ]);
    assert_eq!(a, Availability::Read);
    assert_eq!(drives, [Some(true), Some(false)]);
    // Two adapters of one name: which of them it is isn't known.
    let twin = || d3d("Integrated", "HEVC_VLD_MAIN10", &["P010"]);
    assert_eq!(run(vec![twin(), twin()]).1, [None, None]);
    // No hardware adapter.
    match run(vec![]).0 {
        Availability::Unknown {
            detail: Some(d), ..
        } => assert!(d.contains("hardware adapter"), "{d}"),
        a => panic!("{a:?}"),
    }
}
