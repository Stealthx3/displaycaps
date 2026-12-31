// SPDX-License-Identifier: LGPL-2.1-or-later
//! DDC/CI against a simulated monitor, and the opt-ins (DDC/CI and CEC) through whole probes of
//! a fixture.

use std::collections::BTreeMap;
use std::io;
use std::time::Duration;

use displaycaps_model::{
    ChainDeviceKind, EndpointId, FieldGroup, LayerDetail, LayerKind, ProbeScope, Selection,
    SinkChainDetail, UnknownReason, Value, VcpResult,
};

use super::*;
use crate::manifest::{CAPTURE_FORMAT, CapturedCommand, CapturedSandbox, Manifest};

/// A monitor on the DDC/CI address, answering as the standard says.
#[derive(Default)]
struct Sim {
    /// code → (max, current); absent codes answer "unsupported".
    features: BTreeMap<u8, (u16, u16)>,
    /// Codes answered with the null message.
    null: Vec<u8>,
    caps: Vec<u8>,
    /// Nothing on the bus at 0x37.
    absent: bool,
    /// Corrupt the checksum of this many replies first.
    corrupt: usize,
    /// End the capabilities string with a NUL instead of an empty fragment.
    nul_end: bool,
    /// Stop answering after this many writes.
    fail_after: Option<usize>,
    writes: Vec<Vec<u8>>,
    pending: Option<Vec<u8>>,
    waited: Duration,
}

fn frame(payload: &[u8]) -> Vec<u8> {
    let mut v = vec![0x6E, 0x80 | payload.len() as u8];
    v.extend_from_slice(payload);
    let chk = v.iter().fold(0x50, |a, b| a ^ b);
    v.push(chk);
    v
}

impl Wire for Sim {
    fn write(&mut self, b: &[u8]) -> io::Result<()> {
        if self.absent || self.fail_after.is_some_and(|n| self.writes.len() >= n) {
            return Err(io::Error::from_raw_os_error(6));
        }
        self.writes.push(b.to_vec());
        let reply = match b.get(2) {
            Some(0x01) => {
                let code = b[3];
                if self.null.contains(&code) {
                    vec![0x6E, 0x80, 0xBE]
                } else {
                    match self.features.get(&code) {
                        Some((max, cur)) => {
                            let [mh, ml] = max.to_be_bytes();
                            let [sh, sl] = cur.to_be_bytes();
                            frame(&[0x02, 0x00, code, 0x00, mh, ml, sh, sl])
                        }
                        None => frame(&[0x02, 0x01, code, 0, 0, 0, 0, 0]),
                    }
                }
            }
            Some(0xF3) => {
                let off = usize::from(u16::from_be_bytes([b[3], b[4]]));
                let end = (off + 32).min(self.caps.len());
                let mut data: Vec<u8> = self.caps.get(off..end).unwrap_or_default().to_vec();
                if self.nul_end && end == self.caps.len() && !data.is_empty() && data.len() < 32 {
                    data.push(0);
                }
                let mut p = vec![0xE3, b[3], b[4]];
                p.extend(data);
                frame(&p)
            }
            _ => vec![0x6E, 0x80, 0xBE],
        };
        self.pending = Some(reply);
        Ok(())
    }

    fn read(&mut self, len: usize) -> io::Result<Vec<u8>> {
        let mut r = self.pending.take().unwrap_or_default();
        if self.corrupt > 0 && r.len() > 3 {
            self.corrupt -= 1;
            let n = r.len();
            r[n - 1] ^= 0xFF;
        }
        r.resize(len.max(r.len()), 0);
        r.truncate(len);
        Ok(r)
    }

    fn wait(&mut self, d: Duration) {
        self.waited += d;
    }
}

