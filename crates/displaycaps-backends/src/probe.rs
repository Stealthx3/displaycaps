// SPDX-License-Identifier: LGPL-2.1-or-later
// Adapted from AudioCaps v1.0.0 (commit 24ef6cd) crates/audiocaps-backends/src/probe.rs; the audio
// backends are replaced by the environment, sysfs DRM and KMS backends.
//! The scoped probe: runs the backends the scope asks for as tasks on the runtime's executor,
//! each with its own deadline, and assembles a [`Snapshot`].
//!
//! Backends so far: environment, sysfs DRM (sink chain, host hardware, kernel driver), read-only
//! KMS (and the link inferred from it), the compositor and, opt-in, decode. Nothing outside the
//! scope is read: each backend runs only
//! when one of its layers is in scope, and a layer outside the scope is not mentioned at all.

use displaycaps_model::{
    Availability, EnvironmentInfo, FieldGroup, LayerKind, ProbeScope, RedactionPolicy,
    SCHEMA_VERSION, Snapshot, SnapshotSource, SystemLayer, UnknownReason,
};

use std::collections::BTreeMap;

use crate::cec::{self, CecRead};
use crate::compositor::{self, CompRead};
use crate::ddc::{self, DdcRead};
use crate::decode::{self, DecRead};
use crate::drm::{self, KmsRead, SysRead};
use crate::environment::{self, Env};
use crate::root::SystemRoot;
use crate::runtime::{self, Backend, ProbeOptions, Task};
use crate::windows::facts::WindowsFacts;

/// Probes `root` within `scope` with no deadlines (fixtures, tests, tools). Applications use
/// [`crate::Runtime`], which applies per-backend deadlines.
pub fn probe(root: &SystemRoot, scope: &ProbeScope) -> Snapshot {
    probe_with(root, scope, &ProbeOptions::unbounded())
}

/// Probes `root` within `scope`, running the backends with the deadlines in `opts`.
pub fn probe_with(root: &SystemRoot, scope: &ProbeScope, opts: &ProbeOptions) -> Snapshot {
    probe_inner(root, scope, opts)
}

/// What the backends produced.
#[derive(Default)]
struct Results {
    environment: Option<EnvironmentInfo>,
    environment_timed_out: bool,
    sysfs: Option<SysRead>,
    sysfs_timed_out: bool,
    kms: Option<KmsRead>,
    kms_timed_out: bool,
    compositor: Option<CompRead>,
    compositor_timed_out: bool,
    decode: Option<DecRead>,
    decode_timed_out: bool,
    ddc: Option<DdcRead>,
    ddc_timed_out: bool,
    cec: Option<CecRead>,
    cec_timed_out: bool,
}

/// The sysfs DRM backend: one step lists the tree and reads what the scope asks for.
struct SysfsTask<'a> {
    root: &'a SystemRoot,
    scope: &'a ProbeScope,
    out: Option<SysRead>,
}

impl Task<Results> for SysfsTask<'_> {
    fn backend(&self) -> Backend {
        Backend::Sysfs
    }

    fn step(&mut self) -> bool {
        self.out = Some(drm::read_sysfs(self.root, self.scope));
        true
    }

    fn finish(self: Box<Self>, out: &mut Results, timed_out: bool) {
        out.sysfs_timed_out = timed_out;
        // A late result is dropped: the layers report the timeout, not data past its deadline.
        out.sysfs = if timed_out { None } else { self.out };
    }
}

/// The KMS backend: the first step plans from sysfs which cards to open (and what to read on
/// each); every further step reads one card.
struct KmsTask<'a> {
    root: &'a SystemRoot,
    scope: &'a ProbeScope,
    access: drm::KmsAccess,
    plans: Option<Vec<drm::CardPlan>>,
    out: Option<KmsRead>,
}

impl Task<Results> for KmsTask<'_> {
    fn backend(&self) -> Backend {
        Backend::Kms
    }

    fn step(&mut self) -> bool {
        if let drm::KmsAccess::No(r, d) = &self.access {
            self.out = Some(KmsRead::Unreadable(*r, d.clone()));
            return true;
        }
        let Some(plans) = &mut self.plans else {
            let live = matches!(self.access, drm::KmsAccess::Live);
            match drm::kms_plan(self.root, self.scope, live) {
                Ok((plans, skipped)) => {
                    self.out = Some(KmsRead::Cards(skipped));
                    self.plans = Some(plans);
                    return false;
                }
                Err((r, d)) => {
                    self.out = Some(KmsRead::Unreadable(r, d));
                    return true;
                }
            }
        };
        let Some(plan) = plans.pop() else {
            return true;
        };
        let res = drm::read_planned(self.root, &self.access, &plan);
        if let Some(KmsRead::Cards(v)) = &mut self.out {
            v.push(res);
        }
        plans.is_empty()
    }

    fn finish(self: Box<Self>, out: &mut Results, timed_out: bool) {
        out.kms_timed_out = timed_out;
        // A late result is dropped: the layer reports the timeout, not data past its deadline.
        out.kms = if timed_out { None } else { self.out };
    }
}

