// SPDX-License-Identifier: LGPL-2.1-or-later
// Adapted from AudioCaps v1.0.0 (commit 24ef6cd) crates/audiocaps-backends/src/watch.rs; the sound
// device and sound-server event sources are replaced by DRM hotplug and KMS change sources.
//! Change events: a watch re-probes the watched scope when it is triggered and delivers the new
//! snapshot with its diff. Events whose re-probe changes nothing in scope are dropped.
//!
//! Triggers:
//! - [`Watch::trigger`], whenever the application knows something may have changed;
//! - a timer, every [`crate::runtime::ProbeOptions::watch_interval`] when set;
//! - DRM hotplug uevents (live system, when a DRM layer is in scope);
//! - KMS changes (mode, HDR metadata, VRR, properties), noticed by re-reading KMS every
//!   [`crate::runtime::ProbeOptions::kms_poll_interval`] (live system inside a display session,
//!   when the KMS layer is in scope). The kernel announces these only to the compositor;
//! - compositor output events (live system inside a display session, when the compositor layer
//!   is in scope): the Wayland output protocols' events, or RandR change notifications on X11;
//! - on Windows, `WM_DISPLAYCHANGE` and device arrival or removal, heard by a hidden window (live
//!   system, when an endpoint layer is in scope).
//!
//! Only the watched scope is re-probed. Event sources only receive or read; none changes state.

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc;
use std::thread;
use std::time::{Duration, Instant};

use displaycaps_model::{ProbeScope, Snapshot, SnapshotDiff};

use crate::probe::probe_after;
use crate::root::SystemRoot;
use crate::runtime::{ProbeOptions, Shared};

/// What triggered an update.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Cause {
    /// The first snapshot of the watch.
    Initial,
    /// The application called [`Watch::trigger`].
    Manual,
    /// The watch interval elapsed.
    Timer,
    /// A display was plugged or unplugged: a DRM hotplug uevent (a connector's state changed), or
    /// on Windows a device arrival or removal.
    Hotplug,
    /// KMS state changed (mode, HDR metadata, VRR or another property).
    KmsChange,
    /// The compositor reported an output change (mode, scale, HDR or another setting, or an
    /// output added or removed).
    CompositorChange,
    /// Windows announced a display change: `WM_DISPLAYCHANGE` (the desktop's resolution or the
    /// set of displays), or DXGI's factory went stale (an output changed, e.g. HDR switched).
    DisplayChange,
}

/// One update.
#[derive(Debug, Clone)]
pub struct WatchEvent {
    /// The new snapshot (also published as the runtime's latest).
    pub snapshot: Arc<Snapshot>,
    /// Changes against the previous snapshot of this watch.
    pub diff: SnapshotDiff,
    /// What triggered it.
    pub causes: Vec<Cause>,
    /// Time from noticing the trigger to the new snapshot.
    pub latency: Duration,
}

/// A handle that triggers a watch from any thread (for the C ABI, which keeps the watch itself on
/// its event thread). Triggering a finished watch does nothing.
#[derive(Debug, Clone)]
pub struct Trigger(mpsc::Sender<Cause>, Arc<AtomicBool>);

impl Trigger {
    /// Asks the watch to re-probe now.
    pub fn fire(&self) {
        let _ = self.0.send(Cause::Manual);
    }

    /// Stops the watch loop: [`Watch::recv`] then returns `None` once the updates already sent
    /// are taken. Dropping the [`Watch`] still joins its threads.
    pub fn stop(&self) {
        stop(&self.1, &self.0);
    }
}

/// Sets the stop flag and wakes the loop, which blocks on its channel while idle.
fn stop(flag: &AtomicBool, wake: &mpsc::Sender<Cause>) {
    flag.store(true, Ordering::SeqCst);
    let _ = wake.send(Cause::Manual);
}

/// A running watch. Dropping it stops the watch thread.
pub struct Watch {
    rx: mpsc::Receiver<WatchEvent>,
    trigger: mpsc::Sender<Cause>,
    stop: Arc<AtomicBool>,
    handle: Option<thread::JoinHandle<()>>,
    sources: Vec<thread::JoinHandle<()>>,
}

impl Watch {
    pub(crate) fn start(
        root: SystemRoot,
        scope: ProbeScope,
        opts: ProbeOptions,
        shared: Arc<Shared>,
    ) -> std::io::Result<Self> {
        let (tx, rx) = mpsc::channel();
        let (trigger, trigger_rx) = mpsc::channel();
        let stop = Arc::new(AtomicBool::new(false));
        let sources = if matches!(root, SystemRoot::Live) {
            sources::start(&scope, &opts, trigger.clone(), stop.clone())
        } else {
            vec![]
        };
        let s = stop.clone();
        let handle = thread::Builder::new()
            .name("displaycaps-watch".into())
            .spawn(move || run(root, scope, opts, shared, tx, trigger_rx, s))?;
        Ok(Self {
            rx,
            trigger,
            stop,
            handle: Some(handle),
            sources,
        })
    }

    /// Asks the watch to re-probe now. An update arrives only if something in scope changed.
    pub fn trigger(&self) {
        let _ = self.trigger.send(Cause::Manual);
    }