fn monitor() -> Sim {
    Sim {
        features: BTreeMap::from([
            (0xDF, (0, 0x0202)),
            (0x60, (3, 0x0F)),
            (0x10, (100, 40)),
            (0x12, (100, 75)),
            (0x14, (0x0B, 0x05)),
            (0xD6, (5, 1)),
            (0xC9, (0, 0x0104)),
            (0x87, (0, 0)),
        ]),
        null: vec![0xDC],
        caps: b"(prot(monitor)type(LCD)model(TEST27)cmds(01 02 03 0C E3 F3)vcp(02 10 12 14(01 05 0B) 60(0F 11 12) C9 D6(01 04) DF)mccs_ver(2.2))".to_vec(),
        ..Sim::default()
    }
}

fn attach_one(f: MonitorFacts, req: &DdcRequest) -> DdcInfo {
    let mut eps = vec![tests_support::endpoint("card1-DP-1")];
    let mut f = f;
    f.connector = "card1-DP-1".into();
    f.bus = Some("i2c-5".into());
    attach(
        &mut eps,
        &DdcRead::Facts(DdcFacts { monitors: vec![f] }),
        req,
        false,
        0,
    );
    match &eps[0].layers[0].detail {
        Some(LayerDetail::SinkChain(SinkChainDetail {
            ddc: Some(Value::Known { value, .. }),
            ..
        })) => value.clone(),
        d => panic!("no DDC/CI detail: {d:?}"),
    }
}

#[test]
fn reads_the_default_features() {
    let mut m = monitor();
    let req = DdcRequest::default();
    let f = read_monitor(&mut m, &req.codes(), false, &|| false);
    assert!(f.error.is_none());
    let info = attach_one(f, &req);
    let get = |c: u8| {
        info.features
            .iter()
            .find(|r| r.code == c)
            .unwrap()
            .result
            .clone()
    };
    assert_eq!(
        get(0x10),
        VcpResult::Value {
            current: 40,
            maximum: 100,
            meaning: None
        }
    );
    assert!(matches!(get(0x60), VcpResult::Value { meaning: Some(m), .. } if m == "displayport_1"));
    assert!(matches!(get(0xDF), VcpResult::Value { meaning: Some(m), .. } if m == "2.2"));
    assert!(matches!(get(0x14), VcpResult::Value { meaning: Some(m), .. } if m == "6500k"));
    assert_eq!(get(0xDC), VcpResult::Unsupported, "null message");
    let zero = read_monitor(&mut monitor(), &[0x87], false, &|| false);
    let zero = attach_one(
        zero,
        &DdcRequest {
            codes: vec![0x87],
            capabilities: false,
        },
    );
    assert_eq!(
        zero.features[0].result,
        VcpResult::Unsupported,
        "all value bytes 0"
    );
    assert_eq!(
        info.features.iter().map(|r| r.code).collect::<Vec<_>>(),
        displaycaps_parse::ddc::DEFAULT_CODES.to_vec()
    );
    assert_eq!(info.features[0].name.as_deref(), Some("vcp_version"));
    assert!(info.capabilities.is_none(), "not asked for");
}

#[test]
fn only_read_requests_go_to_the_monitor() {
    let mut m = monitor();
    let _ = read_monitor(&mut m, &[0x10, 0x60, 0x33, 0xDC], true, &|| false);
    assert!(!m.writes.is_empty());
    for w in &m.writes {
        assert_eq!(w[0], 0x51, "host source address");
        // Get VCP Feature or Capabilities Request; never Set VCP (0x03), Save (0x0C) or others.
        assert!(matches!(w[2], 0x01 | 0xF3), "request {w:02x?}");
        assert_eq!(
            *w.last().unwrap(),
            w[..w.len() - 1].iter().fold(0x6E, |a, b| a ^ b)
        );
    }
    // The standard's delays are kept: 40 ms before each VCP reply, 50 ms between requests.
    assert!(m.waited >= Duration::from_millis(4 * 90));
}

