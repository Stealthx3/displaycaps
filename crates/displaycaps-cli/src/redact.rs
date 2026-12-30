// SPDX-License-Identifier: LGPL-2.1-or-later
// Copied from AudioCaps v1.0.0 (commit 24ef6cd) crates/audiocaps-cli/src/redact.rs; the Bluetooth
// and sound-server specifics are dropped, the address, host, user and serial rules are kept. The
// numbered documentation addresses follow AudioCaps `main` (e7a7113); numbered serials and email
// addresses follow the refinement pass of 30 Dec 2026 (C-15).
//! Redaction of captured text and JSON before anything is written to disk.
//!
//! Rules (also recorded in each capture's manifest):
//! - MAC addresses (`:`, `_` or `-` separated) → documentation addresses `00:00:5E:00:53:xx`
//!   (RFC 7042), numbered in order of first appearance within one capture, so nothing links one
//!   capture to the next
//! - IPv4 addresses other than loopback and 0.0.0.0 → `redacted-ipv4`; IPv6 with `::` → `redacted-ipv6`.
//!   A dotted number after a `…version` key on the same line (vulkaninfo's
//!   `conformanceVersion`) is a version, not an address, and is kept
//! - PCI subsystem (board) ids in `uevent` (`PCI_SUBSYS_ID`, the `sv`/`sd` part of `MODALIAS`) → zeros
//! - The host name and user name of the capturing machine → `redacted-host`, `redacted-user`
//! - JSON keys containing `serial` → `redacted-serial-<n>`, numbered per capture like addresses;
//!   machine/session ids → `redacted`
//! - Email addresses → `redacted-email`
//! - EDID serial number fields (see `displaycaps_parse::edid::redact_serials`)

use std::collections::HashMap;
use std::sync::{Arc, LazyLock, Mutex};

use regex::Regex;
use serde_json::Value as Json;

static MAC: LazyLock<Regex> = LazyLock::new(|| {
    // No \b: addresses often follow `_` (`dev_AA_BB_…`), which is a word character.
    // Boundaries are checked by hand in `mac_spans`.
    Regex::new(r"(?i)[0-9a-f]{2}([:_-])[0-9a-f]{2}(?:[:_-][0-9a-f]{2}){4}").expect("regex")
});
static UUID: LazyLock<Regex> = LazyLock::new(|| {
    // Device, board and filesystem UUIDs identify one machine (e.g. vulkaninfo's deviceUUID).
    Regex::new(r"(?i)\b[0-9a-f]{8}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{12}\b")
        .expect("regex")
});

static EMAIL: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"\b[A-Za-z0-9._%+-]+@[A-Za-z0-9-]+(?:\.[A-Za-z0-9-]+)*\.[A-Za-z]{2,}\b")
        .expect("regex")
});

static IPV4: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"\b(?:25[0-5]|2[0-4]\d|1?\d?\d)(?:\.(?:25[0-5]|2[0-4]\d|1?\d?\d)){3}\b")
        .expect("regex")
});
static SUBSYS_ID: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"PCI_SUBSYS_ID=[0-9A-Fa-f]{4}:[0-9A-Fa-f]{4}").expect("regex"));
static MODALIAS_SUBSYS: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"sv[0-9A-Fa-f]{8}sd[0-9A-Fa-f]{8}").expect("regex"));

/// Whether the dotted number at `start` follows a `…version` key on its line.
fn is_version(s: &str, start: usize) -> bool {
    let line_start = s[..start].rfind('\n').map_or(0, |i| i + 1);
    s[line_start..start]
        .to_ascii_lowercase()
        .contains("version")
}

static IPV6: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"(?i)\b(?:[0-9a-f]{1,4}:){1,7}:(?:[0-9a-f]{1,4}(?::[0-9a-f]{1,4}){0,6})?\b|(?i)\b(?:[0-9a-f]{1,4}:){7}[0-9a-f]{1,4}\b")
        .expect("regex")
});

