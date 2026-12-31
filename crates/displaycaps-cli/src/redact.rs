// SPDX-License-Identifier: LGPL-2.1-or-later
// Copied from AudioCaps v1.0.0 (commit 24ef6cd) crates/audiocaps-cli/src/redact.rs; the Bluetooth
// and sound-server specifics are dropped, the address, host, user and serial rules are kept.
//! Redaction of captured text and JSON before anything is written to disk.
//!
//! Rules (also recorded in each capture's manifest):
//! - MAC addresses (`:`, `_` or `-` separated) → stable pseudo address `02:..` from a hash
//! - IPv4 addresses other than loopback and 0.0.0.0 → `redacted-ipv4`; IPv6 with `::` → `redacted-ipv6`.
//!   A dotted number after a `…version` key on the same line (vulkaninfo's
//!   `conformanceVersion`) is a version, not an address, and is kept
//! - PCI subsystem (board) ids in `uevent` (`PCI_SUBSYS_ID`, the `sv`/`sd` part of `MODALIAS`) → zeros
//! - The host name and user name of the capturing machine → `redacted-host`, `redacted-user`
//! - JSON keys containing `serial` → `redacted-serial-<hash>`; machine/session ids → `redacted`
//! - EDID serial number fields (see `displaycaps_parse::edid::redact_serials`)
//! - Windows captures: see [`crate::windows`]

use std::sync::LazyLock;

use regex::Regex;
use serde_json::Value as Json;
use sha2::{Digest, Sha256};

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

static IPV4: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"\b(?:25[0-5]|2[0-4]\d|1?\d?\d)(?:\.(?:25[0-5]|2[0-4]\d|1?\d?\d)){3}\b")
        .expect("regex")
});
static SUBSYS_ID: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"PCI_SUBSYS_ID=[0-9A-Fa-f]{4}:[0-9A-Fa-f]{4}").expect("regex"));
static MODALIAS_SUBSYS: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"sv[0-9A-Fa-f]{8}sd[0-9A-Fa-f]{8}").expect("regex"));

/// The last part of a Windows device instance id as Plug and Play makes it up
/// (`5&11583659&0&UID4353`), after `\` or, in a device path, `#`.
static PNP_INSTANCE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"(?i)[\\#][0-9a-f]+&[0-9a-f]{4,8}&[0-9a-f]+").expect("regex"));
static PNP_SUBSYS: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"(?i)SUBSYS_[0-9a-f]{8}").expect("regex"));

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

/// Identity of the capturing machine, replaced wherever it appears.
#[derive(Debug, Clone, Default)]
pub struct Redactor {
    host: Option<Regex>,
    user: Option<Regex>,
    /// More names of the user (a Windows profile folder can differ from the account name).
    more: Vec<Regex>,
    /// Leave `02:…` pseudo addresses alone (when re-redacting an already redacted fixture).
    keep_pseudo: bool,
}

fn word(s: &str) -> Option<Regex> {
    let s = s.trim();
    (s.len() >= 2).then(|| Regex::new(&format!(r"\b{}\b", regex::escape(s))).expect("regex"))
}

fn short_hash(s: &str) -> String {
    let d = Sha256::digest(s.to_ascii_lowercase().as_bytes());
    d.iter().take(4).map(|b| format!("{b:02x}")).collect()
}

