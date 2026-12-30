// SPDX-License-Identifier: LGPL-2.1-or-later
//! DDC/CI (opt-in): VCP features of the monitors in scope, read with Get VCP Feature, and,
//! as a second opt-in, their capabilities strings.
//!
//! Runs only when the application asks ([`crate::ProbeOptions::with_ddc`]) and the sink chain
//! layer and the `sink` field group are in scope; otherwise nothing here runs and the sink chain
//! layer carries no DDC/CI detail. Then, for each connected external connector in scope:
//! - the I2C bus is the one the kernel links from the connector (`ddc`, or the DP AUX channel's
//!   `i2c-N` child). When the GPU's driver links none (the proprietary NVIDIA driver), the bus is
//!   found among the GPU's own I2C adapters (never the motherboard's SMBus) by reading EDID block
//!   0 at 0x50 on each once and matching it to the connector's cached EDID; exactly one must
//!   match, else the connector is `unknown`;
//! - DDC/CI goes to address 0x37 only, and only read requests are sent (Get VCP Feature,
//!   Capabilities Request), with the standard's delays and three tries each;
//! - a monitor that doesn't answer (DDC/CI off in its menu, or a TV) is `unknown` after the first
//!   feature, so a probe doesn't wait out every feature; a monitor in power saving (DPMS off) is
//!   left alone (`would_disturb`), since DDC/CI traffic may wake it.
//!
//! One read runs at a time in the process (a second probe meanwhile gets `timeout`), so two
//! probes never interleave transactions on a bus, and the reader stops sending at the backend's
//! deadline.
//! Nothing is kept between probes: the values (brightness, input) change. A fixture replays the
//! facts a capture saved (`commands/displaycaps-ddc.json`).

#[cfg(target_os = "linux")]
mod i2c;
/// The kernel's I2C devices exist on Linux only.
#[cfg(not(target_os = "linux"))]
mod i2c {
    use std::io;
    use std::time::Duration;

    use super::Wire;

    fn none<T>() -> io::Result<T> {
        Err(io::Error::new(
            io::ErrorKind::Unsupported,
            "I2C devices exist on Linux only",
        ))
    }

    pub(super) struct Bus;

    impl Bus {
        pub(super) fn open(_: &str) -> io::Result<Self> {
            none()
        }
    }

    pub(super) fn read_edid_block0(_: &str) -> io::Result<Vec<u8>> {
        none()
    }

    impl Wire for Bus {
        fn write(&mut self, _: &[u8]) -> io::Result<()> {
            none()
        }
        fn read(&mut self, _: usize) -> io::Result<Vec<u8>> {
            none()
        }
        fn wait(&mut self, _: Duration) {}
    }
}
#[cfg(test)]
mod tests;

use std::io;
use std::sync::{Mutex, mpsc};
use std::time::{Duration, Instant};

use serde::{Deserialize, Serialize};

use displaycaps_model::{
    ConnectionStatus, DdcCapabilities, DdcInfo, Endpoint, EndpointClass, FieldGroup, LayerDetail,
    LayerKind, ProbeScope, Provenance, SinkChainDetail, Source, UnknownReason, Value,
    VcpCapability, VcpReading, VcpResult,
};
use displaycaps_parse::ddc as p;

use crate::root::SystemRoot;
use crate::runtime::DdcRequest;

/// The captured command name that holds a fixture's DDC/CI facts.
pub const CAPTURED: &str = "displaycaps-ddc";

/// A wire to one monitor's DDC/CI address.
pub(crate) trait Wire {
    /// One I2C write transaction.
    fn write(&mut self, bytes: &[u8]) -> io::Result<()>;
    /// One I2C read transaction of up to `len` bytes.
    fn read(&mut self, len: usize) -> io::Result<Vec<u8>>;
    /// Waits as the standard asks between a request and its reply, and between requests.
    fn wait(&mut self, d: Duration);
}

/// What the live reader saw, saved by captures and replayed by fixtures.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct DdcFacts {
    /// One entry per connector read.
    pub monitors: Vec<MonitorFacts>,
}