/// Byte spans of MAC-like addresses that are not part of a longer hex/colon run.
fn mac_spans(s: &str) -> Vec<(usize, usize)> {
    let b = s.as_bytes();
    let edge = |c: u8| c.is_ascii_hexdigit() || c == b':';
    MAC.find_iter(s)
        .filter(|m| {
            let before = m.start().checked_sub(1).map(|i| b[i]);
            let after = b.get(m.end()).copied();
            !before.is_some_and(edge) && !after.is_some_and(edge)
        })
        .map(|m| (m.start(), m.end()))
        .collect()
}

/// Whether a MAC-like match is in the documentation range `00:00:5E:00:53:xx` (any separator).
fn is_doc_mac(m: &str) -> bool {
    m.len() == 17
        && m[..15]
            .replace(['_', '-'], ":")
            .eq_ignore_ascii_case("00:00:5e:00:53:")
}

/// Values seen so far in one capture, in order of first appearance.
#[derive(Debug, Default)]
struct Seen {
    macs: HashMap<String, usize>,
    serials: HashMap<String, usize>,
}

/// Identity of the capturing machine, replaced wherever it appears. Clones share one numbering,
/// so one capture numbers its addresses and serials once.
#[derive(Debug, Clone, Default)]
pub struct Redactor {
    host: Option<Regex>,
    user: Option<Regex>,
    /// Leave documentation addresses and numbered serials alone (when re-redacting an already
    /// redacted fixture).
    keep_pseudo: bool,
    /// Numbering instead of hashing keeps one device stable within a capture without making it
    /// linkable across captures, or reversible by trying candidates.
    seen: Arc<Mutex<Seen>>,
}

fn word(s: &str) -> Option<Regex> {
    let s = s.trim();
    (s.len() >= 2).then(|| Regex::new(&format!(r"\b{}\b", regex::escape(s))).expect("regex"))
}

/// The rules, one line each, for the manifest.
pub const RULES: &[&str] = &[
    "MAC addresses replaced by documentation addresses (00:00:5E:00:53:xx), numbered per capture",
    "IPv4 (except loopback) and IPv6 addresses replaced",
    "host name and user name of the capturing machine replaced",
    "JSON values under keys containing 'serial' numbered per capture; machine and session ids removed",
    "email addresses replaced",
    "UUIDs (device, board, filesystem) replaced by a zero UUID",
    "EDID numeric serial, serial descriptor and DisplayID product serial cleared, checksums fixed",
    "DMI serials, product UUID and USB serial attributes are never collected",
    "PCI subsystem (board) ids are not collected; in uevent they are zeroed",
];

impl Redactor {
    /// A redactor for this host and user.
    pub fn new(host: Option<&str>, user: Option<&str>) -> Self {
        Self {
            host: host.and_then(word),
            user: user.and_then(word),
            keep_pseudo: false,
            seen: Arc::default(),
        }
    }

    /// A redactor for fixtures that were already redacted: pseudo addresses stay as they are.
    pub fn for_redacted_fixture() -> Self {
        Self {
            keep_pseudo: true,
            ..Self::default()
        }
    }

    fn macs(&self, s: &str) -> String {
        let mut out = String::with_capacity(s.len());
        let mut last = 0;
        for (a, z) in mac_spans(s) {
            let m = &s[a..z];
            out.push_str(&s[last..a]);
            if self.keep_pseudo && is_doc_mac(m) {
                out.push_str(m);
            } else {
                let sep = &m[2..3];
                let key = m.replace(['_', '-'], ":").to_ascii_lowercase();
                let n = self.number(key, |s| &mut s.macs);
                // Wraps after 256 devices in one capture; never reached in practice.
                let last = format!("{:02X}", n % 256);
                out.push_str(&["00", "00", "5E", "00", "53", &last].join(sep));
            }
            last = z;
        }
        out.push_str(&s[last..]);
        out
    }