#[test]
fn a_corrupt_reply_is_retried() {
    let mut m = monitor();
    m.corrupt = 1;
    let f = read_monitor(&mut m, &[0x10], false, &|| false);
    assert_eq!(m.writes.len(), 2);
    let info = attach_one(
        f,
        &DdcRequest {
            codes: vec![0x10],
            capabilities: false,
        },
    );
    assert!(matches!(
        info.features[0].result,
        VcpResult::Value { current: 40, .. }
    ));
    // Three bad replies in a row: failed, with the reason.
    let mut m = monitor();
    m.corrupt = 3;
    let f = read_monitor(&mut m, &[0x10], false, &|| false);
    let info = attach_one(
        f,
        &DdcRequest {
            codes: vec![0x10],
            capabilities: false,
        },
    );
    assert!(
        matches!(&info.features[0].result, VcpResult::Failed { detail } if detail.contains("checksum"))
    );
}

#[test]
fn a_silent_monitor_is_given_up_on_at_once() {
    let mut m = monitor();
    m.absent = true;
    let f = read_monitor(&mut m, &DdcRequest::default().codes(), true, &|| false);
    let e = f.error.expect("unknown");
    assert_eq!(e.reason, UnknownReason::NotExposed);
    assert!(f.features.is_empty() && f.capabilities.is_none());
    assert!(
        m.waited < Duration::from_millis(100),
        "no retries, no capabilities"
    );
}

#[test]
fn a_monitor_that_stops_answering_keeps_what_it_said() {
    let mut m = monitor();
    m.fail_after = Some(1);
    let f = read_monitor(&mut m, &[0x10, 0x12], false, &|| false);
    assert!(f.error.is_none());
    assert!(f.features[0].reply.is_some());
    assert!(
        f.features[1]
            .error
            .as_deref()
            .is_some_and(|e| e.starts_with("no answer"))
    );
}

#[test]
fn nothing_is_sent_past_the_deadline() {
    let mut m = monitor();
    let f = read_monitor(&mut m, &[0x10, 0x12], true, &|| true);
    assert!(m.writes.is_empty());
    assert_eq!(f.features.len(), 2);
    assert!(
        f.features
            .iter()
            .all(|x| x.error.as_deref() == Some("DDC/CI backend deadline"))
    );
    assert!(f.capabilities.unwrap().error.unwrap().contains("deadline"));
}

#[test]
fn the_bus_is_found_by_edid_when_none_is_linked() {
    let edid = |b: u8| {
        let mut e = vec![0u8; 128];
        e[..8].copy_from_slice(&[0, 255, 255, 255, 255, 255, 255, 0]);
        e[8] = b;
        e
    };
    let target = |name: &str, e: Vec<u8>| Target {
        connector: name.into(),
        bus: Ok(BusPlan::Match {
            candidates: vec!["i2c-3".into(), "i2c-4".into(), "i2c-5".into()],
            edid: e,
        }),
    };
    let mut reads: Vec<String> = vec![];
    let mut reader = |dev: &str| -> io::Result<Vec<u8>> {
        reads.push(dev.to_string());
        match dev {
            "/dev/i2c-3" => Err(io::Error::from_raw_os_error(6)),
            "/dev/i2c-4" => Ok(edid(1)),
            _ => Ok(edid(2)),
        }
    };
    let targets = vec![
        target("card1-DP-2", edid(2)),
        target("card1-DP-3", edid(1)),
        target("card1-DP-4", edid(9)),
        Target {
            connector: "card1-HDMI-A-1".into(),
            bus: Ok(BusPlan::Linked("i2c-5".into())),
        },
    ];
    let r = resolve(&targets, &|| false, &mut reader, false);
    // DP-2's EDID is on i2c-5, but that bus is linked to HDMI-A-1: not a candidate.
    assert!(matches!(&r[0], Err(f) if f.reason == UnknownReason::NotExposed));
    assert_eq!(r[1].as_ref().ok(), Some(&("i2c-4".to_string(), true)));
    assert!(r[2].is_err());
    assert_eq!(r[3].as_ref().ok(), Some(&("i2c-5".to_string(), false)));
    // Each bus is read once, and the linked one never at the EDID address.
    assert_eq!(
        reads,
        vec!["/dev/i2c-3".to_string(), "/dev/i2c-4".to_string()]
    );

    // Two identical monitors: can't tell which.
    let mut twins = |_: &str| -> io::Result<Vec<u8>> { Ok(edid(1)) };
    let r = resolve(
        &[target("card1-DP-2", edid(1))],
        &|| false,
        &mut twins,
        false,
    );
    assert!(matches!(&r[0], Err(f) if f.detail.contains("identical")));
    // In a sandbox without the nodes: not granted.
    let mut none = |_: &str| -> io::Result<Vec<u8>> { Err(io::Error::from_raw_os_error(2)) };
    let r = resolve(&[target("card1-DP-2", edid(1))], &|| false, &mut none, true);
    assert!(matches!(&r[0], Err(f) if f.reason == UnknownReason::NotGranted));
    // Past the deadline: nothing is read.
    let mut never = |_: &str| -> io::Result<Vec<u8>> { panic!("read past the deadline") };
    let r = resolve(
        &[target("card1-DP-2", edid(1))],
        &|| true,
        &mut never,
        false,
    );
    assert!(matches!(&r[0], Err(f) if f.reason == UnknownReason::Timeout));
}

