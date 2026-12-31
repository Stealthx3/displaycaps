// SPDX-License-Identifier: LGPL-2.1-or-later
//! Windows (release 1.2, `docs/WINDOWS.md`).
//!
//! - [`facts`]: what Windows reports about its displays, as plain data, on every OS.
//! - `live`: the passive reader (Windows only).
//!
//! - `endpoints`: snapshot endpoints from the facts (sink chain, host hardware, driver, link and
//!   DWM's state as the compositor layer).
//! - `events`: the watch's change source (`WM_DISPLAYCHANGE`, device changes).
//!
//! Snapshots take the environment layer and, live, the endpoints from here.

pub(crate) mod endpoints;
pub(crate) mod events;
pub mod facts;
#[cfg(windows)]
pub mod live;

use displaycaps_model::{
    CompositorInfo, CompositorKind, DistroFamily, EnvironmentInfo, LayerKind, OsInfo, Provenance,
    Sandbox, SessionInfo, SessionKind, Source, UnknownReason, Value,
};

use facts::{OsFacts, WindowsFacts};

use crate::root::SystemRoot;

/// The capture entry (`commands/<name>.json`) that holds [`WindowsFacts`].
pub const CAPTURED: &str = "displaycaps-windows";

/// The display facts of a Windows capture, or why they can't be used; `None` for the live system
/// and for captures of other systems. Plain data, so a Windows capture replays on every OS.
pub(crate) fn captured(root: &SystemRoot) -> Option<Result<WindowsFacts, String>> {
    let (cmd, out) = root.captured_command(CAPTURED)?;
    Some(match out {
        Some(b) => serde_json::from_slice(&b).map_err(|e| format!("{CAPTURED}.json: {e}")),
        None => Err(cmd
            .skipped
            .unwrap_or_else(|| "the capture has no display facts".into())),
    })
}

/// The environment layer on Windows.
#[cfg_attr(not(windows), allow(dead_code))] // tested everywhere, used on Windows
pub(crate) fn environment(
    os: Option<&OsFacts>,
    app_container: Option<bool>,
    now: u64,
) -> EnvironmentInfo {
    let p = |call: &str| Provenance {
        layer: LayerKind::Environment,
        source: Source::api("Win32", call),
        read_at_ms: now,
    };
    let token = "GetTokenInformation (TokenIsAppContainer)";
    EnvironmentInfo {
        os: match os {
            Some(o) => Value::measured(
                OsInfo {
                    id: "windows".into(),
                    version_id: Some(o.build.clone()),
                    family: DistroFamily::Windows,
                },
                p(r"HKLM\SOFTWARE\Microsoft\Windows NT\CurrentVersion"),
            ),
            None => Value::unknown(
                UnknownReason::ReadError,
                Some("the Windows version wasn't readable".into()),
            ),
        },
        kernel: Value::unknown(
            UnknownReason::NotExposed,
            Some("Windows: the build is in os.version_id".into()),
        ),
        sandbox: match app_container {
            Some(true) => Value::measured(Sandbox::AppContainer, p(token)),
            Some(false) => Value::measured(Sandbox::None, p(token)),
            None => Value::unknown(
                UnknownReason::ReadError,
                Some("the process token wasn't readable".into()),
            ),
        },
        session: Value::measured(
            SessionInfo {
                kind: SessionKind::Windows,
                // Always there: Windows 8 and later can't turn it off.
                compositor: Some(CompositorInfo {
                    kind: CompositorKind::Dwm,
                    name: "Desktop Window Manager".into(),
                    version: None,
                }),
                protocols: vec![],
            },
            Provenance {
                source: Source::derived("Windows has one display session type"),
                ..p("")
            },
        ),
        graphics_driver: None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_environment_names_windows_and_its_build() {
        let os = OsFacts {
            build: "26200".into(),
            display_version: Some("25H2".into()),
        };
        let e = environment(Some(&os), Some(false), 7);
        let o = e.os.known().unwrap();
        assert_eq!(
            (o.id.as_str(), o.version_id.as_deref()),
            ("windows", Some("26200"))
        );
        assert_eq!(o.family, DistroFamily::Windows);
        assert_eq!(e.sandbox.known(), Some(&Sandbox::None));
        let session = e.session.known().unwrap();
        assert_eq!(session.kind, SessionKind::Windows);
        assert_eq!(
            session.compositor.as_ref().map(|c| c.kind),
            Some(CompositorKind::Dwm)
        );
        assert_eq!(
            environment(Some(&os), Some(true), 7).sandbox.known(),
            Some(&Sandbox::AppContainer)
        );
    }

    #[test]
    fn unreadable_parts_are_unknown() {
        let e = environment(None, None, 7);
        assert!(e.os.known().is_none());
        assert!(e.sandbox.known().is_none());
    }
}