    /// The number of `key` in one of the capture's tables, the next one when it's new.
    fn number(
        &self,
        key: String,
        table: impl FnOnce(&mut Seen) -> &mut HashMap<String, usize>,
    ) -> usize {
        let mut seen = self.seen.lock().unwrap_or_else(|e| e.into_inner());
        let t = table(&mut seen);
        let next = t.len();
        *t.entry(key).or_insert(next)
    }

    /// Redacts free text.
    pub fn text(&self, s: &str) -> String {
        let mut out = self.macs(s);
        out = EMAIL.replace_all(&out, "redacted-email").into_owned();
        out = UUID
            .replace_all(&out, "00000000-0000-0000-0000-000000000000")
            .into_owned();
        let mut ip = String::with_capacity(out.len());
        let mut last = 0;
        for m in IPV4.find_iter(&out) {
            ip.push_str(&out[last..m.start()]);
            match m.as_str() {
                "127.0.0.1" | "0.0.0.0" => ip.push_str(m.as_str()),
                _ if is_version(&out, m.start()) => ip.push_str(m.as_str()),
                _ => ip.push_str("redacted-ipv4"),
            }
            last = m.end();
        }
        ip.push_str(&out[last..]);
        out = ip;
        out = SUBSYS_ID
            .replace_all(&out, "PCI_SUBSYS_ID=0000:0000")
            .into_owned();
        out = MODALIAS_SUBSYS
            .replace_all(&out, "sv00000000sd00000000")
            .into_owned();
        out = IPV6
            .replace_all(&out, |c: &regex::Captures<'_>| match &c[0] {
                "::1" | "::" => c[0].to_string(),
                _ => "redacted-ipv6".to_string(),
            })
            .into_owned();
        if let Some(h) = &self.host {
            out = h.replace_all(&out, "redacted-host").into_owned();
        }
        if let Some(u) = &self.user {
            out = u.replace_all(&out, "redacted-user").into_owned();
        }
        out
    }

    /// Redacts a JSON document in place.
    pub fn json(&self, v: &mut Json) {
        match v {
            Json::String(s) => *s = self.text(s),
            Json::Array(a) => a.iter_mut().for_each(|x| self.json(x)),
            Json::Object(map) => {
                // Keys can carry addresses too, so the map is rebuilt.
                let entries = std::mem::take(map);
                for (k, mut val) in entries {
                    self.entry(&k, &mut val);
                    map.insert(self.text(&k), val);
                }
            }
            _ => {}
        }
    }

    fn entry(&self, k: &str, val: &mut Json) {
        let kl = k.to_ascii_lowercase();
        if kl.contains("serial")
            && let Json::String(s) = val
        {
            if !(self.keep_pseudo && s.starts_with("redacted-serial-")) {
                let n = self.number(s.to_ascii_lowercase(), |t| &mut t.serials);
                *s = format!("redacted-serial-{n}");
            }
            return;
        }
        // PCI subsystem (board) ids, as drm_info -j reports them.
        if kl == "subsystem_vendor" || kl == "subsystem_device" {
            *val = Json::from(0);
            return;
        }
        if kl.contains("machine-id")
            || kl.contains("session-id")
            || kl == "host_name"
            || kl == "user_name"
        {
            *val = Json::String("redacted".into());
            return;
        }
        self.json(val);
    }
}

