// SPDX-License-Identifier: LGPL-2.1-or-later
// Copied from AudioCaps v1.0.0 (commit 24ef6cd) crates/audiocaps-cli/src/redact.rs; the Bluetooth
// and sound-server specifics are dropped, the address, host, user and serial rules are kept. Numbering
// per capture instead of hashing comes back from InputCaps (inputcaps#33), as do `MAC` and `mac_spans`
// (inputcaps commit 7be8bee).
//! Redaction of captured text and JSON before anything is written to disk.
//!
//! Rules (also recorded in each capture's manifest):
//! - MAC addresses (`:`, `_` or `-` separated) → numbered pseudo addresses (`02:..`)
//! - IPv4 addresses other than loopback and 0.0.0.0 → `redacted-ipv4`; IPv6 with `::` → `redacted-ipv6`.
//!   A dotted number after a `…version` key on the same line (vulkaninfo's
//!   `conformanceVersion`) is a version, not an address, and is kept
//! - PCI subsystem (board) ids in `uevent` (`PCI_SUBSYS_ID`, the `sv`/`sd` part of `MODALIAS`) → zeros
//! - The host name and user name of the capturing machine → `redacted-host`, `redacted-user`
//! - Serials → `redacted-serial-1`, …: JSON keys containing `serial`, the last part of Mutter's
//!   monitor specs, and every serial found there or in an EDID wherever it stands in other text
//!   (not where the format says it is a number: JSON numbers and [`number_spans`])
//! - EDID serial number fields, in files and in hex (see `displaycaps_parse::edid::redact_serials`)
//! - Machine and session ids → `redacted`
//! - Windows captures: see [`crate::windows`]
//!
//! Numbers count from 1 in every capture, in order of appearance: the same thing keeps its number
//! within a capture, and the numbers link no two captures. A hash would.

use std::collections::{BTreeSet, HashMap};
use std::sync::{Arc, LazyLock, Mutex, PoisonError};

use displaycaps_parse::edid;

use regex::Regex;
use serde_json::Value as Json;

static MAC: LazyLock<Regex> = LazyLock::new(|| {
    // No \b: addresses often follow `_` (`dev_AA_BB_…`), which is a word character.
    // Boundaries are checked by hand in `mac_spans`.
    // One kind of separator: in `Pad_00:00:…` the `ad_` isn't part of the address.
    Regex::new(r"(?i)[0-9a-f]{2}(?:(?::[0-9a-f]{2}){5}|(?:_[0-9a-f]{2}){5}|(?:-[0-9a-f]{2}){5})")
        .expect("regex")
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

/// An EDID printed as hex, over one line or several (`xrandr --verbose`).
static EDID_HEX: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"(?i)00ffffffffffff00(?:[ \t\r\n]*[0-9a-f]){240,}").expect("regex")
});
/// Mutter's monitor spec as `gdbus` prints it: `('DP-1', 'DEL', 'MODEL', 'SERIAL')`.
static MUTTER_SPEC: LazyLock<Regex> = LazyLock::new(|| {
    let s = r#"(?:'[^'\n]*'|"[^"\n]*")"#;
    Regex::new(&format!(r"\(({s}, {s}, {s}, )({s})\)")).expect("regex")
});

/// The last part of a Windows device instance id as Plug and Play makes it up
/// (`5&11583659&0&UID4353`), after `\` or, in a device path, `#`.
static PNP_INSTANCE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"(?i)[\\#][0-9a-f]+&[0-9a-f]{4,8}&[0-9a-f]+").expect("regex"));
static PNP_SUBSYS: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"(?i)SUBSYS_[0-9a-f]{8}").expect("regex"));