    /// A handle that triggers this watch from another thread.
    pub fn trigger_handle(&self) -> Trigger {
        Trigger(self.trigger.clone(), self.stop.clone())
    }

    /// Waits for the next update.
    pub fn recv(&self) -> Option<WatchEvent> {
        self.rx.recv().ok()
    }

    /// Waits up to `timeout` for the next update.
    pub fn recv_timeout(&self, timeout: Duration) -> Option<WatchEvent> {
        self.rx.recv_timeout(timeout).ok()
    }

    /// The next update, if one is waiting.
    pub fn try_recv(&self) -> Option<WatchEvent> {
        self.rx.try_recv().ok()
    }
}

impl Drop for Watch {
    fn drop(&mut self) {
        stop(&self.stop, &self.trigger);
        if let Some(h) = self.handle.take() {
            let _ = h.join();
        }
        // Each source looks at the stop flag at least every 250 ms (or after one KMS read).
        for h in self.sources.drain(..) {
            let _ = h.join();
        }
    }
}

fn run(
    root: SystemRoot,
    scope: ProbeScope,
    opts: ProbeOptions,
    shared: Arc<Shared>,
    tx: mpsc::Sender<WatchEvent>,
    triggers: mpsc::Receiver<Cause>,
    stop: Arc<AtomicBool>,
) {
    let trace = std::env::var_os("DISPLAYCAPS_WATCH_TRACE").is_some();
    let probe = |previous: Option<&Snapshot>| {
        let mut snap = probe_after(&root, &scope, &opts, previous);
        snap.generation = shared.next_generation();
        shared.publish(snap)
    };
    let t0 = Instant::now();
    let mut prev = probe(None);
    let first = WatchEvent {
        snapshot: prev.clone(),
        diff: SnapshotDiff {
            from_generation: 0,
            to_generation: prev.generation,
            added: prev.endpoints.iter().map(|e| e.id.clone()).collect(),
            ..SnapshotDiff::default()
        },
        causes: vec![Cause::Initial],
        latency: t0.elapsed(),
    };
    if tx.send(first).is_err() {
        return;
    }
    let mut next_timer = opts.watch_interval.map(|d| Instant::now() + d);
    while !stop.load(Ordering::SeqCst) {
        let mut causes = vec![];
        // Idle, the loop sleeps in the channel until a trigger, the timer or a stop (which also
        // sends a wake-up): no polling (refinement C-23).
        let got = match next_timer {
            Some(at) => triggers.recv_timeout(at.saturating_duration_since(Instant::now())),
            None => triggers
                .recv()
                .map_err(|_| mpsc::RecvTimeoutError::Disconnected),
        };
        match got {
            Ok(c) => {
                // Coalesce a burst of triggers into one re-probe.
                causes.push(c);
                while let Ok(c) = triggers.try_recv() {
                    if !causes.contains(&c) {
                        causes.push(c);
                    }
                }
            }
            Err(mpsc::RecvTimeoutError::Timeout) => {}
            Err(mpsc::RecvTimeoutError::Disconnected) => return,
        }
        if stop.load(Ordering::SeqCst) {
            return;
        }
        if let (Some(at), Some(every)) = (next_timer, opts.watch_interval)
            && Instant::now() >= at
        {
            next_timer = Some(Instant::now() + every);
            causes.push(Cause::Timer);
        }
        if causes.is_empty() {
            continue;
        }
        let noticed = Instant::now();
        let snap = probe(Some(prev.as_ref()));
        let diff = snap.diff(&prev);
        let latency = noticed.elapsed();
        if trace {
            eprintln!(
                "watch: probe {:.2} ms, causes {causes:?}",
                latency.as_secs_f64() * 1e3
            );
        }
        prev = snap.clone();
        if diff.is_empty() {
            continue;
        }
        let ev = WatchEvent {
            snapshot: snap,
            diff,
            causes,
            latency,
        };
        if tx.send(ev).is_err() {
            return;
        }
    }
}

/// Event sources: threads that push [`Cause`]s until the watch stops.
mod sources {
    use std::sync::Arc;
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::sync::mpsc::Sender;
    use std::thread;
    use std::time::Duration;

    use displaycaps_model::{LayerKind, ProbeScope};

    use super::Cause;
    use crate::drm;
    use crate::environment::Env;
    use crate::root::SystemRoot;
    use crate::runtime::ProbeOptions;

    /// How long a source blocks before looking at the stop flag: four idle wake-ups a second per
    /// source, and a watch stops within this long.
    const POLL: Duration = Duration::from_millis(250);
    /// The KMS change poll's step (its interval is at least 100 ms).
    const KMS_STEP: Duration = Duration::from_millis(100);