/// The compositor backend: a fixture's facts in one step; live, the first step starts the reader
/// thread and later steps wait for it briefly, so the other backends keep running.
struct CompositorTask {
    access: Option<compositor::Access>,
    budget: std::time::Duration,
    rx: Option<std::sync::mpsc::Receiver<CompRead>>,
    out: Option<CompRead>,
}

impl Task<Results> for CompositorTask {
    fn backend(&self) -> Backend {
        Backend::Compositor
    }

    fn step(&mut self) -> bool {
        if let Some(rx) = &self.rx {
            return match rx.recv_timeout(std::time::Duration::from_millis(1)) {
                Ok(r) => {
                    self.out = Some(r);
                    true
                }
                Err(std::sync::mpsc::RecvTimeoutError::Timeout) => false,
                Err(std::sync::mpsc::RecvTimeoutError::Disconnected) => {
                    self.out = Some(CompRead::Unreadable(
                        UnknownReason::ReadError,
                        "the compositor reader stopped".into(),
                    ));
                    true
                }
            };
        }
        match self.access.take() {
            Some(compositor::Access::Fixture(r)) => {
                self.out = Some(r);
                true
            }
            Some(compositor::Access::Live(plan)) => {
                self.rx = Some(compositor::start_live(plan, self.budget));
                false
            }
            None => true,
        }
    }

    fn finish(self: Box<Self>, out: &mut Results, timed_out: bool) {
        out.compositor_timed_out = timed_out;
        // A late result is dropped: the layer reports the timeout, not data past its deadline.
        out.compositor = if timed_out { None } else { self.out };
    }
}

/// The decode backend (opt-in): replayed facts or a reason in one step; live, the first step
/// starts the reader thread and later steps wait for it briefly.
struct DecodeTask {
    access: Option<decode::Access>,
    rx: Option<std::sync::mpsc::Receiver<DecRead>>,
    out: Option<DecRead>,
}

impl Task<Results> for DecodeTask {
    fn backend(&self) -> Backend {
        Backend::Decode
    }

    fn step(&mut self) -> bool {
        if let Some(rx) = &self.rx {
            return match rx.recv_timeout(std::time::Duration::from_millis(1)) {
                Ok(r) => {
                    self.out = Some(r);
                    true
                }
                Err(std::sync::mpsc::RecvTimeoutError::Timeout) => false,
                Err(std::sync::mpsc::RecvTimeoutError::Disconnected) => {
                    self.out = Some(DecRead::Unreadable(
                        UnknownReason::ReadError,
                        "the decode reader stopped".into(),
                    ));
                    true
                }
            };
        }
        match self.access.take() {
            Some(decode::Access::Done(r)) => {
                self.out = Some(r);
                true
            }
            Some(decode::Access::Live(plan)) => {
                self.rx = Some(decode::start_live(plan));
                false
            }
            None => true,
        }
    }

    fn finish(self: Box<Self>, out: &mut Results, timed_out: bool) {
        out.decode_timed_out = timed_out;
        out.decode = if timed_out { None } else { self.out };
    }
}

/// The DDC/CI backend (opt-in): the first step plans (a fixture replays at once); live, it then
/// starts the reader thread and later steps wait for it briefly.
struct DdcTask<'a> {
    root: &'a SystemRoot,
    scope: &'a ProbeScope,
    request: &'a runtime::DdcRequest,
    deadline: Option<std::time::Instant>,
    started: bool,
    rx: Option<std::sync::mpsc::Receiver<DdcRead>>,
    out: Option<DdcRead>,
}

impl Task<Results> for DdcTask<'_> {
    fn backend(&self) -> Backend {
        Backend::Ddc
    }

    fn step(&mut self) -> bool {
        if let Some(rx) = &self.rx {
            return match rx.recv_timeout(std::time::Duration::from_millis(1)) {
                Ok(r) => {
                    self.out = Some(r);
                    true
                }
                Err(std::sync::mpsc::RecvTimeoutError::Timeout) => false,
                Err(std::sync::mpsc::RecvTimeoutError::Disconnected) => {
                    self.out = Some(DdcRead::Unreadable(
                        UnknownReason::ReadError,
                        "the DDC/CI reader stopped".into(),
                    ));
                    true
                }
            };
        }
        if std::mem::replace(&mut self.started, true) {
            return true;
        }
        match ddc::access(self.root, self.scope, Some(self.request)) {
            ddc::Access::Done(r) => {
                self.out = Some(r);
                true
            }
            ddc::Access::Live(plan) => {
                self.rx = Some(ddc::start_live(plan, self.deadline));
                false
            }
        }
    }

    fn finish(self: Box<Self>, out: &mut Results, timed_out: bool) {
        out.ddc_timed_out = timed_out;
        out.ddc = if timed_out { None } else { self.out };
    }
}

/// The CEC backend (opt-in): a fixture replays in one step; live, the first step finds the buses
/// of the HDMI connectors in scope and the bus is read on its own thread (each query waits for
/// its reply).
struct CecTask<'a> {
    root: &'a SystemRoot,
    scope: &'a ProbeScope,
    /// The environment layer's sandbox verdict.
    sandboxed: bool,
    deadline: Option<std::time::Instant>,
    started: bool,
    rx: Option<std::sync::mpsc::Receiver<CecRead>>,
    out: Option<CecRead>,
}