/// Numbers by the format of the text around them: decimals (also Mutter's `1920x1080@59.950`), numbers
/// with a unit, xrandr's time stamp, and version lines. A serial of digits can equal one by chance.
static NUMBERS: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(
        r#"(?m)^[ \t]*Timestamp:[ \t]*[0-9]+[ \t]*$|^(?:VERSION_ID|BUILD_ID)="?[0-9.]+"?$|^[ \t]*(?:api|driver)Version[ \t]*=.*$|[0-9]+(?:\.[0-9]+)?[ \t]?(?:[kKMG]?Hz|px|mm)\b|[0-9]+\.[0-9]+"#,
    )
    .expect("regex")
});

/// Byte spans of [`NUMBERS`] that aren't part of a longer word or dotted number.
fn number_spans(s: &str) -> Vec<(usize, usize)> {
    let part = |c: char| c.is_alphanumeric() || c == '.' || c == '_';
    NUMBERS
        .find_iter(s)
        .filter(|m| {
            !s[..m.start()].chars().next_back().is_some_and(part)
                && !s[m.end()..].chars().next().is_some_and(part)
        })
        .map(|m| (m.start(), m.end()))
        .collect()
}

/// `s` with the bytes in `spans` replaced by dots.
fn blank(s: &str, spans: impl IntoIterator<Item = (usize, usize)>) -> String {
    let mut out = s.to_string();
    for (a, z) in spans {
        out.replace_range(a..z, &".".repeat(z - a));
    }
    out
}

/// The keys and the strings in `v`, one a line, with a mark between them that is in no serial.
fn strings(v: &Json) -> String {
    fn walk(v: &Json, out: &mut String) {
        let mut push = |s: &str| {
            out.push_str(s);
            out.push_str("\n|\n");
        };
        match v {
            Json::String(s) => push(s),
            Json::Array(a) => a.iter().for_each(|x| walk(x, out)),
            Json::Object(m) => {
                for (k, x) in m {
                    walk(&Json::String(k.clone()), out);
                    walk(x, out);
                }
            }
            _ => {}
        }
    }
    let mut out = String::new();
    walk(v, &mut out);
    out
}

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
    let mut spans = vec![];
    let mut from = 0;
    while let Some(m) = MAC.find_at(s, from) {
        let before = m.start().checked_sub(1).map(|i| b[i]);
        let after = b.get(m.end()).copied();
        // In `Pad_AA_BB_…` the address starts one pair later than the first match.
        let later = before.is_some_and(|c| c.is_ascii_alphanumeric())
            && MAC
                .find_at(s, m.start() + 3)
                .is_some_and(|n| n.start() == m.start() + 3);
        if later || before.is_some_and(edge) || after.is_some_and(edge) {
            from = m.start() + 1;
        } else {
            spans.push((m.start(), m.end()));
            from = m.end();
        }
    }
    spans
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
    /// The numbers given so far; clones share them.
    numbers: Arc<Mutex<HashMap<(&'static str, String), usize>>>,
}

fn word(s: &str) -> Option<Regex> {
    let s = s.trim();
    (s.len() >= 2).then(|| Regex::new(&format!(r"\b{}\b", regex::escape(s))).expect("regex"))
}

const SERIAL: &str = "redacted-serial-";

/// Whether a serial is distinct enough to be looked for in other text: not a short number, a short
/// word or one digit repeated, which can stand there for something else.
fn distinct(s: &str) -> bool {
    let digits = s.strip_prefix("0x").unwrap_or(s);
    let first = digits.chars().next();
    let enough = if s.bytes().all(|b| b.is_ascii_digit()) {
        6
    } else if s.bytes().any(|b| b.is_ascii_digit()) {
        4
    } else {
        5
    };
    s.len() >= enough && digits.chars().any(|c| Some(c) != first)
}