/// The rules, one line each, for the manifest.
pub const RULES: &[&str] = &[
    "MAC addresses replaced by stable pseudo addresses (02:..)",
    "IPv4 (except loopback) and IPv6 addresses replaced",
    "host name and user name of the capturing machine replaced",
    "JSON values under keys containing 'serial' hashed; machine and session ids removed",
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
            more: vec![],
            keep_pseudo: false,
        }
    }

    /// A redactor for this Windows computer and the names of its user, in any case: Windows
    /// writes names in different cases.
    pub fn for_windows(computer: Option<&str>, users: &[String]) -> Self {
        let word = |s: &str| {
            let s = s.trim();
            (s.len() >= 2).then(|| {
                // `\b` needs a word character beside it, which a name needn't start or end with.
                Regex::new(&format!(r"(?i)(?:\b|_){}(?:\b|_)", regex::escape(s))).expect("regex")
            })
        };
        Self {
            host: computer.and_then(word),
            more: users.iter().filter_map(|u| word(u)).collect(),
            ..Self::default()
        }
    }

    /// Replaces the computer's and the user's names.
    fn names(&self, s: String) -> String {
        let mut out = s;
        if let Some(h) = &self.host {
            out = h.replace_all(&out, "redacted-host").into_owned();
        }
        for u in self.user.iter().chain(&self.more) {
            out = u.replace_all(&out, "redacted-user").into_owned();
        }
        out
    }

    /// Redacts the values of a document whose keys are fixed names (this library's own facts).
    /// Under a `…version` key a dotted number is a version, not an address.
    pub fn values(&self, v: &mut Json) {
        match v {
            Json::String(s) => *s = self.text(s),
            Json::Array(a) => a.iter_mut().for_each(|x| self.values(x)),
            Json::Object(map) => {
                for (k, val) in map.iter_mut() {
                    match val {
                        Json::String(s) if k.contains("version") => {
                            *s = self.names(std::mem::take(s));
                        }
                        _ => self.values(val),
                    }
                }
            }
            _ => {}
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
            if self.keep_pseudo && m.starts_with("02") {
                out.push_str(m);
            } else {
                let sep = &m[2..3];
                let h = Sha256::digest(m.replace(['_', '-'], ":").to_ascii_lowercase().as_bytes());
                let parts: Vec<String> = std::iter::once("02".to_string())
                    .chain(h.iter().take(5).map(|b| format!("{b:02X}")))
                    .collect();
                out.push_str(&parts.join(sep));
            }
            last = z;
        }
        out.push_str(&s[last..]);
        out
    }

    /// Redacts free text.
    pub fn text(&self, s: &str) -> String {
        let mut out = self.macs(s);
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
        self.names(out)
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
            *s = format!("redacted-serial-{}", short_hash(s));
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
        .filter(|m| !m.starts_with("02"))
        .map(|m| format!("mac {m}"))
        .collect();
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
    out.extend(
        PNP_INSTANCE
            .find_iter(text)
            .map(|m| format!("device instance {}", m.as_str())),
    );
    out.extend(
        PNP_SUBSYS
            .find_iter(text)
            .map(|m| m.as_str())
            .filter(|m| !m.ends_with("_00000000"))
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
    fn macs_are_stable_pseudo_addresses() {
        let r = Redactor::default();
        let a = r.text("dev 00:00:5E:00:53:13 and card.00_00_5E_00_53_13"); // pii-scan: allow (synthetic addresses in a redaction test)
        assert!(!a.contains("00:00:5E")); // pii-scan: allow (synthetic addresses in a redaction test)
        assert!(!a.contains("00_00_5E"));
        let colon = a.split_whitespace().nth(1).unwrap();
        assert!(colon.starts_with("02:"));
        // Same address, different separators, same pseudo address.
        assert!(a.contains(&colon.replace(':', "_")));
        assert!(leaks(&a).is_empty());
    }

    #[test]
    fn addresses_after_underscores_and_in_keys() {
        let r = Redactor::default();
        let mut v: Json =
            serde_json::json!({"/dev_00_00_5E_00_53_13": {"x": "dev_00_00_5E_00_53_13"}});
        r.json(&mut v);
        let s = v.to_string();
        assert!(!s.contains("00_00_5E"), "{s}");
        assert!(leaks(&s).is_empty());
        assert_eq!(leaks("path dev_00_00_5E_00_53_13").len(), 1);
        // Not an address: part of a longer hex/colon run.
        assert!(leaks("00:00:5e:00:53:13:77").is_empty()); // pii-scan: allow (synthetic addresses in a redaction test)
    }

    #[test]
    fn re_redaction_keeps_pseudo_addresses() {
        let once = Redactor::default().text("a 00:00:5E:00:53:13"); // pii-scan: allow (synthetic addresses in a redaction test)
        let twice = Redactor::for_redacted_fixture().text(&once);
        assert_eq!(once, twice);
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
    fn serial_hash_is_stable_and_case_insensitive() {
        assert_eq!(short_hash("ABC123"), short_hash("abc123"));
        assert_ne!(short_hash("ABC123"), short_hash("ABC124"));
    }

    #[test]
    fn leak_scan_flags_real_addresses() {
        assert_eq!(leaks("x 00:00:5e:00:53:13 y 198.51.100.4").len(), 2); // pii-scan: allow (synthetic addresses in a redaction test)
        assert!(leaks("version 0000:00:1f.3 1.4.2").is_empty()); // pii-scan: allow (synthetic addresses in a redaction test)
    }
}