/// One connector.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct MonitorFacts {
    /// Connector, e.g. `card1-DP-2`.
    pub connector: String,
    /// I2C bus, e.g. `i2c-5`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub bus: Option<String>,
    /// The kernel links no bus to the connector; this one was found by its EDID.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub bus_matched_by_edid: bool,
    /// Why the monitor couldn't be read at all.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<Failure>,
    /// Each feature asked for.
    #[serde(default)]
    pub features: Vec<FeatureFacts>,
    /// The capabilities string, when asked for.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub capabilities: Option<CapsFacts>,
}

/// Why a monitor wasn't read.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Failure {
    /// Reason.
    pub reason: UnknownReason,
    /// Detail.
    pub detail: String,
}

/// One feature: the last reply's bytes, or the error.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct FeatureFacts {
    /// VCP code.
    pub code: u8,
    /// The reply as read (parsed when the snapshot is assembled).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reply: Option<Vec<u8>>,
    /// An I/O error instead of a reply.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
}

/// The capabilities string, or why it wasn't read.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CapsFacts {
    /// The string.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub text: Option<String>,
    /// Why it couldn't be read (whole or in part).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
}

/// What the DDC/CI backend produced.
pub(crate) enum DdcRead {
    /// Facts.
    Facts(DdcFacts),
    /// Nothing was read.
    Unreadable(UnknownReason, String),
}

/// How the backend gets its facts.
pub(crate) enum Access {
    /// Facts already known (a fixture) or a reason none will be.
    Done(DdcRead),
    /// Read live.
    Live(LivePlan),
}

/// Where a connector's DDC/CI bus is.
#[derive(Debug, Clone, PartialEq, Eq)]
enum BusPlan {
    /// The bus the kernel links from the connector.
    Linked(String),
    /// The GPU links none: the one of its own buses whose EDID (block 0) is this one.
    Match {
        candidates: Vec<String>,
        edid: Vec<u8>,
    },
}

/// One connector to read.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Target {
    connector: String,
    bus: Result<BusPlan, Failure>,
}

/// The live read's inputs.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct LivePlan {
    sandboxed: bool,
    targets: Vec<Target>,
    codes: Vec<u8>,
    capabilities: bool,
}

/// Whether the opt-in may run for `scope`: the sink chain layer and the sink record.
pub(crate) fn in_scope(scope: &ProbeScope) -> bool {
    scope.layers.includes(&LayerKind::SinkChain) && scope.fields.includes(&FieldGroup::Sink)
}

/// Internal panels have no DDC/CI.
fn external(kind: &str) -> bool {
    !matches!(
        kind,
        "eDP" | "LVDS" | "DSI" | "DPI" | "Virtual" | "Writeback"
    )
}

/// The bus the kernel links from a connector.
fn bus_of(root: &SystemRoot, dir: &str) -> Option<String> {
    if let Ok(l) = root.read_link(&format!("{dir}/ddc"))
        && let Some(b) = l.rsplit('/').next().filter(|b| b.starts_with("i2c-"))
    {
        return Some(b.to_string());
    }
    // DP: the AUX channel's I2C adapter is the connector's child.
    let kids: Vec<String> = root
        .read_dir(dir)
        .map(|es| {
            es.into_iter()
                .map(|e| e.name)
                .filter(|n| {
                    n.strip_prefix("i2c-")
                        .is_some_and(|d| d.parse::<u32>().is_ok())
                })
                .collect()
        })
        .unwrap_or_default();
    match kids.as_slice() {
        [one] => Some(one.clone()),
        _ => None,
    }
}