/// Replaces `find` (lower case) in any ASCII case where it stands as a word of its own and isn't a
/// number by its format.
fn replace_word(s: &str, find: &str, with: &str) -> String {
    let lower = s.to_ascii_lowercase();
    if !lower.contains(find) {
        return s.to_string();
    }
    let numbers = number_spans(s);
    let mut out = String::with_capacity(s.len());
    let mut last = 0;
    for (at, _) in lower.match_indices(find) {
        let end = at + find.len();
        let before = s[..at].chars().next_back();
        let after = s[end..].chars().next();
        if before.is_some_and(char::is_alphanumeric) || after.is_some_and(char::is_alphanumeric) {
            continue;
        }
        if numbers.iter().any(|(a, z)| *a <= at && end <= *z) {
            continue;
        }
        out.push_str(&s[last..at]);
        out.push_str(with);
        last = end;
    }
    out.push_str(&s[last..]);
    out
}

/// The rules, one line each, for the manifest.
pub const RULES: &[&str] = &[
    "MAC addresses replaced by pseudo addresses (02:..), numbered per capture",
    "IPv4 (except loopback) and IPv6 addresses replaced",
    "host name and user name of the capturing machine replaced",
    "serials replaced by redacted-serial-N, numbered per capture, also where other text repeats them",
    "machine and session ids removed",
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
            ..Self::default()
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

    /// The number of `id` among its `kind`, the same for the same id in any case.
    fn number(&self, kind: &'static str, id: &str) -> usize {
        let mut seen = self.numbers.lock().unwrap_or_else(PoisonError::into_inner);
        let next = seen.keys().filter(|(k, _)| *k == kind).count() + 1;
        *seen.entry((kind, id.to_ascii_lowercase())).or_insert(next)
    }

    /// The placeholder for a serial, which is masked in every later text too. An empty one stays
    /// empty, and a placeholder stays as it is.
    pub fn serial(&self, s: &str) -> String {
        let s = s.trim();
        if s.is_empty() || s.starts_with(SERIAL) {
            return s.to_string();
        }
        format!("{SERIAL}{}", self.number("serial", s))
    }

    /// The placeholder for a Windows container: `container1`, ….
    pub fn container(&self, id: &str) -> String {
        format!("container{}", self.number("container", id))
    }

    /// Notes the serials of an EDID, in the forms other programs print them.
    pub fn learn_edid(&self, b: &[u8]) {
        if b.len() < 128 || b[..8] != [0, 255, 255, 255, 255, 255, 255, 0] {
            return;
        }
        let n = u32::from_le_bytes([b[12], b[13], b[14], b[15]]);
        if n != 0 {
            self.serial(&format!("0x{n:08x}"));
            self.serial(&n.to_string());
        }
        for d in [54, 72, 90, 108].map(|at| &b[at..at + 18]) {
            if d[..4] == [0, 0, 0, 0xFF] {
                let text = d[5..].split(|c| *c == b'\n').next().unwrap_or_default();
                let text = String::from_utf8_lossy(text);
                if text.trim() != "REDACTED" {
                    self.serial(&text);
                }
            }
        }
    }

    /// Clears the serials of EDIDs printed as hex, leaving the layout as it is.
    fn edid_hex(&self, s: &str) -> String {
        EDID_HEX
            .replace_all(s, |c: &regex::Captures<'_>| {
                let text = &c[0];
                let digits: Vec<u8> = text
                    .chars()
                    .filter_map(|x| x.to_digit(16))
                    .map(|d| d as u8)
                    .collect();
                // Whole blocks only: a word after the dump can start with a hex digit.
                let whole = digits.len() / 256 * 256;
                let mut bytes: Vec<u8> = digits[..whole]
                    .as_chunks::<2>()
                    .0
                    .iter()
                    .map(|[hi, lo]| (hi << 4) | lo)
                    .collect();
                self.learn_edid(&bytes);
                edid::redact_serials(&mut bytes);
                let hex: String = bytes.iter().map(|b| format!("{b:02x}")).collect();
                let mut hex = hex.chars();
                text.chars()
                    .map(|x| {
                        if x.is_ascii_hexdigit() {
                            hex.next().unwrap_or(x)
                        } else {
                            x
                        }
                    })
                    .collect::<String>()
            })
            .into_owned()
    }

    /// Replaces serials: Mutter's, and every one seen so far where it stands in other text.
    fn serials(&self, s: &str) -> String {
        let mut out = MUTTER_SPEC
            .replace_all(s, |c: &regex::Captures<'_>| {
                let quoted = &c[2];
                let serial = self.serial(&quoted[1..quoted.len() - 1]);
                format!("({}'{serial}')", &c[1])
            })
            .into_owned();
        let mut seen: Vec<(String, usize)> = {
            let seen = self.numbers.lock().unwrap_or_else(PoisonError::into_inner);
            seen.iter()
                .filter(|((k, id), _)| *k == "serial" && distinct(id))
                .map(|((_, id), n)| (id.clone(), *n))
                .collect()
        };
        // The longest first: one can be part of another.
        seen.sort_by_key(|(id, _)| std::cmp::Reverse(id.len()));
        for (id, n) in seen {
            out = replace_word(&out, &id, &format!("{SERIAL}{n}"));
        }
        out
    }

    /// What is still in a masked text, by kind and never by value: what [`leaks`] finds, and serials
    /// in places the masking leaves alone. Long ones are looked for inside longer words and as hex
    /// too, but not in numbers by their format, nor their digits in an EDID printed as hex.
    pub fn left(&self, text: &str) -> Vec<String> {
        self.found(text, text)
    }

    /// The same for a masked JSON document, `text` as it will be written. Serials are looked for in its
    /// strings only: a number that equals one is a number, and the masking leaves it alone.
    pub fn left_in_json(&self, v: &Json, text: &str) -> Vec<String> {
        self.found(text, &strings(v))
    }

    fn found(&self, text: &str, serials_in: &str) -> Vec<String> {
        let mut out: Vec<String> = leaks(text)
            .iter()
            .map(|l| l.rsplit_once(' ').map_or("something", |(kind, _)| kind))
            .map(String::from)
            .collect();
        let lower = blank(serials_in, number_spans(serials_in)).to_ascii_lowercase();
        let packed: String = lower.split_whitespace().collect();
        let dumps: Vec<(usize, usize)> = EDID_HEX
            .find_iter(&lower)
            .map(|m| (m.start(), m.end()))
            .collect();
        let words = blank(&lower, dumps);
        let hex = |s: &str| -> String { s.bytes().map(|b| format!("{b:02x}")).collect() };
        let seen = self.numbers.lock().unwrap_or_else(PoisonError::into_inner);
        let serials = seen.keys().filter(|(k, id)| *k == "serial" && distinct(id));
        for (_, id) in serials {
            // One like `00000001` stands in many harmless numbers.
            if id.chars().collect::<BTreeSet<_>>().len() < 4 {
                continue;
            }
            let inside = id.len() >= 8 && words.contains(id);
            let as_hex = id.len() >= 6
                && (packed.contains(&hex(id)) || packed.contains(&hex(&id.to_ascii_uppercase())));
            if inside || as_hex {
                out.push("serial".into());
            }
        }
        out.sort();
        out.dedup();
        out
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
                let n = self.number("mac", &m.replace(['_', '-'], ":"));
                let (hi, lo) = (
                    format!("{:02X}", (n >> 8) & 0xFF),
                    format!("{:02X}", n & 0xFF),
                );
                out.push_str(&["02", "00", "00", "00", &hi, &lo].join(sep));
            }
            last = z;
        }
        out.push_str(&s[last..]);
        out
    }

    /// Redacts free text.
    pub fn text(&self, s: &str) -> String {
        self.text_in(s, false)
    }

    /// The same; in a `version` a dotted number is not an address.
    fn text_in(&self, s: &str, version: bool) -> String {
        let mut out = self.serials(&self.edid_hex(s));
        out = self.macs(&out);
        out = UUID
            .replace_all(&out, "00000000-0000-0000-0000-000000000000")
            .into_owned();
        let mut ip = String::with_capacity(out.len());
        let mut last = 0;
        for m in IPV4.find_iter(&out) {
            ip.push_str(&out[last..m.start()]);
            match m.as_str() {
                "127.0.0.1" | "0.0.0.0" => ip.push_str(m.as_str()),
                _ if version || is_version(&out, m.start()) => ip.push_str(m.as_str()),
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
        // First every serial, as a description can repeat one that comes after it.
        self.learn(v);
        self.walk(v);
    }

    fn learn(&self, v: &Json) {
        match v {
            Json::Array(a) => a.iter().for_each(|x| self.learn(x)),
            Json::Object(map) => {
                for (k, val) in map {
                    match val {
                        Json::String(s) if k.to_ascii_lowercase().contains("serial") => {
                            self.serial(s);
                        }
                        Json::Number(n) if k.to_ascii_lowercase().contains("serial") => {
                            self.serial_number(n);
                        }
                        _ => self.learn(val),
                    }
                }
            }
            _ => {}
        }
    }

    /// The placeholder for a serial given as a JSON number; 0 is none.
    fn serial_number(&self, n: &serde_json::Number) -> Option<String> {
        (n.as_f64() != Some(0.0)).then(|| self.serial(&n.to_string()))
    }

    fn walk(&self, v: &mut Json) {
        match v {
            Json::String(s) => *s = self.text(s),
            Json::Array(a) => a.iter_mut().for_each(|x| self.walk(x)),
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
            *s = self.serial(s);
            return;
        }
        if kl.contains("serial")
            && let Json::Number(n) = val
        {
            if let Some(masked) = self.serial_number(n) {
                *val = Json::String(masked);
            }
            return;
        }
        if kl.contains("version")
            && let Json::String(s) = val
        {
            *s = self.text_in(s, true);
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
        self.walk(val);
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
    fn macs_are_numbered_pseudo_addresses() {
        let r = Redactor::default();
        let a = r.text("dev 00:00:5E:00:53:13 and card.00_00_5E_00_53_13"); // pii-scan: allow (synthetic addresses in a redaction test)
        assert!(!a.contains("00:00:5E")); // pii-scan: allow (synthetic addresses in a redaction test)
        assert!(!a.contains("00_00_5E"));
        let colon = a.split_whitespace().nth(1).unwrap();
        assert!(colon.starts_with("02:"));
        // Same address, different separators, same pseudo address.
        assert!(a.contains(&colon.replace(':', "_")));
        // The number says nothing about the address.
        assert_eq!(a, "dev 02:00:00:00:00:01 and card.02_00_00_00_00_01"); // pii-scan: allow (pseudo addresses in a redaction test)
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
        // After a word that ends in hex digits.
        for sep in [":", "_", "-"] {
            let name = format!(
                "Vendor_Pad_{}-event",
                ["00", "00", "5E", "00", "53", "13"].join(sep)
            );
            assert_eq!(leaks(&name).len(), 1, "{name}");
            let masked = Redactor::default().text(&name);
            let pseudo = ["02", "00", "00", "00", "00", "01"].join(sep);
            assert_eq!(masked, format!("Vendor_Pad_{pseudo}-event"));
            assert!(leaks(&masked).is_empty(), "{masked}");
        }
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
    fn serials_are_numbered_per_capture() {
        let r = Redactor::default();
        assert_eq!(r.serial("ABC123"), "redacted-serial-1");
        assert_eq!(r.serial("ABC124"), "redacted-serial-2");
        assert_eq!(r.clone().serial("abc123"), "redacted-serial-1");
        assert_eq!(r.serial("redacted-serial-2"), "redacted-serial-2");
        assert_eq!(r.serial(""), "");
        // Another capture counts from 1 again, so the number links nothing.
        assert_eq!(Redactor::default().serial("ABC124"), "redacted-serial-1");
        assert_eq!(r.container("6f5c"), "container1");
        assert_eq!(r.container("7a"), "container2");
        assert_eq!(r.container("6F5C"), "container1");
    }

    /// An EDID with a serial number and a serial descriptor.
    fn edid_with(number: u32, text: &str) -> Vec<u8> {
        let mut e = vec![0u8; 128];
        e[..8].copy_from_slice(&[0, 255, 255, 255, 255, 255, 255, 0]);
        e[12..16].copy_from_slice(&number.to_le_bytes());
        e[54..59].copy_from_slice(&[0, 0, 0, 0xFF, 0]);
        e[59..72].fill(b' ');
        e[59..59 + text.len()].copy_from_slice(text.as_bytes());
        e[59 + text.len()] = b'\n';
        e
    }

    #[test]
    fn serials_go_from_every_programs_output() {
        let r = Redactor::default();
        let edid = edid_with(0xA1B2_C3D4, "QX7731Z");
        r.learn_edid(&edid);
        // Mutter, wlroots and KDE print it as text, or the number when there is no text.
        let t = r.text(
            "[(('DP-1', 'TST', 'Model 7', 'QX7731Z'), []), (('DP-2', 'TST', 'Other', 'K9'), [])] \
             description: Maker Model 7 qx7731z (DP-1), 0xA1B2C3D4, 2712847316; XQX7731ZZ",
        );
        assert_eq!(
            t,
            "[(('DP-1', 'TST', 'Model 7', 'redacted-serial-3'), []), \
             (('DP-2', 'TST', 'Other', 'redacted-serial-4'), [])] \
             description: Maker Model 7 redacted-serial-3 (DP-1), redacted-serial-1, \
             redacted-serial-2; XQX7731ZZ"
        );
        // A description before the serial it repeats.
        let mut v =
            serde_json::json!([{"description": "Maker SN55512 (DP-3)", "serial": "SN55512"}]);
        r.json(&mut v);
        assert_eq!(v[0]["description"], "Maker redacted-serial-5 (DP-3)");
        assert_eq!(v[0]["serial"], "redacted-serial-5");
    }

    #[test]
    fn an_edid_printed_as_hex_loses_its_serials() {
        let edid = edid_with(0xA1B2_C3D4, "QX7731Z");
        let hex: Vec<String> = edid
            .chunks(16)
            .map(|l| {
                let l: String = l.iter().map(|b| format!("{b:02x}")).collect();
                format!("\t\t{l}\n")
            })
            .collect();
        // The word after the dump starts with hex digits.
        let dump = format!("\tEDID: \n{}\tBad serial: QX7731Z\n", hex.concat());
        let t = Redactor::default().text(&dump);
        let plain: String = t.split_whitespace().collect();
        assert!(!plain.contains("d4c3b2a1"), "{t}");
        assert!(!plain.contains("51583737"), "{t}");
        assert!(
            plain.contains(
                &"REDACTED"
                    .bytes()
                    .map(|b| format!("{b:02x}"))
                    .collect::<String>()
            )
        );
        assert!(t.ends_with("\tBad serial: redacted-serial-3\n"), "{t}");
        assert_eq!(t.lines().count(), dump.lines().count());
        assert_eq!(Redactor::default().text(&t), t);
    }

    #[test]
    fn what_the_masking_leaves_is_found() {
        let r = Redactor::default();
        r.serial("QX7731Z9");
        // Inside a longer word, and as the bytes of an EDID that isn't printed as one.
        assert_eq!(r.left(&r.text("id=ABqx7731z9CD")), ["serial"]);
        assert_eq!(r.left(&r.text("data: 51583737 33315a39")), ["serial"]);
        assert!(r.left(&r.text("serial QX7731Z9, model QX77")).is_empty());
        let generic = Redactor::default();
        generic.serial("00000001");
        assert!(generic.left("id 900000001").is_empty());
        // By kind, never by value.
        assert_eq!(r.left("gateway 192.0.2.7"), ["ipv4"]); // pii-scan: allow (synthetic address in a redaction test)
    }

    #[test]
    fn a_number_that_equals_a_serial_stays_a_number_in_text() {
        let r = Redactor::default();
        for s in ["148500", "1033676", "59940101", "12345678"] {
            r.serial(s);
        }
        // Numbers by their format, as xrandr, Mutter, vulkaninfo and os-release print them.
        for line in [
            "\tTimestamp:  1033676\n",
            "  1920x1080 (0x43) 148.500MHz +HSync\n",
            "clock 148500 kHz, refresh: 12345678 Hz\n",
            "\tTransform:  1.148500 0.000000 59.148500\n",
            "('3840x2160@59.940', 3840, 2160, 59.12345678, 2.0)\n",
            "('3840x2160@59.148500', 3840, 2160, 59940101.5, 2.0)\n",
            "\tdriverVersion      = 12345678 (0xbc614e)\n",
            "BUILD_ID=12345678\n",
        ] {
            assert_eq!(r.text(line), line);
            assert!(r.left(line).is_empty(), "{line}");
        }
        // Anywhere else it is the serial, also next to such a line.
        assert_eq!(
            r.text("Timestamp: 148500\nMaker Model 148500 (DP-1), 'Maker 7 12345678'\n"),
            "Timestamp: 148500\nMaker Model redacted-serial-1 (DP-1), 'Maker 7 redacted-serial-4'\n"
        );
        assert_eq!(r.left("name=AB12345678"), ["serial"]);
        assert_eq!(r.left("id 9912345678"), ["serial"]);
    }

    #[test]
    fn a_number_that_equals_a_serial_stays_a_number_in_json() {
        let r = Redactor::default();
        r.serial("148500");
        r.serial("12345678");
        // A 20 digit format modifier with a serial inside, as drm_info writes them.
        let mut v = serde_json::json!({
            "clock": 148500, "modifiers": [1_234_567_812_345_678_u64, 12345678], "refresh": 59.12345678,
            "description": "Maker 148500", "12345678": 1, "serial": 2712847316_u32,
            "other": {"serial_number": 0}, "driver_version": "10.18.10.4", // pii-scan: allow (a version string in a redaction test)
        });
        r.json(&mut v);
        let text = serde_json::to_string_pretty(&v).unwrap();
        assert_eq!(v["clock"], 148500);
        assert_eq!(v["modifiers"][0], 1_234_567_812_345_678_u64);
        assert_eq!(v["description"], "Maker redacted-serial-1");
        assert_eq!(v["redacted-serial-2"], 1);
        // A number under a serial's key is a serial.
        assert_eq!(v["serial"], "redacted-serial-3");
        assert_eq!(v["other"]["serial_number"], 0);
        assert_eq!(v["driver_version"], "10.18.10.4"); // pii-scan: allow (a version string in a redaction test)
        assert!(r.left_in_json(&v, &text).is_empty(), "{text}");
        // In a string it is still found, in a key too.
        for v in [
            serde_json::json!({"id": "AB12345678"}),
            serde_json::json!({"AB12345678": 1}),
        ] {
            assert_eq!(r.left_in_json(&v, &v.to_string()), ["serial"]);
        }
    }

    #[test]
    fn short_or_empty_serials_are_not_looked_for_in_other_text() {
        for s in ["1080", "0x00000000", "000000", "abc", "HDMI"] {
            let r = Redactor::default();
            r.serial(s);
            assert_eq!(r.text(&format!("a {s} b")), format!("a {s} b"));
        }
    }

    #[test]
    fn leak_scan_flags_real_addresses() {
        assert_eq!(leaks("x 00:00:5e:00:53:13 y 198.51.100.4").len(), 2); // pii-scan: allow (synthetic addresses in a redaction test)
        assert!(leaks("version 0000:00:1f.3 1.4.2").is_empty()); // pii-scan: allow (synthetic addresses in a redaction test)
    }
}