impl Task<Results> for CecTask<'_> {
    fn backend(&self) -> Backend {
        Backend::Cec
    }

    fn step(&mut self) -> bool {
        if let Some(rx) = &self.rx {
            return match rx.recv_timeout(std::time::Duration::from_millis(1)) {
                Ok(r) => {
                    self.out = Some(r);
                    true
                }
                Err(std::sync::mpsc::RecvTimeoutError::Timeout) => false,
                Err(std::sync::mpsc::RecvTimeoutError::Disconnected) => {
                    self.out = Some(CecRead::Unreadable(
                        UnknownReason::ReadError,
                        "the CEC reader stopped".into(),
                    ));
                    true
                }
            };
        }
        if std::mem::replace(&mut self.started, true) {
            return true;
        }
        let SystemRoot::Live = self.root else {
            self.out = Some(cec::read(self.root, true, None, None, self.sandboxed));
            return true;
        };
        let wanted = match cec::wanted(self.root, self.scope) {
            Ok(w) => w,
            Err((r, d)) => {
                self.out = Some(CecRead::Unreadable(r, d));
                return true;
            }
        };
        let (tx, rx) = std::sync::mpsc::channel();
        let deadline = self.deadline;
        let sandboxed = self.sandboxed;
        match std::thread::Builder::new()
            .name("displaycaps-cec".into())
            .spawn(move || {
                let _ = tx.send(cec::read(
                    &SystemRoot::Live,
                    true,
                    Some(&wanted),
                    deadline,
                    sandboxed,
                ));
            }) {
            Ok(_) => {
                self.rx = Some(rx);
                false
            }
            Err(e) => {
                self.out = Some(CecRead::Unreadable(
                    UnknownReason::ReadError,
                    format!("can't start the CEC reader: {e}"),
                ));
                true
            }
        }
    }

    fn finish(self: Box<Self>, out: &mut Results, timed_out: bool) {
        out.cec_timed_out = timed_out;
        out.cec = if timed_out { None } else { self.out };
    }
}

/// The environment backend: one step reads everything.
struct EnvTask<'a> {
    root: &'a SystemRoot,
    env: &'a Env,
    now: u64,
    out: Option<EnvironmentInfo>,
}

impl Task<Results> for EnvTask<'_> {
    fn backend(&self) -> Backend {
        Backend::Environment
    }

    fn step(&mut self) -> bool {
        self.out = Some(environment::environment(self.root, self.env, self.now));
        true
    }

    fn finish(self: Box<Self>, out: &mut Results, timed_out: bool) {
        out.environment_timed_out = timed_out;
        out.environment = self.out;
    }
}

/// Drops sandbox permission gaps that only matter to another desktop: Mutter's DisplayConfig when
/// the session is known not to be GNOME, either because the compositor is identified as another
/// Wayland compositor, or because `XDG_CURRENT_DESKTOP` names a desktop and GNOME isn't in it.
/// (GNOME on X11 is identified as Xorg, and a compositor that hides its protocols from the
/// sandbox as `other`, so those alone keep the gap.)
fn drop_foreign_gaps(e: &mut EnvironmentInfo, desktop: Option<&str>) {
    use displaycaps_model::CompositorKind as K;
    let other_wayland = e
        .session
        .known()
        .and_then(|s| s.compositor.as_ref())
        .is_some_and(|c| !matches!(c.kind, K::Mutter | K::Xorg | K::Other));
    let other_desktop = desktop.is_some_and(|d| {
        !d.trim().is_empty() && !d.split(':').any(|x| x.eq_ignore_ascii_case("gnome"))
    });
    if let (true, Some(displaycaps_model::Sandbox::Flatpak { missing, .. })) =
        (other_wayland || other_desktop, e.sandbox.known_mut())
    {
        missing.retain(|g| !g.permission.contains("org.gnome.Mutter"));
    }
}

/// Whether the DDC/CI and CEC opt-ins run for this probe: only when the application asked and
/// the scope holds the sink chain layer and the sink record.
pub(crate) fn chain_opt_ins(scope: &ProbeScope, opts: &ProbeOptions) -> (bool, bool) {
    let chain = ddc::in_scope(scope) && drm::in_scope(scope);
    (chain && opts.ddc.is_some(), chain && opts.cec)
}

pub(crate) fn probe_inner(root: &SystemRoot, scope: &ProbeScope, opts: &ProbeOptions) -> Snapshot {
    probe_after(root, scope, opts, None)
}