/// Patterns that must never appear in a redacted capture. Returns the offending matches.
pub fn leaks(text: &str) -> Vec<String> {
    let mut out: Vec<String> = mac_spans(text)
        .into_iter()
        .map(|(a, z)| &text[a..z])
        .filter(|m| !is_doc_mac(m))
        .map(|m| format!("mac {m}"))
        .collect();
    out.extend(
        EMAIL
            .find_iter(text)
            .map(|m| format!("email {}", m.as_str())),
    );
    out.extend(
        IPV4.find_iter(text)
            .filter(|m| !is_version(text, m.start()))
            .map(|m| m.as_str())
            .filter(|m| *m != "127.0.0.1" && *m != "0.0.0.0")
            .map(|m| format!("ipv4 {m}")),
    );
    out.extend(
        SUBSYS_ID
            .find_iter(text)
            .map(|m| m.as_str())
            .filter(|m| *m != "PCI_SUBSYS_ID=0000:0000")
            .map(|m| format!("pci-subsystem {m}")),
    );
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn uuids_are_replaced() {
        let r = Redactor::default();
        let t = r.text("deviceUUID = 4f651871-0a1b-2c3d-4e5f-60718293a4b5"); // pii-scan: allow (synthetic UUID)
        assert_eq!(t, "deviceUUID = 00000000-0000-0000-0000-000000000000");
    }

    #[test]
    fn macs_become_numbered_documentation_addresses() {
        let r = Redactor::default();
        let a = r.text("dev 02:00:00:AB:CD:01 and card.02_00_00_AB_CD_01"); // pii-scan: allow (synthetic addresses in a redaction test)
        assert!(!a.contains("AB:CD")); // pii-scan: allow (synthetic addresses in a redaction test)
        assert!(!a.contains("AB_CD"));
        let colon = a.split_whitespace().nth(1).unwrap();
        assert_eq!(colon, "00:00:5E:00:53:00"); // pii-scan: allow (documentation address)
        // Same address, different separators, same documentation address.
        assert!(a.contains(&colon.replace(':', "_")));
        assert!(leaks(&a).is_empty());
    }

    #[test]
    fn addresses_and_serials_are_numbered_per_capture() {
        let r = Redactor::default();
        let t = r.text("02:00:00:AB:CD:02 02:00:00:AB:CD:03 02-00-00-ab-cd-02"); // pii-scan: allow (synthetic addresses in a redaction test)
        assert_eq!(t, "00:00:5E:00:53:00 00:00:5E:00:53:01 00-00-5E-00-53-00"); // pii-scan: allow (documentation addresses)
        let mut v: Json =
            serde_json::json!([{"serial": "SN-B"}, {"serial": "SN-A"}, {"serial_number": "sn-b"}]);
        r.clone().json(&mut v);
        assert_eq!(
            v,
            serde_json::json!([{"serial": "redacted-serial-0"}, {"serial": "redacted-serial-1"}, {"serial_number": "redacted-serial-0"}])
        );
        // A new capture starts again: nothing links devices across captures.
        let other = "02:00:00:AB:CD:03"; // pii-scan: allow (synthetic address in a redaction test)
        assert_eq!(Redactor::default().text(other), "00:00:5E:00:53:00");
    }

    #[test]
    fn emails_are_replaced_and_flagged() {
        let r = Redactor::default();
        let t = r.text("Maintainer: Pat Example <pat@example.org>"); // pii-scan: allow (example.org address in a redaction test)
        assert_eq!(t, "Maintainer: Pat Example <redacted-email>");
        assert!(leaks(&t).is_empty());
        assert_eq!(leaks("contact pat@example.org").len(), 1); // pii-scan: allow (example.org address in a redaction test)
    }

    #[test]
    fn addresses_after_underscores_and_in_keys() {
        let r = Redactor::default();
        let mut v: Json =
            serde_json::json!({"/dev_00_00_5E_00_53_13": {"x": "dev_00_00_5E_00_53_13"}});
        r.json(&mut v);
        let s = v.to_string();
        assert!(!s.contains("00_00_5E_00_53_13"), "{s}");
        assert!(leaks(&s).is_empty());
        assert_eq!(leaks("path dev_02_00_00_AB_CD_01").len(), 1);
        // Only the documentation range passes the leak check, not any address starting with 02.
        assert_eq!(leaks("dev 02:1B:2C:3D:4E:5F").len(), 1); // pii-scan: allow (synthetic address in a redaction test)
        // Not an address: part of a longer hex/colon run.
        assert!(leaks("00:00:5e:00:53:13:77").is_empty()); // pii-scan: allow (synthetic addresses in a redaction test)
    }

    #[test]
    fn re_redaction_keeps_pseudo_addresses() {
        let once = Redactor::default().text("a 02:00:00:AB:CD:01"); // pii-scan: allow (synthetic addresses in a redaction test)
        let twice = Redactor::for_redacted_fixture().text(&once);
        assert_eq!(once, twice);
        let mut v: Json = serde_json::json!({"serial": "redacted-serial-3"});
        Redactor::for_redacted_fixture().json(&mut v);
        assert_eq!(v["serial"], "redacted-serial-3");
    }

    #[test]
    fn ips_host_user() {
        let r = Redactor::new(Some("lab-host"), Some("alex"));
        let t = r.text("sink 192.0.2.12 on lab-host by alex; lo 127.0.0.1; fe80::1c2b:3aff:fe4d:1"); // pii-scan: allow (synthetic addresses in a redaction test)
        assert_eq!(
            t,
            "sink redacted-ipv4 on redacted-host by redacted-user; lo 127.0.0.1; redacted-ipv6"
        );
    }

    #[test]
    fn json_serials_and_machine_ids() {
        let r = Redactor::default();
        let mut v: Json = serde_json::json!([
            {"info": {"props": {"device.serial": "ABC123", "device.name": "card1-HDMI-A-1"}}},
            {"machine-id": "0123456789abcdef", "host_name": "lab-host"}
        ]);
        r.json(&mut v);
        let s = v.to_string();
        assert!(!s.contains("ABC123"));
        assert!(!s.contains("0123456789abcdef"));
        assert!(!s.contains("lab-host"));
        assert!(s.contains("redacted-serial-"));
        assert!(s.contains("card1-HDMI-A-1"));
        assert!(leaks(&s).is_empty());
    }

    #[test]
    fn versions_are_not_addresses_and_board_ids_go() {
        let r = Redactor::default();
        assert_eq!(
            r.text("\tconformanceVersion = 1.3.8.3\n\tgateway 192.0.2.7"), // pii-scan: allow (synthetic address in a redaction test)
            "\tconformanceVersion = 1.3.8.3\n\tgateway redacted-ipv4" // pii-scan: allow (a version string in a redaction test)
        );
        let ev = "DRIVER=nvidia\nPCI_SUBSYS_ID=1A2B:3C4D\nMODALIAS=pci:v000010DEd00000000sv00001A2Bsd00003C4Dbc03sc00i00\n";
        let t = r.text(ev);
        assert!(t.contains("PCI_SUBSYS_ID=0000:0000"), "{t}");
        assert!(t.contains("sv00000000sd00000000bc03"), "{t}");
        assert!(leaks(&t).is_empty());
        assert_eq!(leaks(ev).len(), 1);
        assert!(leaks("conformanceVersion = 1.3.8.3").is_empty()); // pii-scan: allow (a version string in a redaction test)
        let mut v: Json = serde_json::json!({"device": {"subsystem_vendor": 6900, "subsystem_device": 4352, "vendor": 6900}});
        r.json(&mut v);
        assert_eq!(v["device"]["subsystem_vendor"], 0);
        assert_eq!(v["device"]["subsystem_device"], 0);
        assert_eq!(v["device"]["vendor"], 6900);
    }

    #[test]
    fn leak_scan_flags_real_addresses() {
        assert_eq!(leaks("x 02:00:00:ab:cd:13 y 198.51.100.4").len(), 2); // pii-scan: allow (synthetic addresses in a redaction test)
        assert!(leaks("x 00:00:5e:00:53:13").is_empty()); // pii-scan: allow (documentation address)
        assert!(leaks("version 0000:00:1f.3 1.4.2").is_empty()); // pii-scan: allow (synthetic addresses in a redaction test)
    }
}
