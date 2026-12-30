// SPDX-License-Identifier: LGPL-2.1-or-later
// Adapted from AudioCaps v1.0.0 (commit 24ef6cd) crates/audiocaps-backends/src/cec.rs and the CEC
// part of crates/audiocaps-backends/src/assemble/sink.rs (`cec_for`); the short audio descriptor
// requests are dropped, `<Give Device Power Status>` and `<Get CEC Version>` are added, facts
// replay from fixtures, and buses attach to display endpoints by physical address.
//! CEC (opt-in): who is on the HDMI bus of a connector.
//!
//! Runs only when the application asks ([`crate::ProbeOptions::with_cec`]) and the sink chain
//! layer and the `sink` field group are in scope. Rules:
//! - only adapters the system already configured are used: an adapter without a claimed logical
//!   address is reported, never configured (claiming an address changes the bus);
//! - the file handle stays in the default mode (initiator, no follower), so nothing that other
//!   CEC users receive is taken away;
//! - only query messages are sent: polls, `<Give Physical Address>`, `<Give OSD Name>`,
//!   `<Give Device Vendor ID>`, `<Give Device Power Status>` and `<Get CEC Version>`. Nothing that
//!   switches inputs, changes power or volume, or wakes a device is sent.
//!
//! A bus attaches to the endpoint whose EDID gives the adapter's physical address (the HDMI
//! VSDB), or, with one adapter and one connected HDMI endpoint, to that endpoint. A device
//! between the PC and the TV (its physical address is upstream of the adapter's) is added to the
//! sink chain as a receiver when it is an audio system.
//!
//! A live probe reads only the adapters on the buses of connected HDMI connectors in scope (by
//! physical address); with none in scope no CEC device is opened. One read runs at a time, and
//! polling stops at the backend's deadline.

use std::collections::BTreeMap;
use std::sync::Mutex;
#[cfg(target_os = "linux")]
use std::time::Duration;
use std::time::Instant;

use serde::{Deserialize, Serialize};

use displaycaps_model::{
    CecBus, CecDevice, ChainDevice, ChainDeviceKind, Confidence, ConnectorType, Endpoint,
    LayerKind, Provenance, Source, UnknownReason, Value,
};
use displaycaps_parse::cec as pcec;
#[cfg(target_os = "linux")]
use displaycaps_parse::ids;

use crate::root::SystemRoot;

/// The captured command name that holds a fixture's CEC facts.
pub const CAPTURED: &str = "displaycaps-cec";

/// What the CEC reader found.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct CecFacts {
    /// Adapters.
    pub adapters: Vec<CecAdapter>,
}

/// One adapter.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct CecAdapter {
    /// Device node name, e.g. `cec0`.
    pub node: String,
    /// Driver.
    pub driver: String,
    /// Own physical address.
    #[serde(default)]
    pub physical_address: Option<u16>,
    /// Own logical addresses.
    #[serde(default)]
    pub logical_addresses: Vec<u8>,
    /// Devices that answered.
    #[serde(default)]
    pub devices: Vec<CecDevice>,
    /// Why the bus wasn't queried, when it wasn't.
    #[serde(default)]
    pub skipped: Option<String>,
}

/// What the CEC backend produced.
pub(crate) enum CecRead {
    /// Facts.
    Facts(CecFacts, bool),
    /// Nothing was read.
    Unreadable(UnknownReason, String),
}

/// The CEC adapters the kernel lists (`/sys/bus/cec/devices`, through `root`), without opening
/// them, the way InputCaps finds them (refinement C-22). Sysfs stays visible in a sandbox that
/// hides `/dev/cec*`, so a hidden node can be told apart from a missing adapter, and a fixture can
/// list adapters too.
pub(crate) fn nodes(root: &SystemRoot) -> Vec<String> {
    let mut v: Vec<String> = root
        .read_dir("/sys/bus/cec/devices")
        .map(|rd| {
            rd.into_iter()
                .map(|e| e.name)
                .filter(|n| {
                    n.strip_prefix("cec")
                        .is_some_and(|d| !d.is_empty() && d.bytes().all(|b| b.is_ascii_digit()))
                })
                .collect()
        })
        .unwrap_or_default();
    v.sort();
    v
}

/// The physical addresses of the connected HDMI connectors in scope (from their cached EDIDs),
/// and whether one of them has none.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(crate) struct Wanted {
    phys: Vec<u16>,
    unaddressed: bool,
}