#[cfg(unix)]
#[test]
fn gpu_buses_are_only_the_gpus_own() {
    let f = crate::testutil::TempFixture::new("ID=debian\n");
    let root = f.path().join("root");
    let dev = root.join("sys/devices/pci0000:00");
    for (parent, bus) in [
        ("0000:0a:00.0", "i2c-3"),
        ("0000:0a:00.0", "i2c-4"),
        ("0000:00:14.0", "i2c-0"),
    ] {
        std::fs::create_dir_all(dev.join(parent).join(bus).join("i2c-dev").join(bus)).unwrap();
    }
    std::fs::create_dir_all(root.join("sys/class/i2c-dev")).unwrap();
    for (parent, bus) in [
        ("0000:0a:00.0", "i2c-4"),
        ("0000:0a:00.0", "i2c-3"),
        ("0000:00:14.0", "i2c-0"),
    ] {
        std::os::unix::fs::symlink(
            format!("../../devices/pci0000:00/{parent}/{bus}/i2c-dev/{bus}"),
            root.join("sys/class/i2c-dev").join(bus),
        )
        .unwrap();
    }
    let r = SystemRoot::fixture(f.path()).unwrap();
    assert_eq!(gpu_buses(&r, "0000:0a:00.0"), vec!["i2c-3", "i2c-4"]);
    assert!(gpu_buses(&r, &format!("0000:{}:00.0", "0b")).is_empty());
}

#[test]
fn capabilities_string_over_fragments() {
    for nul_end in [false, true] {
        let mut m = monitor();
        m.nul_end = nul_end;
        let f = read_monitor(&mut m, &[0x10], true, &|| false);
        let c = f.capabilities.clone().unwrap();
        assert_eq!(c.error, None);
        assert_eq!(
            c.text.as_deref().map(str::as_bytes),
            Some(&monitor().caps[..])
        );
        assert!(c.error.is_none());
        let info = attach_one(
            f,
            &DdcRequest {
                codes: vec![0x10],
                capabilities: true,
            },
        );
        let caps = match info.capabilities {
            Some(Value::Known { value, .. }) => value,
            c => panic!("{c:?}"),
        };
        assert_eq!(caps.model.as_deref(), Some("TEST27"));
        assert_eq!(caps.mccs_version.as_deref(), Some("2.2"));
        let input = caps.features.iter().find(|v| v.code == 0x60).unwrap();
        assert_eq!(input.values, vec![0x0F, 0x11, 0x12]);
        assert_eq!(input.name.as_deref(), Some("input_source"));
    }
}

#[test]
fn replay_reports_what_was_asked() {
    let mut m = monitor();
    let f = read_monitor(&mut m, &[0x10], false, &|| false);
    let info = attach_one(
        f,
        &DdcRequest {
            codes: vec![0x12, 0x10],
            capabilities: true,
        },
    );
    assert_eq!(info.features[0].code, 0x12);
    assert!(
        matches!(&info.features[0].result, VcpResult::Failed { detail } if detail == "not in the capture")
    );
    assert!(matches!(info.features[1].result, VcpResult::Value { .. }));
    assert!(matches!(info.capabilities, Some(Value::Unknown { .. })));
}