/// [`probe_inner`] with the previous snapshot of the same context (a watch's), for findings
/// that compare against it (`SINK_CHANGED`).
pub(crate) fn probe_after(
    root: &SystemRoot,
    scope: &ProbeScope,
    opts: &ProbeOptions,
    previous: Option<&Snapshot>,
) -> Snapshot {
    let now = root.now_ms();
    let env = Env::for_probe(root, opts);
    let mut res = Results::default();
    // Live on Windows, and for a Windows capture on any system, the endpoints come from Windows'
    // own display facts, not the Linux readers.
    let captured = crate::windows::captured(root);
    let win = captured.is_some() || (cfg!(windows) && matches!(root, SystemRoot::Live));
    let mut tasks: Vec<Box<dyn Task<Results> + '_>> = Vec::new();
    if scope.layers.includes(&LayerKind::Environment) {
        tasks.push(Box::new(EnvTask {
            root,
            env: &env,
            now,
            out: None,
        }));
    }
    if drm::in_scope(scope) && !win {
        tasks.push(Box::new(SysfsTask {
            root,
            scope,
            out: None,
        }));
    }
    if (scope.layers.includes(&LayerKind::Kms) || scope.layers.includes(&LayerKind::Link)) && !win {
        tasks.push(Box::new(KmsTask {
            root,
            scope,
            access: drm::kms_access(root, &env),
            plans: None,
            out: None,
        }));
    }
    let want = compositor::want(scope);
    if want != compositor::Want::Nothing && !win {
        tasks.push(Box::new(CompositorTask {
            access: Some({
                let mut a = compositor::access(root, &env, want);
                if let compositor::Access::Live(p) = &mut a {
                    p.limit(scope);
                }
                a
            }),
            budget: opts
                .deadline(Backend::Compositor)
                .unwrap_or(std::time::Duration::from_secs(2)),
            rx: None,
            out: None,
        }));
    }
    if scope.layers.includes(&LayerKind::Decode) {
        tasks.push(Box::new(DecodeTask {
            access: Some(decode::access(root, &env, opts.decode_check)),
            rx: None,
            out: None,
        }));
    }
    let (run_ddc, run_cec) = chain_opt_ins(scope, opts);
    let at = |b: Backend| opts.deadline(b).map(|d| std::time::Instant::now() + d);
    if let Some(request) = opts.ddc.as_ref().filter(|_| run_ddc) {
        tasks.push(Box::new(DdcTask {
            root,
            scope,
            request,
            deadline: at(Backend::Ddc),
            started: false,
            rx: None,
            out: None,
        }));
    }
    if run_cec {
        tasks.push(Box::new(CecTask {
            root,
            scope,
            sandboxed: crate::environment::sandboxed(root, &env),
            deadline: at(Backend::Cec),
            started: false,
            rx: None,
            out: None,
        }));
    }
    runtime::run(tasks, opts, &mut res);
    let dec = match res.decode.take() {
        Some(d) => Some(d),
        None if res.decode_timed_out => Some(DecRead::Unreadable(
            UnknownReason::Timeout,
            "decode backend deadline".into(),
        )),
        None => None,
    };
    if let (Some(e), Some(d)) = (&mut res.environment, &dec) {
        e.graphics_driver = decode::graphics_driver(d, now);
    }
    let comp = match res.compositor.take() {
        Some(c) => Some(c),
        None if res.compositor_timed_out => Some(CompRead::Unreadable(
            UnknownReason::Timeout,
            "compositor backend deadline".into(),
        )),
        None => None,
    };
    if let (Some(e), Some(CompRead::Facts(f))) = (&mut res.environment, &comp)
        && let Some(s) = e.session.known_mut()
        && let Some((info, protocols)) = compositor::identity(f)
    {
        s.compositor = Some(info);
        s.protocols = protocols;
    }
    if let Some(e) = &mut res.environment {
        drop_foreign_gaps(e, env.get("XDG_CURRENT_DESKTOP").as_deref());
    }

    let mut edids: BTreeMap<String, Vec<u8>> = BTreeMap::new();
    let (mut endpoints, mut drm_avail) = if win {
        windows_endpoints(root, scope, opts, captured, now)
    } else if drm::in_scope(scope) {
        let quirks = if scope.layers.includes(&LayerKind::SinkChain)
            || scope.layers.includes(&LayerKind::Link)
        {
            drm::quirks(root, opts)
        } else {
            Default::default()
        };
        let sys = res.sysfs.take().unwrap_or_default();
        edids = sys
            .edids
            .iter()
            .filter_map(|(k, v)| v.as_ref().ok().map(|b| (k.clone(), b.clone())))
            .collect();
        let kms = match res.kms.take() {
            Some(k) => k,
            None if res.kms_timed_out => {
                KmsRead::Unreadable(UnknownReason::Timeout, "KMS backend deadline".into())
            }
            None => KmsRead::NotInScope,
        };
        drm::endpoints(scope, &sys, &kms, &quirks, now)
    } else {
        (vec![], BTreeMap::new())
    };
    if res.sysfs_timed_out {
        for l in [
            LayerKind::SinkChain,
            LayerKind::HostHardware,
            LayerKind::KernelDriver,
        ] {
            if let Some(a) = drm_avail.get_mut(&l) {
                *a = Availability::Unknown {
                    reason: UnknownReason::Timeout,
                    detail: Some("sysfs backend deadline".into()),
                };
            }
        }
    }

    if scope.layers.includes(&LayerKind::Compositor) && !win {
        let read = comp.unwrap_or(CompRead::Unreadable(
            UnknownReason::Timeout,
            "compositor backend did not run".into(),
        ));
        let a = compositor::attach(&mut endpoints, &edids, &read, scope, now);
        drm_avail.insert(LayerKind::Compositor, a);
        endpoints.sort_by(|a, b| a.id.cmp(&b.id));
    }

    if let Some(req) = opts.ddc.as_ref().filter(|_| run_ddc) {
        let read = match res.ddc.take() {
            Some(r) => r,
            None if res.ddc_timed_out => {
                DdcRead::Unreadable(UnknownReason::Timeout, "DDC/CI backend deadline".into())
            }
            None => {
                DdcRead::Unreadable(UnknownReason::Timeout, "DDC/CI backend did not run".into())
            }
        };
        ddc::attach(
            &mut endpoints,
            &read,
            req,
            matches!(root, SystemRoot::Live),
            now,
        );
    }
    if run_cec {
        let read = match res.cec.take() {
            Some(r) => r,
            None if res.cec_timed_out => {
                CecRead::Unreadable(UnknownReason::Timeout, "CEC backend deadline".into())
            }
            None => CecRead::Unreadable(UnknownReason::Timeout, "CEC backend did not run".into()),
        };
        cec::attach(&mut endpoints, &read, &edids, now);
    }

    if let Some(d) = &dec {
        let a = decode::attach(&mut endpoints, d, scope, now);
        drm_avail.insert(LayerKind::Decode, a);
    }

    let layers = LayerKind::ALL
        .iter()
        .filter(|l| scope.layers.includes(l))
        .map(|&layer| SystemLayer {
            layer,
            // Windows answers its endpoint layers itself, and the decode check runs there too.
            availability: (win
                && (layer == LayerKind::Decode
                    || crate::windows::endpoints::LAYERS.contains(&layer)))
            .then(|| drm_avail.remove(&layer))
            .flatten()
            .or_else(|| elsewhere(layer, root, win))
            .unwrap_or_else(|| {
                drm_avail
                    .remove(&layer)
                    .unwrap_or_else(|| availability(layer, &res))
            }),
        })
        .collect();
    let mut snap = Snapshot {
        schema_version: SCHEMA_VERSION.to_string(),
        generation: 0,
        taken_at_ms: now,
        source: match root {
            SystemRoot::Live => SnapshotSource::Live,
            SystemRoot::Fixture(f) => SnapshotSource::Fixture {
                name: f.name().to_string(),
            },
        },
        scope: scope.clone(),
        redaction: RedactionPolicy::default(),
        layers,
        environment: res.environment,
        endpoints,
        content: opts.content.clone(),
        recommendations: vec![],
        findings: vec![],
    };
    // Effective sets, path reports, recommendations and findings, as far as the scope asks.
    let f = &scope.fields;
    if [
        FieldGroup::Effective,
        FieldGroup::Paths,
        FieldGroup::Findings,
    ]
    .iter()
    .any(|g| f.includes(g))
    {
        let rules = drm::rules(root, opts);
        displaycaps_rules::analyze(&mut snap, previous, &rules);
    }
    snap.redact(&opts.redaction.clone().unwrap_or_default());
    snap
}