/// Which buses a live read may query: those of connected HDMI connectors in scope. `Err` when
/// there are none, and then no CEC device is opened.
pub(crate) fn wanted(
    root: &SystemRoot,
    scope: &displaycaps_model::ProbeScope,
) -> Result<Wanted, (UnknownReason, String)> {
    let (_, conns) = crate::drm::sysfs::scan(root).map_err(|e| {
        (
            UnknownReason::ReadError,
            format!("{}: {e}", crate::drm::sysfs::CLASS),
        )
    })?;
    let mut w = Wanted::default();
    let mut any = false;
    for c in conns.iter().filter(|c| {
        c.status == Some(displaycaps_model::ConnectionStatus::Connected)
            && c.kind.starts_with("HDMI")
            && crate::drm::connector_in_scope(scope, c)
    }) {
        any = true;
        match root
            .read(&c.edid_path())
            .ok()
            .and_then(|e| edid_physical_address(&e))
        {
            Some(p) => w.phys.push(p),
            None => w.unaddressed = true,
        }
    }
    if any {
        Ok(w)
    } else {
        Err((
            UnknownReason::NotExposed,
            "no connected HDMI connector in scope".into(),
        ))
    }
}

/// Reads the facts: replayed from a fixture, or live for the buses in `wanted`. `requested` is
/// the application's opt-in.
pub(crate) fn read(
    root: &SystemRoot,
    requested: bool,
    wanted: Option<&Wanted>,
    deadline: Option<Instant>,
    sandboxed: bool,
) -> CecRead {
    if !requested {
        return CecRead::Unreadable(
            UnknownReason::NotRequested,
            "the application has not asked for CEC".into(),
        );
    }
    match root {
        SystemRoot::Fixture(_) => match root.captured_command(CAPTURED) {
            Some((_, Some(bytes))) => match serde_json::from_slice::<CecFacts>(&bytes) {
                Ok(f) => CecRead::Facts(f, false),
                Err(e) => CecRead::Unreadable(UnknownReason::ParseError, e.to_string()),
            },
            _ => CecRead::Unreadable(
                UnknownReason::NotExposed,
                "the capture has no CEC facts".into(),
            ),
        },
        SystemRoot::Live => match read_live_for(wanted, deadline, sandboxed) {
            Ok(f) => CecRead::Facts(f, true),
            Err((r, d)) => CecRead::Unreadable(r, d),
        },
    }
}

/// One read at a time in the process.
static BUSY: Mutex<()> = Mutex::new(());

/// Reads every configured CEC adapter (`displaycaps cec-facts` and the capture tool).
pub fn read_live() -> Result<CecFacts, (UnknownReason, String)> {
    let sandboxed =
        crate::environment::sandboxed(&SystemRoot::Live, &crate::environment::Env::Process);
    read_live_for(None, None, sandboxed)
}

/// Reads the configured adapters in `wanted` (all with `None`), stopping at `deadline`.
/// `sandboxed` is the environment layer's verdict, which words the answer when there is no node.
fn read_live_for(
    wanted: Option<&Wanted>,
    deadline: Option<Instant>,
    sandboxed: bool,
) -> Result<CecFacts, (UnknownReason, String)> {
    let nodes = nodes(&SystemRoot::Live);
    if nodes.is_empty() {
        return Err((
            UnknownReason::NotExposed,
            "no CEC adapter (/sys/bus/cec/devices); most desktop GPUs have none".into(),
        ));
    }
    // The opt-ins open device nodes directly; SystemRoot refuses /dev by design.
    if !nodes
        .iter()
        .any(|n| std::path::Path::new(&format!("/dev/{n}")).exists())
    {
        let list = nodes.join(", ");
        return Err(if sandboxed {
            (
                UnknownReason::NotGranted,
                format!(
                    "the kernel lists {list} but the sandbox has no /dev/cec* (Flatpak needs --device=all)"
                ),
            )
        } else {
            (
                UnknownReason::NotExposed,
                format!("the kernel lists {list} but /dev has no node for it"),
            )
        });
    }
    let _g = BUSY.try_lock().map_err(|_| {
        (
            UnknownReason::Timeout,
            "another CEC read in this process is still running".to_string(),
        )
    })?;
    let single = nodes.len() == 1;
    let mut f = CecFacts::default();
    for n in nodes {
        f.adapters.push(read_adapter(&n, wanted, single, deadline));
    }
    Ok(f)
}