/// The I2C buses that are the GPU's own (adapters directly under its PCI device): never the
/// motherboard's SMBus, which carries memory-module EEPROMs at the EDID's address.
fn gpu_buses(root: &SystemRoot, pci_slot: &str) -> Vec<String> {
    let mut v: Vec<String> = root
        .read_dir("/sys/class/i2c-dev")
        .map(|es| {
            es.into_iter()
                .map(|e| e.name)
                .filter(|n| {
                    root.read_link(&format!("/sys/class/i2c-dev/{n}"))
                        .is_ok_and(|l| l.contains(&format!("/{pci_slot}/{n}/")))
                })
                .collect()
        })
        .unwrap_or_default();
    v.sort_by_key(|n| {
        n.trim_start_matches("i2c-")
            .parse::<u32>()
            .unwrap_or(u32::MAX)
    });
    v
}

fn sandboxed(root: &SystemRoot) -> bool {
    root.exists("/.flatpak-info") || std::env::var_os("SNAP").is_some()
}

/// Plans the read. `request` is the application's opt-in.
pub(crate) fn access(
    root: &SystemRoot,
    scope: &ProbeScope,
    request: Option<&DdcRequest>,
) -> Access {
    let Some(req) = request else {
        return Access::Done(DdcRead::Unreadable(
            UnknownReason::NotRequested,
            "the application has not asked for DDC/CI".into(),
        ));
    };
    if let SystemRoot::Fixture(_) = root {
        return Access::Done(match root.captured_command(CAPTURED) {
            Some((_, Some(bytes))) => match serde_json::from_slice::<DdcFacts>(&bytes) {
                Ok(f) => DdcRead::Facts(f),
                Err(e) => DdcRead::Unreadable(UnknownReason::ParseError, e.to_string()),
            },
            _ => DdcRead::Unreadable(
                UnknownReason::NotExposed,
                "the capture has no DDC/CI facts".into(),
            ),
        });
    }
    let (cards, conns) = match crate::drm::sysfs::scan(root) {
        Ok(x) => x,
        Err(e) => {
            return Access::Done(DdcRead::Unreadable(
                UnknownReason::ReadError,
                format!("{}: {e}", crate::drm::sysfs::CLASS),
            ));
        }
    };
    let targets = conns
        .iter()
        .filter(|c| c.status == Some(ConnectionStatus::Connected) && external(&c.kind))
        .filter(|c| crate::drm::connector_in_scope(scope, c))
        .map(|c| Target {
            connector: c.name.clone(),
            bus: plan_bus(root, c, &cards),
        })
        .collect();
    Access::Live(LivePlan {
        sandboxed: sandboxed(root),
        targets,
        codes: req.codes(),
        capabilities: req.capabilities,
    })
}

fn plan_bus(
    root: &SystemRoot,
    c: &crate::drm::sysfs::SysConnector,
    cards: &[crate::drm::sysfs::SysCard],
) -> Result<BusPlan, Failure> {
    // A monitor in power saving may wake for DDC/CI traffic: what is on screen would change.
    if root
        .read_string(&format!("{}/dpms", c.dir()))
        .is_ok_and(|d| d.trim() == "Off")
    {
        return Err(Failure {
            reason: UnknownReason::WouldDisturb,
            detail: "the monitor is in power saving (DPMS off); DDC/CI could wake it".into(),
        });
    }
    // Device nodes are never looked at here (readers don't touch /dev): opening the bus says
    // whether its node exists and may be opened.
    if let Some(b) = bus_of(root, &c.dir()) {
        return Ok(BusPlan::Linked(b));
    }
    let no_bus = || Failure {
        reason: UnknownReason::NotExposed,
        detail: "the kernel links no DDC bus to this connector".into(),
    };
    let slot = cards
        .iter()
        .find(|k| k.name == c.card)
        .and_then(|k| k.pci_slot.clone())
        .ok_or_else(no_bus)?;
    let candidates = gpu_buses(root, &slot);
    if candidates.is_empty() {
        return Err(no_bus());
    }
    let edid = root
        .read(&c.edid_path())
        .ok()
        .filter(|e| e.len() >= 128)
        .ok_or_else(|| Failure {
            reason: UnknownReason::NotExposed,
            detail: "the kernel links no DDC bus to this connector and has no EDID cached to \
                     find it by"
                .into(),
        })?;
    Ok(BusPlan::Match {
        candidates,
        edid: edid[..128].to_vec(),
    })
}