#[test]
fn not_requested_adds_nothing() {
    let mut eps = vec![tests_support::endpoint("card1-DP-1")];
    attach(
        &mut eps,
        &DdcRead::Unreadable(UnknownReason::NotRequested, "no".into()),
        &DdcRequest::default(),
        false,
        0,
    );
    assert!(eps[0].layers[0].detail.is_none());
    let f = crate::testutil::TempFixture::new("ID=debian\n");
    let root = SystemRoot::fixture(f.path()).unwrap();
    assert!(matches!(
        access(&root, &ProbeScope::everything(), None),
        Access::Done(DdcRead::Unreadable(UnknownReason::NotRequested, _))
    ));
    assert!(matches!(
        access(
            &root,
            &ProbeScope::everything(),
            Some(&DdcRequest::default())
        ),
        Access::Done(DdcRead::Unreadable(UnknownReason::NotExposed, _))
    ));
}

#[test]
fn fuzz_entries_survive_garbage() {
    fuzz(b"{\"monitors\":[{\"connector\":\"x\",\"features\":[{\"code\":16,\"reply\":[110,255]}],\"capabilities\":{\"text\":\")((\"}}]}");
    fuzz(b"nope");
    crate::cec::fuzz(b"{\"adapters\":[{\"node\":\"cec0\",\"driver\":\"d\",\"physical_address\":4096,\"devices\":[{\"logical_address\":5,\"device_type\":\"audio_system\",\"physical_address\":0}]}]}");
    crate::fuzzing::ddc_parse(&[0x10, 0x6E, 0x88]);
}

// --- Whole probes of a fixture: the opt-ins run only when asked. ---