/// The endpoints from Windows' display facts: a capture's, or read live for the layers in scope.
fn windows_endpoints(
    root: &SystemRoot,
    scope: &ProbeScope,
    opts: &ProbeOptions,
    captured: Option<Result<WindowsFacts, String>>,
    now: u64,
) -> (
    Vec<displaycaps_model::Endpoint>,
    BTreeMap<LayerKind, Availability>,
) {
    if !crate::windows::endpoints::in_scope(scope) {
        return (vec![], BTreeMap::new());
    }
    let facts = match captured {
        Some(Ok(f)) => f,
        Some(Err(e)) => WindowsFacts {
            errors: vec![e],
            ..WindowsFacts::default()
        },
        None => live_windows_facts(scope),
    };
    let quirks = drm::quirks(root, opts);
    crate::windows::endpoints::endpoints(&facts, scope, &quirks, now)
}

#[cfg(windows)]
fn live_windows_facts(scope: &ProbeScope) -> WindowsFacts {
    let edids = [LayerKind::SinkChain, LayerKind::Link]
        .iter()
        .any(|l| scope.layers.includes(l));
    crate::windows::live::read_for(crate::windows::live::Want {
        edids,
        containers: scope.fields.includes(&FieldGroup::Identity),
        drivers: scope.layers.includes(&LayerKind::KernelDriver),
    })
}

/// Never asked for off Windows: only a capture has Windows facts there.
#[cfg(not(windows))]
fn live_windows_facts(_: &ProbeScope) -> WindowsFacts {
    WindowsFacts::default()
}

/// The display layers of a system other than Linux (`win`: Windows, live or captured): not read
/// yet, whatever the Linux readers found missing.
fn elsewhere(layer: LayerKind, root: &SystemRoot, win: bool) -> Option<Availability> {
    let live_elsewhere = !cfg!(target_os = "linux") && matches!(root, SystemRoot::Live);
    let skip = !(win || live_elsewhere) || layer == LayerKind::Environment;
    (!skip).then(|| Availability::Unknown {
        reason: UnknownReason::NotImplemented,
        detail: Some("not read on this system yet".into()),
    })
}