/// One read at a time in the process.
static BUSY: Mutex<()> = Mutex::new(());

/// Starts the live read on its own thread; it stops sending at `deadline`.
pub(crate) fn start_live(plan: LivePlan, deadline: Option<Instant>) -> mpsc::Receiver<DdcRead> {
    let (tx, rx) = mpsc::channel();
    let spawned = std::thread::Builder::new()
        .name("displaycaps-ddc".into())
        .spawn(move || {
            let r = match read_live(&plan, deadline) {
                Ok(f) => DdcRead::Facts(f),
                Err(f) => DdcRead::Unreadable(f.reason, f.detail),
            };
            let _ = tx.send(r);
        });
    if let Err(e) = spawned {
        let (tx, rx2) = mpsc::channel();
        let _ = tx.send(DdcRead::Unreadable(
            UnknownReason::ReadError,
            format!("can't start the DDC/CI reader: {e}"),
        ));
        return rx2;
    }
    rx
}

/// Matches the targets that need it to their buses: each candidate bus's EDID block 0 is read
/// once, and a target gets the bus whose block equals its cached EDID's, when exactly one does.
fn resolve(
    targets: &[Target],
    past: &dyn Fn() -> bool,
    read_block: &mut dyn FnMut(&str) -> io::Result<Vec<u8>>,
    sandboxed: bool,
) -> Vec<Result<(String, bool), Failure>> {
    let linked: Vec<&str> = targets
        .iter()
        .filter_map(|t| match &t.bus {
            Ok(BusPlan::Linked(b)) => Some(b.as_str()),
            _ => None,
        })
        .collect();
    let mut blocks: std::collections::BTreeMap<String, Result<Vec<u8>, Failure>> =
        Default::default();
    targets
        .iter()
        .map(|t| match &t.bus {
            Err(f) => Err(f.clone()),
            Ok(BusPlan::Linked(b)) => Ok((b.clone(), false)),
            Ok(BusPlan::Match { candidates, edid }) => {
                let mut hits = vec![];
                let mut denied: Option<Failure> = None;
                for b in candidates.iter().filter(|b| !linked.contains(&b.as_str())) {
                    if !blocks.contains_key(b) {
                        if past() {
                            return Err(deadline_failure());
                        }
                        let r = read_block(&format!("/dev/{b}"))
                            .map_err(|e| open_failure(b, &e, sandboxed));
                        blocks.insert(b.clone(), r);
                    }
                    match blocks.get(b) {
                        Some(Ok(x)) if x.as_slice() == edid.as_slice() => hits.push(b.clone()),
                        Some(Err(f))
                            if matches!(
                                f.reason,
                                UnknownReason::NotGranted | UnknownReason::PermissionDenied
                            ) =>
                        {
                            denied.get_or_insert_with(|| f.clone());
                        }
                        _ => {}
                    }
                }
                if hits.is_empty()
                    && let Some(f) = denied
                {
                    return Err(f);
                }
                match hits.as_slice() {
                    [one] => Ok((one.clone(), true)),
                    [] => Err(Failure {
                        reason: UnknownReason::NotExposed,
                        detail: "the kernel links no DDC bus to this connector, and none of the \
                                 GPU's I2C buses answers with this monitor's EDID"
                            .into(),
                    }),
                    many => Err(Failure {
                        reason: UnknownReason::NotExposed,
                        detail: format!(
                            "{} of the GPU's I2C buses carry this monitor's EDID (identical \
                             monitors); can't tell which is this one",
                            many.len()
                        ),
                    }),
                }
            }
        })
        .collect()
}

fn deadline_failure() -> Failure {
    Failure {
        reason: UnknownReason::Timeout,
        detail: "DDC/CI backend deadline".into(),
    }
}