/// A fixture with a monitor on DP and a TV on HDMI behind a receiver, and DDC/CI and CEC facts.
fn chain_fixture() -> crate::testutil::TempFixture {
    let f = crate::testutil::TempFixture::new("ID=debian\n");
    let root = f.path().join("root/sys/class/drm");
    let repo = format!("{}/../../tests/fixtures", env!("CARGO_MANIFEST_DIR"));
    let monitor_edid = std::fs::read(format!(
        "{repo}/workstation/root/sys/class/drm/card1-DP-2/edid"
    ))
    .unwrap();
    let mut tv_edid = std::fs::read(format!("{repo}/parity/edid/hisense-55qd5n.bin")).unwrap();
    // Give the PC the physical address 0x1100 (input 1 of a receiver on TV input 1).
    let tv_phys = crate::cec::edid_physical_address(&tv_edid).expect("HDMI VSDB");
    let at = tv_edid
        .windows(5)
        .position(|w| {
            w[1..4] == [0x03, 0x0C, 0x00] && u16::from_be_bytes([w[4], 0]) == tv_phys & 0xFF00
        })
        .expect("VSDB")
        + 4;
    tv_edid[at] = 0x11;
    tv_edid[at + 1] = 0x00;
    let blk = at / 128 * 128;
    let sum: u8 = tv_edid[blk..blk + 127]
        .iter()
        .fold(0u8, |a, b| a.wrapping_add(*b));
    tv_edid[blk + 127] = 0u8.wrapping_sub(sum);
    assert_eq!(crate::cec::edid_physical_address(&tv_edid), Some(0x1100));
    std::fs::create_dir_all(root.join("card1")).unwrap();
    for (name, edid) in [("card1-DP-1", &monitor_edid), ("card1-HDMI-A-1", &tv_edid)] {
        let d = root.join(name);
        std::fs::create_dir_all(&d).unwrap();
        std::fs::write(d.join("status"), "connected\n").unwrap();
        std::fs::write(d.join("enabled"), "enabled\n").unwrap();
        std::fs::write(d.join("edid"), edid).unwrap();
    }
    let mut sim = monitor();
    let mut mf = read_monitor(&mut sim, &DdcRequest::default().codes(), true, &|| false);
    mf.connector = "card1-DP-1".into();
    mf.bus = Some("i2c-7".into());
    let ddc = DdcFacts { monitors: vec![mf] };
    let cec = crate::cec::CecFacts {
        adapters: vec![crate::cec::CecAdapter {
            node: "cec0".into(),
            driver: "amdgpu".into(),
            physical_address: Some(0x1100),
            logical_addresses: vec![4],
            devices: vec![
                displaycaps_model::CecDevice {
                    logical_address: 0,
                    device_type: "tv".into(),
                    physical_address: Some(0),
                    osd_name: Some("TV".into()),
                    vendor_id: None,
                    vendor: None,
                    power_status: Some("on".into()),
                    cec_version: Some("1.4".into()),
                },
                displaycaps_model::CecDevice {
                    logical_address: 5,
                    device_type: "audio_system".into(),
                    physical_address: Some(0x1000),
                    osd_name: Some("AVR".into()),
                    vendor_id: Some("0005cd".into()),
                    vendor: Some("Denon".into()),
                    power_status: Some("on".into()),
                    cec_version: None,
                },
            ],
            skipped: None,
        }],
    };
    std::fs::write(
        f.path().join("commands/ddc.json"),
        serde_json::to_vec(&ddc).unwrap(),
    )
    .unwrap();
    std::fs::write(
        f.path().join("commands/cec.json"),
        serde_json::to_vec(&cec).unwrap(),
    )
    .unwrap();
    let cmd = |name: &str, file: &str| CapturedCommand {
        name: name.into(),
        argv: vec!["(in-process)".into()],
        exit_code: Some(0),
        output_file: Some(file.into()),
        skipped: None,
    };
    let manifest = Manifest {
        format: CAPTURE_FORMAT,
        tool_version: "test".into(),
        captured_at_ms: 1_000,
        sandbox: CapturedSandbox::default(),
        file_count: 4,
        commands: vec![
            cmd(CAPTURED, "ddc.json"),
            cmd(crate::cec::CAPTURED, "cec.json"),
        ],
        redaction: vec![],
        notes: vec![],
    };
    std::fs::write(
        f.path().join("manifest.json"),
        serde_json::to_vec(&manifest).unwrap(),
    )
    .unwrap();
    f
}

fn chain(s: &displaycaps_model::Snapshot, id: &str) -> Option<SinkChainDetail> {
    let e = s.endpoints.iter().find(|e| e.id.0 == id)?;
    let l = e.layers.iter().find(|l| l.layer == LayerKind::SinkChain)?;
    match &l.detail {
        Some(LayerDetail::SinkChain(d)) => Some(d.clone()),
        _ => None,
    }
}