#[cfg(target_os = "linux")]
fn read_adapter(
    node: &str,
    wanted: Option<&Wanted>,
    single: bool,
    deadline: Option<Instant>,
) -> CecAdapter {
    use cec_linux::{CecDevice as Dev, CecLogicalAddress as La, CecOpcode as Op};
    let mut a = CecAdapter {
        node: node.to_string(),
        ..CecAdapter::default()
    };
    let dev = match Dev::open(format!("/dev/{node}")) {
        Ok(d) => d,
        Err(e) => {
            a.skipped = Some(format!("open failed: {e}"));
            return a;
        }
    };
    if let Ok(c) = dev.get_capas() {
        a.driver = c.driver().to_string();
    }
    a.physical_address = dev
        .get_phys()
        .ok()
        .map(|p| p.to_num())
        .filter(|p| *p != 0xffff);
    let log = match dev.get_log() {
        Ok(l) => l,
        Err(e) => {
            a.skipped = Some(format!("no logical addresses: {e}"));
            return a;
        }
    };
    a.logical_addresses = log.addresses().iter().map(|l| *l as u8).collect();
    if let Some(w) = wanted {
        let ours = match a.physical_address {
            Some(p) => w.phys.contains(&p) || (w.unaddressed && single),
            None => single,
        };
        if !ours {
            a.skipped = Some("not the bus of a connector in scope".into());
            return a;
        }
    }
    let Some(&from) = log.addresses().first() else {
        a.skipped = Some(
            "the adapter has no logical address; not configuring it (that would change the bus)"
                .into(),
        );
        return a;
    };
    const ALL: [La; 15] = [
        La::Tv,
        La::Record1,
        La::Record2,
        La::Tuner1,
        La::Playback1,
        La::Audiosystem,
        La::Tuner2,
        La::Tuner3,
        La::Playback2,
        La::Record3,
        La::Tuner4,
        La::Playback3,
        La::Backup1,
        La::Backup2,
        La::Specific,
    ];
    for to in ALL {
        if deadline.is_some_and(|d| Instant::now() >= d) {
            a.skipped = Some("CEC backend deadline".into());
            break;
        }
        if log.addresses().contains(&to) || dev.transmit_poll(from, to).is_err() {
            continue;
        }
        let la = to as u8;
        let ask = |op: Op, reply: Op| {
            let r = dev.request_data(from, to, op, b"", reply).ok();
            std::thread::sleep(Duration::from_millis(20));
            r
        };
        let phys = ask(Op::GivePhysicalAddr, Op::ReportPhysicalAddr)
            .and_then(|p| pcec::physical_address(&p));
        let osd = ask(Op::GiveOsdName, Op::SetOsdName).and_then(|p| pcec::osd_name(&p));
        let vendor =
            ask(Op::GiveDeviceVendorId, Op::DeviceVendorId).and_then(|p| pcec::vendor_id(&p));
        let power = ask(Op::GiveDevicePowerStatus, Op::ReportPowerStatus)
            .and_then(|p| pcec::power_status(&p));
        let version = ask(Op::GetCecVersion, Op::CecVersion).and_then(|p| pcec::cec_version(&p));
        a.devices.push(CecDevice {
            logical_address: la,
            device_type: pcec::device_type(la).into(),
            physical_address: phys,
            osd_name: osd,
            vendor_id: vendor.map(|v| format!("{v:06x}")),
            vendor: vendor.and_then(ids::cec_vendor).map(String::from),
            power_status: power.map(String::from),
            cec_version: version.map(String::from),
        });
    }
    a
}

/// The kernel's CEC devices exist on Linux only, so there is no node to read elsewhere.
#[cfg(not(target_os = "linux"))]
fn read_adapter(node: &str, _: Option<&Wanted>, _: bool, _: Option<Instant>) -> CecAdapter {
    CecAdapter {
        node: node.to_string(),
        skipped: Some("CEC devices exist on Linux only".into()),
        ..CecAdapter::default()
    }
}

/// The CEC physical address an EDID gives the PC (its HDMI VSDB).
pub(crate) fn edid_physical_address(raw: &[u8]) -> Option<u16> {
    let e = displaycaps_parse::edid::parse_edid(raw).ok()?;
    e.cta
        .iter()
        .find_map(|c| c.hdmi.map(|h| h.physical_address))
        .filter(|p| *p != 0xffff && *p != 0)
}

fn is_hdmi(e: &Endpoint) -> bool {
    matches!(e.connector.known(), Some(ConnectorType::Hdmi))
}

fn connected(e: &Endpoint) -> bool {
    matches!(
        e.status.known(),
        Some(displaycaps_model::ConnectionStatus::Connected)
    )
}