/// Reads every target, one bus per thread. Fails when another read is in progress.
pub(crate) fn read_live(plan: &LivePlan, deadline: Option<Instant>) -> Result<DdcFacts, Failure> {
    let _g = BUSY.try_lock().map_err(|_| Failure {
        reason: UnknownReason::Timeout,
        detail: "another DDC/CI read in this process is still running".into(),
    })?;
    let past = move || deadline.is_some_and(|d| Instant::now() >= d);
    let buses = resolve(
        &plan.targets,
        &past,
        &mut |dev| i2c::read_edid_block0(dev),
        plan.sandboxed,
    );
    let monitors = std::thread::scope(|s| {
        let hs: Vec<_> = plan
            .targets
            .iter()
            .zip(buses)
            .map(|(t, bus)| {
                s.spawn(move || {
                    let mut m = match &bus {
                        Err(f) => MonitorFacts::failed(f.clone()),
                        Ok((b, _)) => match i2c::Bus::open(&format!("/dev/{b}")) {
                            Ok(mut w) => {
                                read_monitor(&mut w, &plan.codes, plan.capabilities, &past)
                            }
                            Err(e) => MonitorFacts::failed(open_failure(b, &e, plan.sandboxed)),
                        },
                    };
                    m.connector = t.connector.clone();
                    if let Ok((b, matched)) = bus {
                        m.bus = Some(b);
                        m.bus_matched_by_edid = matched;
                    }
                    m
                })
            })
            .collect();
        hs.into_iter()
            .filter_map(|h| h.join().ok())
            .collect::<Vec<_>>()
    });
    Ok(DdcFacts { monitors })
}

impl MonitorFacts {
    fn failed(f: Failure) -> Self {
        Self {
            connector: String::new(),
            bus: None,
            bus_matched_by_edid: false,
            error: Some(f),
            features: vec![],
            capabilities: None,
        }
    }
}

fn open_failure(bus: &str, e: &io::Error, sandboxed: bool) -> Failure {
    let reason = match e.raw_os_error() {
        Some(1 | 13) => {
            crate::access::refused_reason(&format!("/dev/{bus}"), crate::access::Want::ReadWrite)
        }
        Some(2) if sandboxed => UnknownReason::NotGranted,
        Some(2 | 6 | 19) => UnknownReason::NotExposed,
        _ => UnknownReason::ReadError,
    };
    let detail = match e.raw_os_error() {
        Some(16) => format!("/dev/{bus}: a kernel driver holds the address"),
        Some(1 | 13) if reason == UnknownReason::NotGranted => {
            format!("/dev/{bus}: refused by the sandbox (a snap needs the i2c interface)")
        }
        Some(1 | 13) => format!("/dev/{bus}: no permission (the i2c group, or a udev rule)"),
        Some(2) if sandboxed => format!(
            "no /dev/{bus} in the sandbox (Flatpak needs --device=all; a snap the i2c interface)"
        ),
        Some(2) => format!("no /dev/{bus} (the i2c-dev module isn't loaded)"),
        _ => format!("/dev/{bus}: {e}"),
    };
    Failure { reason, detail }
}

/// Delay between a Get VCP request and reading its reply (DDC/CI: 40 ms).
const VCP_REPLY_DELAY: Duration = Duration::from_millis(40);
/// Delay between a capabilities request and its reply (50 ms).
const CAPS_REPLY_DELAY: Duration = Duration::from_millis(50);
/// Delay between transactions (50 ms).
const GAP: Duration = Duration::from_millis(50);
/// Attempts per request.
const ATTEMPTS: usize = 3;
/// Most capabilities fragments read (32 bytes each), against a monitor that never ends.
const MAX_FRAGMENTS: usize = 64;

/// Whether an I/O error means nothing answered at 0x37.
fn no_answer(e: &io::Error) -> bool {
    matches!(e.raw_os_error(), Some(5 | 6 | 110 | 121))
}