fn availability(layer: LayerKind, res: &Results) -> Availability {
    if layer != LayerKind::Environment {
        return Availability::Unknown {
            reason: UnknownReason::NotImplemented,
            detail: Some("no backend for this layer yet".into()),
        };
    }
    match &res.environment {
        _ if res.environment_timed_out => Availability::Unknown {
            reason: UnknownReason::Timeout,
            detail: Some("environment backend deadline".into()),
        },
        None => Availability::Unknown {
            reason: UnknownReason::Timeout,
            detail: Some("environment backend did not run".into()),
        },
        Some(e) => {
            let all = e.os.known().is_some()
                && e.kernel.known().is_some()
                && e.sandbox.known().is_some()
                && e.session.known().is_some();
            if all {
                Availability::Read
            } else {
                Availability::Partial
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::runtime::Runtime;
    use crate::testutil::TempFixture;
    use displaycaps_model::ContentRequest;

    const OS: &str = "ID=debian\nVERSION_ID=\"13\"\n";

    fn avail(s: &Snapshot, l: LayerKind) -> &Availability {
        &s.layers.iter().find(|x| x.layer == l).unwrap().availability
    }

    /// A real Windows capture, made on the lab guest's desktop, replays on every OS and says what
    /// `displaycaps probe` said there.
    #[test]
    fn a_windows_capture_replays_anywhere() {
        let dir = concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/../../tests/fixtures/windows-capture/basic-display"
        );
        let root = SystemRoot::fixture(dir).unwrap();
        let s = probe(&root, &ProbeScope::everything());
        let env = s.environment.as_ref().unwrap();
        assert_eq!(env.os.known().unwrap().id, "windows");
        assert_eq!(s.endpoints.len(), 1);
        let e = &s.endpoints[0];
        assert_eq!(e.id.0, r"win:DISPLAY\Default_Monitor\id2");
        let state = |s: &Snapshot, k| {
            let l = s.layers.iter().find(|l| l.layer == k).unwrap();
            l.availability.clone()
        };
        assert_eq!(state(&s, LayerKind::KernelDriver), Availability::Read);
        assert_eq!(state(&s, LayerKind::Compositor), Availability::Read);
        assert!(matches!(
            state(&s, LayerKind::Decode),
            Availability::Unknown {
                reason: UnknownReason::NotRequested,
                ..
            }
        ));
        let detail = |k| {
            let l = e.layers.iter().find(|l| l.layer == k).unwrap();
            serde_json::to_value(&l.detail).unwrap()
        };
        let driver = detail(LayerKind::KernelDriver);
        assert_eq!(driver["driver"]["value"], "BasicDisplay");
        assert_eq!(driver["fallback"], true);
        let dwm = detail(LayerKind::Compositor);
        assert_eq!(dwm["mode"]["value"]["refresh_millihz"], 64_000);
        assert_eq!(dwm["hdr_available"]["value"], false);
        assert_eq!(dwm["composition_bit_depth"]["value"], 8);
        let codes: Vec<_> = s.findings.iter().map(|f| f.code.0.as_str()).collect();
        assert_eq!(codes, ["EDID_MISSING"]);
        // The capture's number for the container is passed on. Its hash would be the same for everyone's
        // first container.
        let json = serde_json::to_string(&e.correlation).unwrap();
        assert!(json.contains(r#""redacted":"container1""#), "{json}");
        // The decode facts replay when asked for: an adapter without video hardware.
        let opts = ProbeOptions::default().with_decode_check();
        let s = probe_with(&root, &ProbeScope::everything(), &opts);
        assert_eq!(state(&s, LayerKind::Decode), Availability::Read);
    }

    #[test]
    fn mutter_permission_only_matters_under_mutter() {
        use displaycaps_model::{
            CompositorInfo, CompositorKind, PermissionGap, Sandbox, SessionInfo, SessionKind,
        };
        let p = || displaycaps_model::Provenance {
            layer: LayerKind::Environment,
            source: displaycaps_model::Source::derived("test"),
            read_at_ms: 0,
        };
        let gap = |perm: &str| PermissionGap {
            permission: perm.into(),
            layers: vec![LayerKind::Compositor],
            fix: String::new(),
            required: false,
        };
        let env = |kind: Option<CompositorKind>| EnvironmentInfo {
            os: displaycaps_model::Value::unknown(UnknownReason::NotExposed, None),
            kernel: displaycaps_model::Value::unknown(UnknownReason::NotExposed, None),
            sandbox: displaycaps_model::Value::measured(
                Sandbox::Flatpak {
                    granted: vec![],
                    missing: vec![
                        gap("--talk-name=org.gnome.Mutter.DisplayConfig"),
                        gap("--socket=fallback-x11"),
                    ],
                },
                p(),
            ),
            session: displaycaps_model::Value::measured(
                SessionInfo {
                    kind: SessionKind::Wayland,
                    compositor: kind.map(|kind| CompositorInfo {
                        kind,
                        name: "x".into(),
                        version: None,
                    }),
                    protocols: vec![],
                },
                p(),
            ),
            graphics_driver: None,
        };
        let missing = |e: &EnvironmentInfo| match e.sandbox.known() {
            Some(Sandbox::Flatpak { missing, .. }) => missing.len(),
            _ => 0,
        };
        for (kind, desktop, want) in [
            (Some(CompositorKind::Wlroots), None, 1),
            (Some(CompositorKind::Kwin), Some("KDE"), 1),
            (Some(CompositorKind::Mutter), Some("GNOME"), 2),
            // GNOME on X11 and a compositor hidden from the sandbox: the desktop decides.
            (Some(CompositorKind::Xorg), Some("ubuntu:GNOME"), 2),
            (Some(CompositorKind::Xorg), None, 2),
            (Some(CompositorKind::Other), Some("sway"), 1),
            (Some(CompositorKind::Other), None, 2),
            (None, None, 2),
        ] {
            let mut e = env(kind);
            drop_foreign_gaps(&mut e, desktop);
            assert_eq!(missing(&e), want, "{kind:?} {desktop:?}");
        }
    }

    #[test]
    fn empty_scope_reads_and_reports_nothing() {
        let f = TempFixture::new(OS);
        let root = SystemRoot::fixture(f.path()).unwrap();
        let s = probe(&root, &ProbeScope::nothing());
        assert!(s.layers.is_empty() && s.environment.is_none() && s.endpoints.is_empty());
        assert!(s.findings.is_empty() && s.content.is_none());
        // A scope with fields and classes but no layers still reads no layer.
        let scope = ProbeScope::nothing()
            .with_class(displaycaps_model::EndpointClass::External)
            .with_field(displaycaps_model::FieldGroup::Hdr);
        assert!(probe(&root, &scope).layers.is_empty());
    }

    #[test]
    fn only_layers_in_scope_are_reported() {
        let f = TempFixture::new(OS);
        let root = SystemRoot::fixture(f.path()).unwrap();
        let scope = ProbeScope::nothing().with_layer(LayerKind::SinkChain);
        let s = probe(&root, &scope);
        assert_eq!(s.layers.len(), 1);
        assert_eq!(s.layers[0].layer, LayerKind::SinkChain);
        assert!(s.environment.is_none(), "environment layer is not in scope");
        // The fixture has no /sys/class/drm: unknown with the reason, never "unsupported".
        assert!(matches!(
            avail(&s, LayerKind::SinkChain),
            Availability::Unknown {
                reason: UnknownReason::NotExposed,
                ..
            }
        ));
        assert!(s.endpoints.is_empty());
    }

    #[cfg(not(windows))]
    #[test]
    fn environment_layer_with_the_given_environment() {
        let opts = ProbeOptions::unbounded().with_environment([
            ("XDG_SESSION_TYPE", "wayland"),
            ("WAYLAND_DISPLAY", "wayland-0"),
        ]);
        let scope = ProbeScope::nothing().with_layer(LayerKind::Environment);
        let s = probe_with(&SystemRoot::Live, &scope, &opts);
        let env = s.environment.as_ref().expect("environment in scope");
        assert_eq!(
            env.session.known().unwrap().kind,
            displaycaps_model::SessionKind::Wayland
        );
        assert!(env.session.known().unwrap().compositor.is_none());
        assert!(matches!(
            avail(&s, LayerKind::Environment),
            Availability::Read | Availability::Partial
        ));
        assert_eq!(s.source, SnapshotSource::Live);
    }

    #[test]
    fn everything_marks_unbuilt_layers_unknown() {
        let f = TempFixture::new(OS);
        let root = SystemRoot::fixture(f.path()).unwrap();
        let s = probe(&root, &ProbeScope::everything());
        assert_eq!(s.layers.len(), LayerKind::ALL.len());
        for l in LayerKind::ALL {
            match (l, avail(&s, l)) {
                (LayerKind::Environment, Availability::Partial) => {}
                // Built layers whose source the fixture lacks (no /sys/class/drm, no drm_info).
                (
                    LayerKind::SinkChain
                    | LayerKind::HostHardware
                    | LayerKind::KernelDriver
                    | LayerKind::Kms
                    | LayerKind::Link,
                    Availability::Unknown {
                        reason: UnknownReason::NotExposed,
                        ..
                    },
                ) => {}
                // No compositor facts in the fixture.
                (
                    LayerKind::Compositor,
                    Availability::Unknown {
                        reason: UnknownReason::NotExposed,
                        ..
                    },
                ) => {}
                (
                    LayerKind::Decode,
                    Availability::Unknown {
                        reason: UnknownReason::NotRequested,
                        ..
                    },
                ) => {}
                (l, a) => panic!("{l:?}: {a:?}"),
            }
        }
        // The fixture has no environment variables: the session is unknown, not guessed.
        let env = s.environment.unwrap();
        assert_eq!(env.os.known().unwrap().id, "debian");
        assert!(env.session.known().is_none());
        assert_eq!(
            s.source,
            SnapshotSource::Fixture {
                name: f.path().file_name().unwrap().to_string_lossy().into_owned()
            }
        );
        assert_eq!(s.taken_at_ms, 1_000);
    }

    fn lab(name: &str) -> SystemRoot {
        SystemRoot::fixture(format!(
            "{}/../../tests/fixtures/{name}",
            env!("CARGO_MANIFEST_DIR")
        ))
        .unwrap()
    }

    #[cfg_attr(windows, ignore = "the capture's paths hold ':'")]
    #[test]
    fn drm_endpoints_from_a_capture() {
        let s = probe(&lab("lab-gnome"), &ProbeScope::everything());
        assert_eq!(s.endpoints.len(), 1);
        let e = &s.endpoints[0];
        assert_eq!(e.id.0, "card0-Virtual-1");
        assert_eq!(e.class, displaycaps_model::EndpointClass::Virtual);
        assert!(e.sink.is_some(), "QEMU's EDID gives a sink record");
        let kinds: Vec<_> = e.layers.iter().map(|l| l.layer).collect();
        assert_eq!(
            kinds,
            [
                LayerKind::SinkChain,
                LayerKind::HostHardware,
                LayerKind::KernelDriver,
                LayerKind::Kms,
                LayerKind::Link,
                LayerKind::Compositor
            ]
        );
        // A virtual output: the link is virtual, worked out from the KMS mode.
        let link = e
            .layers
            .iter()
            .find(|l| l.layer == LayerKind::Link)
            .unwrap();
        let Some(displaycaps_model::LayerDetail::Link(ls)) = &link.detail else {
            panic!("link detail")
        };
        assert_eq!(
            ls.signal.known(),
            Some(&displaycaps_model::LinkSignal::Virtual)
        );
        assert_eq!(ls.bit_depth.known(), Some(&8));
        let kms = e.layers.iter().find(|l| l.layer == LayerKind::Kms).unwrap();
        assert_eq!(kms.availability, Availability::Read);
        let Some(displaycaps_model::LayerDetail::Kms(k)) = &kms.detail else {
            panic!("kms detail")
        };
        assert_eq!(k.active_mode.known().unwrap().as_ref().unwrap().width, 1280);
        use displaycaps_model::CorrelationId as C;
        assert!(
            e.correlation
                .iter()
                .any(|c| matches!(&c.id, C::KmsCrtc { id: 36, .. }))
        );
        assert!(
            e.correlation
                .iter()
                .any(|c| matches!(&c.id, C::SinkKey { .. }))
        );
        for l in [
            LayerKind::SinkChain,
            LayerKind::HostHardware,
            LayerKind::KernelDriver,
            LayerKind::Kms,
        ] {
            assert_eq!(avail(&s, l), &Availability::Read, "{l:?}");
        }
    }

    #[test]
    fn drm_scope_is_respected() {
        use displaycaps_model::{EndpointClass, FieldGroup};
        // Only KMS VRR state: no sink, no hardware detail, no EDID read.
        let scope = ProbeScope::nothing()
            .with_class(EndpointClass::Virtual)
            .with_layer(LayerKind::Kms)
            .with_field(FieldGroup::Vrr);
        let s = probe(&lab("lab-gnome"), &scope);
        let e = &s.endpoints[0];
        assert!(e.sink.is_none() && e.correlation.is_empty());
        assert_eq!(e.layers.len(), 1);
        let Some(displaycaps_model::LayerDetail::Kms(k)) = &e.layers[0].detail else {
            panic!("kms detail")
        };
        assert!(k.vrr_enabled.is_some() && k.link_status.is_none());
        assert!(e.layers[0].caps.modes.is_none());
        // External connectors only: the virtual one is out of scope and not reported.
        let scope = ProbeScope::everything();
        let scope = displaycaps_model::ProbeScope {
            endpoint_classes: displaycaps_model::Selection::Only(vec![EndpointClass::External]),
            ..scope
        };
        assert!(probe(&lab("lab-gnome"), &scope).endpoints.is_empty());
        // Environment only: sysfs is not read at all.
        let s = probe(
            &lab("lab-gnome"),
            &ProbeScope::nothing().with_layer(LayerKind::Environment),
        );
        assert!(s.endpoints.is_empty());
    }

    #[test]
    fn replay_is_deterministic() {
        let f = TempFixture::new(OS);
        let root = SystemRoot::fixture(f.path()).unwrap();
        let a = serde_json::to_string(&probe(&root, &ProbeScope::everything())).unwrap();
        let b = serde_json::to_string(&probe(&root, &ProbeScope::everything())).unwrap();
        assert_eq!(a, b);
    }

    #[test]
    fn content_is_echoed_and_redaction_recorded() {
        let f = TempFixture::new(OS);
        let root = SystemRoot::fixture(f.path()).unwrap();
        let content = ContentRequest::default();
        let opts = ProbeOptions::unbounded()
            .with_content(content.clone())
            .with_deadline(Backend::Environment, std::time::Duration::from_secs(1));
        let s = probe_with(&root, &ProbeScope::nothing(), &opts);
        assert_eq!(s.content, Some(content));
        assert_eq!(s.redaction, RedactionPolicy::default());
    }

    #[test]
    fn runtime_publishes_generations() {
        let f = TempFixture::new(OS);
        let rt = Runtime::new(SystemRoot::fixture(f.path()).unwrap()).unwrap();
        let scope = ProbeScope::nothing().with_layer(LayerKind::Environment);
        let a = rt.probe(&scope, &ProbeOptions::default());
        let (b, diff) = rt.probe_diff(&scope, &ProbeOptions::default());
        assert_eq!((a.generation, b.generation), (1, 2));
        assert!(diff.expect("previous snapshot").is_empty());
        assert_eq!(rt.latest().unwrap().generation, 2);
    }
}
