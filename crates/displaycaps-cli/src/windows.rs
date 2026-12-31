// SPDX-License-Identifier: LGPL-2.1-or-later
//! The Windows side of `displaycaps capture`: this library's display facts, masked before they
//! are written. Plain data, so it is tested on every OS.
//!
//! Masked, on top of the rules in [`crate::redact`]:
//! - device instance ids (monitors, adapters): the part Plug and Play makes up for this machine
//!   and port becomes `id1`, `id2`, … in the order found. The same device keeps its number within
//!   a capture, which joins a display to its EDID and driver, and the numbers link no two
//!   captures;
//! - PCI subsystem (board) ids inside them → zeros;
//! - monitors' containers → `container1`, …, numbered the same way. Live snapshots have a hash
//!   instead, by which the caps libraries join a monitor to its other devices; in a capture it would
//!   link every capture of the same monitor;
//! - EDID serials → cleared ([`WindowsFacts::redact`]);
//! - the computer's name, the account name and the profile folder's name, in any case.
//!
//! Each document is then searched for what the rules should have caught ([`leaks`]). One that still
//! holds something is left out, so nobody sends it unknowingly.

use std::collections::HashMap;
use std::sync::LazyLock;

use displaycaps_backends::windows::facts::{WindowsFacts, instance_of};
use regex::Regex;

use crate::redact::{Redactor, leaks};

/// The Windows rules, one line each, for the manifest.
pub const RULES: &[&str] = &[
    "Windows device instance ids numbered per capture (id1, id2, ..)",
    "PCI subsystem ids in Windows device ids zeroed",
    "Windows monitor container ids numbered per capture (container1, container2, ..)",
    "computer, account and profile folder names replaced, in any case",
];

static SUBSYS: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"(?i)SUBSYS_[0-9a-f]{8}").expect("regex"));

/// The numbers given to device instances, by upper-case instance id.
#[derive(Default)]
struct Ids(HashMap<String, usize>);

impl Ids {
    fn instance(&mut self, id: &str) -> String {
        let next = self.0.len() + 1;
        let n = *self.0.entry(id.to_ascii_uppercase()).or_insert(next);
        let mut parts = id.splitn(3, '\\');
        match (parts.next(), parts.next(), parts.next()) {
            (Some(bus), Some(device), Some(_)) => {
                let device = SUBSYS.replace_all(device, "SUBSYS_00000000");
                format!(r"{bus}\{device}\id{n}")
            }
            _ => format!("id{n}"),
        }
    }

    /// Masks the instances seen so far where they stand in free text, such as an error.
    fn text(&self, s: &str) -> String {
        let mut out = s.to_string();
        for (id, n) in &self.0 {
            // The part made up for this machine; `0000` and the like name nothing.
            let Some(tail) = id.splitn(3, '\\').nth(2).filter(|t| t.len() > 4) else {
                continue;
            };
            let find = Regex::new(&format!("(?i){}", regex::escape(tail))).expect("regex");
            out = find.replace_all(&out, format!("id{n}")).into_owned();
        }
        SUBSYS.replace_all(&out, "SUBSYS_00000000").into_owned()
    }

    /// A device path; one of another form is dropped, as what it holds isn't known.
    fn path(&mut self, path: &str) -> Option<String> {
        let id = self.instance(&instance_of(path)?).replace('\\', "#");
        Some(format!(
            r"\\?\{id}#{{00000000-0000-0000-0000-000000000000}}"
        ))
    }
}

/// The facts as the capture saves them: masked, as JSON.
pub fn document(mut facts: WindowsFacts, redactor: &Redactor) -> Result<String, String> {
    facts.redact();
    let mut ids = Ids::default();
    for p in &mut facts.paths {
        p.adapter_path = p.adapter_path.as_deref().and_then(|x| ids.path(x));
        p.monitor_path = p.monitor_path.as_deref().and_then(|x| ids.path(x));
    }
    for d in &mut facts.drivers {
        d.instance_id = ids.instance(&d.instance_id);
    }
    for m in &mut facts.monitors {
        m.instance_id = ids.instance(&m.instance_id);
        // Hashed just now. The null container names nothing and stays.
        if let Some(c) = m.container().map(|c| redactor.container(c)) {
            m.container_id = Some(c);
        }
    }
    for e in &mut facts.errors {
        *e = ids.text(e);
    }
    for m in &mut facts.monitors {
        for e in [&mut m.error, &mut m.container_error].into_iter().flatten() {
            *e = ids.text(e);
        }
    }
    checked(&facts, redactor)
}