/// Reads one monitor over `wire`: each feature in `codes`, then the capabilities string.
pub(crate) fn read_monitor(
    wire: &mut dyn Wire,
    codes: &[u8],
    caps: bool,
    past: &dyn Fn() -> bool,
) -> MonitorFacts {
    let mut m = MonitorFacts::failed(deadline_failure());
    m.error = None;
    for &code in codes {
        if past() {
            m.features.push(FeatureFacts {
                code,
                reply: None,
                error: Some("DDC/CI backend deadline".into()),
            });
            continue;
        }
        let f = read_feature(wire, code);
        // Nothing at 0x37 from the start: don't wait out every feature.
        if m.features.is_empty()
            && let Some(e) = &f.error
            && e.starts_with("no answer")
        {
            m.error = Some(Failure {
                reason: UnknownReason::NotExposed,
                detail: "the monitor doesn't answer DDC/CI (turned off in its menu, or not \
                         supported)"
                    .into(),
            });
            return m;
        }
        m.features.push(f);
    }
    if caps {
        m.capabilities = Some(read_capabilities(wire, past));
    }
    m
}

fn read_feature(wire: &mut dyn Wire, code: u8) -> FeatureFacts {
    let req = p::get_vcp_request(code);
    let mut last: Result<Vec<u8>, String> = Err("not asked".into());
    for _ in 0..ATTEMPTS {
        last = match wire.write(&req) {
            Err(e) if no_answer(&e) => Err(format!("no answer: {e}")),
            Err(e) => Err(e.to_string()),
            Ok(()) => {
                wire.wait(VCP_REPLY_DELAY);
                wire.read(p::VCP_REPLY_LEN).map_err(|e| e.to_string())
            }
        };
        wire.wait(GAP);
        match &last {
            // A value or "unsupported" ends it; the null message (busy, or no such feature) and
            // bad replies are asked again.
            Ok(b) if p::parse_vcp_reply(code, b).is_ok() => break,
            Err(e) if e.starts_with("no answer") => break,
            _ => {}
        }
    }
    match last {
        Ok(b) => FeatureFacts {
            code,
            reply: Some(b),
            error: None,
        },
        Err(e) => FeatureFacts {
            code,
            reply: None,
            error: Some(e),
        },
    }
}

fn read_capabilities(wire: &mut dyn Wire, past: &dyn Fn() -> bool) -> CapsFacts {
    let mut text: Vec<u8> = vec![];
    let mut offset: u16 = 0;
    for _ in 0..MAX_FRAGMENTS {
        if past() {
            return CapsFacts {
                text: (!text.is_empty()).then(|| String::from_utf8_lossy(&text).into_owned()),
                error: Some(format!("at offset {offset}: DDC/CI backend deadline")),
            };
        }
        let req = p::capabilities_request(offset);
        let mut got: Result<Vec<u8>, String> = Err("not asked".into());
        for _ in 0..ATTEMPTS {
            got = wire.write(&req).map_err(|e| e.to_string()).and_then(|()| {
                wire.wait(CAPS_REPLY_DELAY);
                let b = wire.read(p::CAPS_REPLY_LEN).map_err(|e| e.to_string())?;
                p::parse_capabilities_fragment(offset, &b).map_err(|e| e.to_string())
            });
            wire.wait(GAP);
            if got.is_ok() {
                break;
            }
        }
        match got {
            Ok(d) if d.is_empty() => {
                return CapsFacts {
                    text: Some(String::from_utf8_lossy(&text).into_owned()),
                    error: None,
                };
            }
            Ok(d) => {
                // Some monitors end the string with a NUL instead of an empty fragment.
                let end = d.contains(&0);
                text.extend(d.iter().take_while(|b| **b != 0));
                offset = offset.saturating_add(d.len() as u16);
                if end {
                    return CapsFacts {
                        text: Some(String::from_utf8_lossy(&text).into_owned()),
                        error: None,
                    };
                }
            }
            Err(e) => {
                return CapsFacts {
                    text: (!text.is_empty()).then(|| String::from_utf8_lossy(&text).into_owned()),
                    error: Some(format!("at offset {offset}: {e}")),
                };
            }
        }
    }
    CapsFacts {
        text: Some(String::from_utf8_lossy(&text).into_owned()),
        error: Some(format!("no end after {MAX_FRAGMENTS} fragments")),
    }
}