#[cfg_attr(windows, ignore = "the capture's paths hold ':'")]
#[test]
fn opt_ins_run_only_when_the_application_asks() {
    let f = chain_fixture();
    let root = SystemRoot::fixture(f.path()).unwrap();
    let all = ProbeScope::everything();

    // No opt-in: no DDC/CI or CEC detail anywhere.
    let s = crate::probe::probe_with(&root, &all, &crate::ProbeOptions::unbounded());
    assert!(s.endpoints.iter().any(|e| e.id.0 == "card1-DP-1"));
    assert_eq!(chain(&s, "card1-DP-1"), None);
    assert_eq!(chain(&s, "card1-HDMI-A-1"), None);

    // DDC/CI only: the monitor's features; no CEC.
    let o = crate::ProbeOptions::unbounded().with_ddc([0x10, 0x60]);
    let s = crate::probe::probe_with(&root, &all, &o);
    let d = chain(&s, "card1-DP-1").expect("detail");
    let ddc = d.ddc.and_then(|v| v.known().cloned()).expect("read");
    assert_eq!(ddc.bus, "i2c-7");
    assert_eq!(ddc.features.len(), 2);
    assert!(d.cec.is_none());
    // The TV doesn't answer DDC/CI in this capture: unknown, with the reason.
    let tv = chain(&s, "card1-HDMI-A-1").expect("detail");
    assert!(matches!(tv.ddc, Some(Value::Unknown { .. })) && tv.cec.is_none());

    // CEC only: the TV's bus, and the receiver between the PC and the TV joins the chain.
    let o = crate::ProbeOptions::unbounded().with_cec();
    let s = crate::probe::probe_with(&root, &all, &o);
    assert!(chain(&s, "card1-DP-1").is_none(), "CEC is HDMI only");
    let tv = chain(&s, "card1-HDMI-A-1").expect("detail");
    let bus = tv.cec.and_then(|v| v.known().cloned()).expect("bus");
    assert_eq!(bus.devices.len(), 2);
    let e = s
        .endpoints
        .iter()
        .find(|e| e.id.0 == "card1-HDMI-A-1")
        .unwrap();
    let devs = e.sink.as_ref().unwrap().chain.known().cloned().unwrap();
    assert!(
        devs.iter()
            .any(|d| d.kind == ChainDeviceKind::Receiver && d.evidence.contains("AVR"))
    );

    // Both opted in, but the scope leaves out the sink record: nothing is read or reported.
    let mut narrow = ProbeScope::everything();
    narrow.fields = Selection::Only(vec![FieldGroup::Identity, FieldGroup::Modes]);
    let o = crate::ProbeOptions::unbounded().with_ddc([]).with_cec();
    let s = crate::probe::probe_with(&root, &narrow, &o);
    assert!(s.endpoints.iter().all(|e| chain(&s, &e.id.0).is_none()));

    // Planning, as on the live system: no HDMI connector in scope means no CEC device is opened.
    let mut dp = ProbeScope::everything();
    dp.endpoints = Selection::Only(vec![EndpointId("card1-DP-1".into())]);
    assert!(crate::cec::wanted(&root, &dp).is_err());
    let w = crate::cec::wanted(&root, &all).expect("the TV");
    assert_eq!(
        format!("{w:?}"),
        "Wanted { phys: [4352], unaddressed: false }"
    );
    assert_eq!(
        crate::probe::chain_opt_ins(
            &narrow,
            &crate::ProbeOptions::unbounded().with_ddc([]).with_cec()
        ),
        (false, false)
    );
    assert_eq!(
        crate::probe::chain_opt_ins(&all, &crate::ProbeOptions::unbounded()),
        (false, false)
    );
    assert_eq!(
        crate::probe::chain_opt_ins(&all, &crate::ProbeOptions::unbounded().with_cec()),
        (false, true)
    );

    // Opted in, one endpoint in scope: the other gets nothing.
    let mut one = ProbeScope::everything();
    one.endpoints = Selection::Only(vec![EndpointId("card1-HDMI-A-1".into())]);
    let o = crate::ProbeOptions::unbounded().with_ddc([]).with_cec();
    let s = crate::probe::probe_with(&root, &one, &o);
    assert!(s.endpoints.iter().all(|e| e.id.0 == "card1-HDMI-A-1"));
    assert!(chain(&s, "card1-HDMI-A-1").is_some_and(|d| d.cec.is_some()));
}

#[test]
fn cec_adapters_are_listed_from_sysfs_through_the_root() {
    let f = crate::testutil::TempFixture::new("ID=debian\n");
    let bus = f.path().join("root/sys/bus/cec/devices");
    std::fs::create_dir_all(&bus).unwrap();
    for n in ["cec1", "cec0", "cecx", "cec"] {
        std::fs::create_dir_all(bus.join(n)).unwrap();
    }
    let root = SystemRoot::fixture(f.path()).unwrap();
    assert_eq!(crate::cec::nodes(&root), ["cec0", "cec1"]);
    let none = crate::testutil::TempFixture::new("ID=debian\n");
    assert!(crate::cec::nodes(&SystemRoot::fixture(none.path()).unwrap()).is_empty());
}