/// A document of this library's own facts as the capture saves it: the common rules applied, then
/// searched. The reason for leaving one out names the kind of thing found, never the thing.
pub fn checked<T: serde::Serialize>(facts: &T, redactor: &Redactor) -> Result<String, String> {
    let mut v = serde_json::to_value(facts).map_err(|e| e.to_string())?;
    redactor.values(&mut v);
    let text = serde_json::to_string_pretty(&v).map_err(|e| e.to_string())?;
    let mut kinds: Vec<String> = leaks(&text)
        .iter()
        .map(|l| {
            l.rsplit_once(' ')
                .map_or("something", |(kind, _)| kind)
                .to_string()
        })
        .collect();
    kinds.sort();
    kinds.dedup();
    if kinds.is_empty() {
        Ok(text)
    } else {
        Err(format!(
            "left out: the masking missed something that can identify this machine ({}). Please \
             report this, without the data",
            kinds.join(", ")
        ))
    }
}

/// The names to replace: the computer's, and the user's account and profile folder.
pub fn redactor(var: impl Fn(&str) -> Option<String>) -> Redactor {
    let profile = var("USERPROFILE").and_then(|p| {
        p.rsplit(['\\', '/'])
            .find(|x| !x.is_empty())
            .map(String::from)
    });
    let users: Vec<String> = var("USERNAME").into_iter().chain(profile).collect();
    Redactor::for_windows(var("COMPUTERNAME").as_deref(), &users)
}

/// This library's live reader.
#[cfg(windows)]
pub fn live() -> Result<WindowsFacts, String> {
    Ok(displaycaps_backends::windows::live::read())
}

/// Captures of the Windows display facts are made on Windows.
#[cfg(not(windows))]
pub fn live() -> Result<WindowsFacts, String> {
    Err("not running on Windows".into())
}

#[cfg(test)]
mod tests {
    use super::*;
    use displaycaps_backends::windows::facts::{DriverFacts, MonitorFacts, PathFacts};

    /// Made-up originals, each of which must be gone from the document.
    const COMPUTER: &str = "DESK-7Q2XK";
    const ACCOUNT: &str = "Jo.Sample";
    const FOLDER: &str = "josam";
    const MONITOR: &str = "7&2C4E91A3&1&UID4357";
    const MONITOR_2: &str = "7&2C4E91A3&1&UID4358";
    const ADAPTER: &str = "6&3B5D70F&0&00000019";
    const SUBSYSTEM: &str = "C75A1462";
    const CONTAINER: &str = "6f5c3a2e-1b4d-4c8e-9a7f-2d3e4f5a6b7c";
    const NUMBER: [u8; 4] = [0xA1, 0xB2, 0xC3, 0xD4];
    const SERIAL: &str = "QX7731Z";
    /// Kept: a driver version that looks like an address.
    const VERSION: &str = "10.18.10.4"; // pii-scan: allow (a version string in a redaction test)

    /// An EDID with a serial number and a serial descriptor.
    fn edid() -> Vec<u8> {
        let mut e = vec![0u8; 128];
        e[..8].copy_from_slice(&[0, 255, 255, 255, 255, 255, 255, 0]);
        e[12..16].copy_from_slice(&NUMBER);
        e[18..20].copy_from_slice(&[1, 4]);
        e[54..59].copy_from_slice(&[0, 0, 0, 0xFF, 0]);
        e[59..72].fill(b' ');
        e[59..59 + SERIAL.len()].copy_from_slice(SERIAL.as_bytes());
        e[59 + SERIAL.len()] = b'\n';
        let sum = e[..127].iter().fold(0u8, |a, b| a.wrapping_add(*b));
        e[127] = 0u8.wrapping_sub(sum);
        e
    }

    fn hex(b: &[u8]) -> String {
        b.iter().map(|x| format!("{x:02x}")).collect()
    }