/// The current facts of the live system (the capture tool and `displaycaps ddc-facts`), for the
/// connectors in `scope`.
pub fn live_facts(scope: &ProbeScope, request: &DdcRequest) -> Result<DdcFacts, String> {
    match access(&SystemRoot::Live, scope, Some(request)) {
        Access::Live(plan) => read_live(&plan, None).map_err(|f| f.detail),
        Access::Done(DdcRead::Facts(f)) => Ok(f),
        Access::Done(DdcRead::Unreadable(_, d)) => Err(d),
    }
}

fn prov(source: Source, now: u64) -> Provenance {
    Provenance {
        layer: LayerKind::SinkChain,
        source,
        read_at_ms: now,
    }
}

fn reading(f: Option<&FeatureFacts>, code: u8) -> VcpReading {
    let result = match f {
        None => VcpResult::Failed {
            detail: "not in the capture".into(),
        },
        Some(FeatureFacts { reply: Some(b), .. }) => match p::parse_vcp_reply(code, b) {
            Ok(p::VcpReply::Unsupported) => VcpResult::Unsupported,
            // All four value bytes 0: monitors answer this way for a feature they lack (ddcutil
            // reads it the same way).
            Ok(p::VcpReply::Value {
                current: 0,
                maximum: 0,
                ..
            }) => VcpResult::Unsupported,
            Ok(p::VcpReply::Value {
                current, maximum, ..
            }) => VcpResult::Value {
                current,
                maximum,
                meaning: p::value_meaning(code, current),
            },
            // The null message to Get VCP: most monitors send it for a feature they lack.
            Err(p::ReplyError::Null) => VcpResult::Unsupported,
            Err(e) => VcpResult::Failed {
                detail: e.to_string(),
            },
        },
        Some(f) => VcpResult::Failed {
            detail: f.error.clone().unwrap_or_else(|| "no reply".into()),
        },
    };
    VcpReading {
        code,
        name: p::feature_name(code).map(String::from),
        result,
    }
}

fn capabilities(c: &CapsFacts, p_: &Provenance) -> Value<DdcCapabilities> {
    match &c.text {
        Some(t) => {
            let parsed = p::parse_capabilities(t);
            let caps = DdcCapabilities {
                raw: t.clone(),
                model: parsed.model,
                display_type: parsed.display_type,
                mccs_version: parsed.mccs_version,
                commands: parsed.commands,
                features: parsed
                    .vcp
                    .into_iter()
                    .map(|(code, values)| VcpCapability {
                        code,
                        name: p::feature_name(code).map(String::from),
                        values,
                    })
                    .collect(),
            };
            if c.error.is_some() {
                // Part of the string: what's there is real, the rest is missing.
                Value::inferred(caps, p_.clone())
            } else {
                Value::measured(caps, p_.clone())
            }
        }
        None => Value::unknown(UnknownReason::ReadError, c.error.clone()),
    }
}

/// The sink chain detail of an endpoint's sink chain layer, created when absent.
pub(crate) fn chain_detail(e: &mut Endpoint) -> Option<&mut SinkChainDetail> {
    let l = e
        .layers
        .iter_mut()
        .find(|l| l.layer == LayerKind::SinkChain)?;
    if l.detail.is_none() {
        l.detail = Some(LayerDetail::SinkChain(SinkChainDetail {
            ddc: None,
            cec: None,
        }));
    }
    match &mut l.detail {
        Some(LayerDetail::SinkChain(d)) => Some(d),
        _ => None,
    }
}

fn connected_external(e: &Endpoint) -> bool {
    e.class == EndpointClass::External
        && matches!(e.status.known(), Some(ConnectionStatus::Connected))
}