    pub(super) fn start(
        scope: &ProbeScope,
        opts: &ProbeOptions,
        tx: Sender<Cause>,
        stop: Arc<AtomicBool>,
    ) -> Vec<thread::JoinHandle<()>> {
        let mut handles = vec![];
        #[cfg(target_os = "linux")]
        if drm::in_scope(scope)
            && let Ok(listener) = drm::uevent::Listener::open(POLL)
        {
            let (tx, stop) = (tx.clone(), stop.clone());
            if let Ok(h) = thread::Builder::new()
                .name("displaycaps-uevent".into())
                .spawn(move || {
                    while !stop.load(Ordering::SeqCst) {
                        let hotplug = match listener.next() {
                            Ok(Some(ev)) => ev.hotplug || ev.action != "change",
                            Ok(None) => false,
                            // The socket overran (a burst of events): some were lost, so re-probe.
                            Err(e) if e.raw_os_error() == Some(nix::libc::ENOBUFS) => true,
                            Err(_) => return,
                        };
                        if hotplug && tx.send(Cause::Hotplug).is_err() {
                            return;
                        }
                    }
                })
            {
                handles.push(h);
            }
        }
        // The KMS change poll is opt-in: `kms_poll_interval` is `None` unless the app sets it.
        if let (true, Some(every)) = (
            scope.layers.includes(&LayerKind::Kms),
            opts.kms_poll_interval,
        ) {
            let env = Env::for_probe(&SystemRoot::Live, opts);
            let scope = scope.clone();
            let (tx, stop) = (tx.clone(), stop.clone());
            let every = every.max(KMS_STEP);
            if let Ok(h) = thread::Builder::new()
                .name("displaycaps-kms-poll".into())
                .spawn(move || {
                    // Each read re-checks the session and which cards drive an output.
                    let mut last = drm::kms_signature(&scope, &env);
                    let mut waited = Duration::ZERO;
                    while !stop.load(Ordering::SeqCst) {
                        thread::sleep(KMS_STEP);
                        waited += KMS_STEP;
                        if waited < every {
                            continue;
                        }
                        waited = Duration::ZERO;
                        let now = drm::kms_signature(&scope, &env);
                        if now != last {
                            last = now;
                            if tx.send(Cause::KmsChange).is_err() {
                                return;
                            }
                        }
                    }
                })
            {
                handles.push(h);
            }
        }
        #[cfg(windows)]
        if crate::windows::endpoints::in_scope(scope)
            && let Some(s) = crate::windows::events::start(tx.clone(), stop.clone(), POLL)
        {
            handles.push(s.handle);
        }
        if scope.layers.includes(&LayerKind::Compositor) {
            let env = Env::for_probe(&SystemRoot::Live, opts);
            if let Some(h) = crate::compositor::watch_source(&env, tx.clone(), stop.clone(), POLL) {
                handles.push(h);
            }
        }
        handles
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::runtime::Runtime;
    use crate::testutil::TempFixture;
    use displaycaps_model::LayerKind;

    const WAIT: Duration = Duration::from_secs(5);

    fn scope() -> ProbeScope {
        ProbeScope::nothing().with_layer(LayerKind::Environment)
    }

    #[test]
    fn initial_event_then_only_real_changes() {
        let f = TempFixture::new("ID=debian\nVERSION_ID=\"12\"\n");
        let rt = Runtime::new(SystemRoot::fixture(f.path()).unwrap()).unwrap();
        let w = rt.watch(&scope(), &ProbeOptions::default()).unwrap();
        let first = w.recv_timeout(WAIT).expect("initial snapshot");
        assert_eq!(first.causes, [Cause::Initial]);
        assert_eq!(first.diff.from_generation, 0);
        assert!(first.snapshot.environment.is_some());

        // Nothing changed: the trigger re-probes but delivers nothing.
        w.trigger();
        assert!(w.recv_timeout(Duration::from_millis(200)).is_none());

        // The system changed: one event with the diff.
        f.set_os_release("ID=debian\nVERSION_ID=\"13\"\n");
        w.trigger();
        let ev = w.recv_timeout(WAIT).expect("changed snapshot");
        assert_eq!(ev.causes, [Cause::Manual]);
        assert!(ev.diff.system_changed);
        assert!(ev.snapshot.generation > first.snapshot.generation);
        assert_eq!(rt.latest().unwrap().generation, ev.snapshot.generation);
    }

    #[test]
    fn timer_triggers_reprobes() {
        let f = TempFixture::new("ID=debian\n");
        let rt = Runtime::new(SystemRoot::fixture(f.path()).unwrap()).unwrap();
        let opts = ProbeOptions::default().with_watch_interval(Duration::from_millis(20));
        let w = rt.watch(&scope(), &opts).unwrap();
        w.recv_timeout(WAIT).expect("initial snapshot");
        f.set_os_release("ID=ubuntu\nID_LIKE=debian\n");
        let ev = w.recv_timeout(WAIT).expect("timer update");
        assert!(ev.causes.contains(&Cause::Timer));
        assert!(ev.diff.system_changed);
    }

    #[test]
    fn dropping_the_watch_stops_it() {
        let f = TempFixture::new("ID=debian\n");
        let rt = Runtime::new(SystemRoot::fixture(f.path()).unwrap()).unwrap();
        let w = rt.watch(&scope(), &ProbeOptions::default()).unwrap();
        w.recv_timeout(WAIT).expect("initial snapshot");
        let start = Instant::now();
        drop(w);
        assert!(start.elapsed() < Duration::from_secs(2));
    }
}