/// Adds the CEC bus to the sink chain layer of each connected HDMI endpoint; `edids` maps
/// endpoint ids to their raw EDIDs. Does nothing when the opt-in wasn't made.
pub(crate) fn attach(
    eps: &mut [Endpoint],
    read: &CecRead,
    edids: &BTreeMap<String, Vec<u8>>,
    now: u64,
) {
    let (facts, live) = match read {
        CecRead::Unreadable(UnknownReason::NotRequested, _) => return,
        CecRead::Unreadable(reason, detail) => {
            for e in eps.iter_mut().filter(|e| connected(e) && is_hdmi(e)) {
                if let Some(d) = crate::ddc::chain_detail(e) {
                    d.cec = Some(Value::unknown(*reason, Some(detail.clone())));
                }
            }
            return;
        }
        CecRead::Facts(f, live) => (f, *live),
    };
    let usable: Vec<&CecAdapter> = facts
        .adapters
        .iter()
        .filter(|a| a.skipped.is_none())
        .collect();
    let hdmi: Vec<String> = eps
        .iter()
        .filter(|e| connected(e) && is_hdmi(e))
        .map(|e| e.id.0.clone())
        .collect();
    for e in eps.iter_mut().filter(|e| connected(e) && is_hdmi(e)) {
        let phys = edids.get(&e.id.0).and_then(|r| edid_physical_address(r));
        let adapter = usable
            .iter()
            .find(|a| phys.is_some() && a.physical_address == phys)
            .or_else(|| {
                // One adapter and one HDMI endpoint, when either lacks an address to compare.
                (usable.len() == 1
                    && hdmi.len() == 1
                    && (phys.is_none() || usable[0].physical_address.is_none()))
                .then(|| &usable[0])
            })
            .copied();
        let Some(a) = adapter else {
            let why = facts
                .adapters
                .iter()
                .find_map(|a| a.skipped.clone())
                .unwrap_or_else(|| "no CEC adapter on this connector".into());
            // A node that exists but can't be opened is a permission matter (a strict snap has
            // no interface for /dev/cec*; Flatpak needs --device=all).
            let reason = if why.contains("os error 1)") || why.contains("os error 13)") {
                UnknownReason::NotGranted
            } else {
                UnknownReason::NotExposed
            };
            if let Some(d) = crate::ddc::chain_detail(e) {
                d.cec = Some(Value::unknown(reason, Some(why)));
            }
            continue;
        };
        let src = if live {
            Source::api("linux-cec", format!("/dev/{}", a.node))
        } else {
            Source::command(CAPTURED)
        };
        let p = Provenance {
            layer: LayerKind::SinkChain,
            source: src,
            read_at_ms: now,
        };
        // A device upstream of the adapter (between the PC and the TV) passes video through.
        let between: Vec<ChainDevice> = a
            .physical_address
            .map(|own| {
                a.devices
                    .iter()
                    .filter(|d| {
                        d.device_type == "audio_system"
                            && d.physical_address
                                .is_some_and(|dp| dp != 0 && pcec::is_upstream_of(dp, own))
                    })
                    .map(|d| ChainDevice {
                        kind: ChainDeviceKind::Receiver,
                        identity: None,
                        confidence: Confidence::Inferred,
                        evidence: format!(
                            "CEC: {} ({}) at {}, upstream of this connector's {}",
                            d.osd_name.as_deref().unwrap_or("unnamed"),
                            d.device_type,
                            d.physical_address
                                .map(pcec::format_physical_address)
                                .unwrap_or_default(),
                            pcec::format_physical_address(own)
                        ),
                    })
                    .collect()
            })
            .unwrap_or_default();
        if !between.is_empty()
            && let Some(s) = &mut e.sink
        {
            let mut chain = s.chain.known().cloned().unwrap_or_default();
            if !chain.iter().any(|c| c.kind == ChainDeviceKind::Receiver) {
                chain.extend(between);
                s.chain = Value::inferred(chain, p.clone());
            }
        }
        if let Some(d) = crate::ddc::chain_detail(e) {
            d.cec = Some(Value::measured(
                CecBus {
                    adapter: a.driver.clone(),
                    physical_address: a.physical_address,
                    own_logical_addresses: a.logical_addresses.clone(),
                    devices: a.devices.clone(),
                },
                p,
            ));
        }
    }
}

/// Fuzzing entry: facts JSON through the layer for two HDMI endpoints.
pub(crate) fn fuzz(data: &[u8]) {
    let Ok(f) = serde_json::from_slice::<CecFacts>(data) else {
        return;
    };
    let mut eps: Vec<Endpoint> = ["card1-HDMI-A-1", "card1-HDMI-A-2"]
        .iter()
        .map(|id| {
            let mut e = crate::ddc::tests_support::endpoint(id);
            e.connector = Value::measured(
                ConnectorType::Hdmi,
                Provenance {
                    layer: LayerKind::SinkChain,
                    source: Source::derived("fuzz"),
                    read_at_ms: 0,
                },
            );
            e
        })
        .collect();
    attach(&mut eps, &CecRead::Facts(f, false), &BTreeMap::new(), 0);
}