/// Adds DDC/CI detail to every connected external endpoint's sink chain layer; nothing when the
/// opt-in wasn't made.
pub(crate) fn attach(
    eps: &mut [Endpoint],
    read: &DdcRead,
    request: &DdcRequest,
    root_live: bool,
    now: u64,
) {
    let codes = request.codes();
    match read {
        DdcRead::Unreadable(UnknownReason::NotRequested, _) => {}
        DdcRead::Unreadable(reason, detail) => {
            for e in eps.iter_mut().filter(|e| connected_external(e)) {
                if let Some(d) = chain_detail(e) {
                    d.ddc = Some(Value::unknown(*reason, Some(detail.clone())));
                }
            }
        }
        DdcRead::Facts(f) => {
            for e in eps.iter_mut().filter(|e| connected_external(e)) {
                let id = e.id.0.clone();
                let Some(d) = chain_detail(e) else { continue };
                let Some(m) = f.monitors.iter().find(|m| m.connector == id) else {
                    d.ddc = Some(Value::unknown(
                        UnknownReason::NotExposed,
                        Some("no DDC/CI facts for this connector".into()),
                    ));
                    continue;
                };
                if let Some(err) = &m.error {
                    d.ddc = Some(Value::unknown(err.reason, Some(err.detail.clone())));
                    continue;
                }
                let bus = m.bus.clone().unwrap_or_default();
                let src = if root_live {
                    Source::api("i2c-dev DDC/CI", format!("/dev/{bus} @0x37"))
                } else {
                    Source::command(CAPTURED)
                };
                let pv = prov(src, now);
                let features: Vec<VcpReading> = codes
                    .iter()
                    .map(|c| reading(m.features.iter().find(|f| f.code == *c), *c))
                    .collect();
                let caps = request.capabilities.then(|| match &m.capabilities {
                    Some(c) => capabilities(c, &pv),
                    None => Value::unknown(
                        UnknownReason::NotExposed,
                        Some("no capabilities string in the capture".into()),
                    ),
                });
                d.ddc = Some(Value::measured(
                    DdcInfo {
                        bus,
                        bus_matched_by_edid: m.bus_matched_by_edid,
                        features,
                        capabilities: caps,
                    },
                    pv,
                ));
            }
        }
    }
}

/// Fuzzing entry: facts JSON through the layer for one endpoint.
pub(crate) fn fuzz(data: &[u8]) {
    let Ok(f) = serde_json::from_slice::<DdcFacts>(data) else {
        return;
    };
    let mut eps = vec![tests_support::endpoint("card1-DP-1")];
    if let Some(m) = f.monitors.first() {
        eps.push(tests_support::endpoint(&m.connector));
    }
    let req = DdcRequest {
        codes: f
            .monitors
            .iter()
            .flat_map(|m| m.features.iter().map(|x| x.code))
            .collect(),
        capabilities: true,
    };
    attach(&mut eps, &DdcRead::Facts(f), &req, false, 0);
}

/// Endpoints for tests and fuzzing.
pub(crate) mod tests_support {
    use displaycaps_model::{
        Availability, CapabilitySet, ConnectionStatus, Endpoint, EndpointClass, EndpointId,
        LayerCapabilities, LayerKind, Provenance, Source, Value,
    };

    /// A connected external endpoint with an empty sink chain layer.
    pub(crate) fn endpoint(id: &str) -> Endpoint {
        Endpoint {
            id: EndpointId(id.into()),
            class: EndpointClass::External,
            connector: Value::unknown(displaycaps_model::UnknownReason::NotExposed, None),
            status: Value::measured(
                ConnectionStatus::Connected,
                Provenance {
                    layer: LayerKind::SinkChain,
                    source: Source::derived("test"),
                    read_at_ms: 0,
                },
            ),
            name: None,
            correlation: vec![],
            sink: None,
            layers: vec![LayerCapabilities {
                layer: LayerKind::SinkChain,
                availability: Availability::Read,
                caps: CapabilitySet::default(),
                detail: None,
            }],
            effective: vec![],
            paths: vec![],
        }
    }
}