    fn facts() -> WindowsFacts {
        let guid = "{e6f07b5f-ee97-4a90-b076-33f57bf4eaa7}";
        let gpu = format!("PCI\\VEN_10DE&DEV_2684&SUBSYS_{SUBSYSTEM}&REV_A1\\{ADAPTER}");
        let path = |monitor: &str| PathFacts {
            adapter_path: Some(format!(r"\\?\{}#{guid}", gpu.replace('\\', "#"))),
            monitor_path: Some(format!(
                r"\\?\DISPLAY#TST0001#{}#{guid}",
                monitor.to_ascii_lowercase()
            )),
            ..PathFacts::default()
        };
        WindowsFacts {
            paths: vec![path(MONITOR), path(MONITOR_2)],
            drivers: vec![DriverFacts {
                instance_id: gpu,
                service: Some("nvlddmkm".into()),
                version: Some(VERSION.into()),
                provider: None,
                date: None,
            }],
            monitors: vec![
                MonitorFacts {
                    instance_id: format!(r"DISPLAY\TST0001\{MONITOR}"),
                    edid_hex: Some(hex(&edid())),
                    container_id: Some(CONTAINER.into()),
                    ..MonitorFacts::default()
                },
                MonitorFacts {
                    instance_id: format!(r"DISPLAY\TST0001\{MONITOR_2}"),
                    ..MonitorFacts::default()
                },
            ],
            errors: vec![
                format!(
                    r"C:\Users\{FOLDER}\x on {} for {}: 5",
                    COMPUTER.to_ascii_lowercase(),
                    ACCOUNT.to_ascii_uppercase()
                ),
                // An instance id inside an error's text.
                format!(r"open DISPLAY\TST0001\{MONITOR}: 5"),
                format!(r"open PCI\VEN_10DE&DEV_2684&SUBSYS_{SUBSYSTEM}&REV_A1\{ADAPTER}: 5"),
            ],
            ..WindowsFacts::default()
        }
    }

    fn names() -> Redactor {
        redactor(|k| match k {
            "COMPUTERNAME" => Some(COMPUTER.into()),
            "USERNAME" => Some(ACCOUNT.into()),
            "USERPROFILE" => Some(format!(r"C:\Users\{FOLDER}")),
            _ => None,
        })
    }

    #[test]
    fn nothing_that_names_the_person_or_the_machine_is_left() {
        let originals = [
            COMPUTER.to_string(),
            ACCOUNT.to_string(),
            FOLDER.to_string(),
            MONITOR.to_string(),
            MONITOR_2.to_string(),
            ADAPTER.to_string(),
            SUBSYSTEM.to_string(),
            CONTAINER.to_string(),
            hex(&NUMBER),
            hex(SERIAL.as_bytes()),
        ];
        let search = |text: &str| -> Vec<String> {
            let text = text.to_ascii_lowercase();
            originals
                .iter()
                .filter(|o| text.contains(&o.to_ascii_lowercase()))
                .cloned()
                .collect()
        };
        // The search itself works: every original is in the facts as read.
        let raw = serde_json::to_string(&facts()).unwrap();
        assert_eq!(search(&raw), originals);
        assert!(!leaks(&raw).is_empty());

        let masked = document(facts(), &names()).unwrap();
        assert_eq!(search(&masked), Vec::<String>::new(), "{masked}");
        assert_eq!(leaks(&masked), Vec::<String>::new(), "{masked}");
        // Nor a hash, which would be the same in every capture of this monitor.
        assert!(!masked.contains("sha256:"), "{masked}");
        assert!(masked.contains(r#""container1""#), "{masked}");
    }

    #[test]
    fn a_document_that_still_names_the_machine_is_left_out() {
        // A device no list has, so no rule knows its id.
        let stray = "8&1F2E3D4C&0&UID9";
        let mut f = facts();
        f.errors
            .push(format!(r"open USB\VID_0000&PID_0000\{stray}: 5"));
        let why = document(f, &names()).unwrap_err();
        assert!(why.contains("device instance"), "{why}");
        assert!(!why.contains(stray), "{why}");
    }

    #[test]
    fn a_masked_capture_still_joins_its_displays() {
        let f: WindowsFacts = serde_json::from_str(&document(facts(), &names()).unwrap()).unwrap();
        let id = |p: &PathFacts| instance_of(p.monitor_path.as_deref().unwrap()).unwrap();
        for (p, m) in f.paths.iter().zip(&f.monitors) {
            assert!(id(p).eq_ignore_ascii_case(&m.instance_id), "{p:?} {m:?}");
        }
        assert_ne!(id(&f.paths[0]), id(&f.paths[1]));
        // The model stays; so do the driver and its version.
        assert!(f.monitors[0].instance_id.starts_with(r"DISPLAY\TST0001\id"));
        let d = f.driver_for(&f.paths[0]).unwrap();
        assert_eq!(d.version.as_deref(), Some(VERSION));
        assert!(d.instance_id.contains("VEN_10DE&DEV_2684&SUBSYS_00000000"));
    }

    #[test]
    fn a_device_path_of_another_form_is_dropped() {
        assert_eq!(Ids::default().path(r"\\?\odd"), None);
        assert_eq!(Ids::default().instance("odd"), "id1");
    }
}
