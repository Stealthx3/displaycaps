// SPDX-License-Identifier: LGPL-2.1-or-later
// Adapted from AudioCaps main (commit e7a7113) crates/audiocaps-backends/tests/icecaps_parity.rs,
// itself adapted from IceCaps' crates/icecaps-parity; the sink key comes from the public function,
// as IceCaps' own DisplayCaps adapter (crates/icecaps-parity/src/displaycaps.rs) derives it.
//! IceCaps' shared EDID parity set (`tests/parity/icecaps-edid`, vendored at a pinned IceCaps
//! commit, see `tests/parity/README.md`): DisplayCaps' answer for every vector must equal the
//! expected one, or be a line for `displaycaps` in `known-differences.tsv`. AudioCaps runs the same
//! set, so the two copies of the EDID parser, and the sink key the bundle joins displays and audio
//! sinks on, stay identical.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use displaycaps_parse::edid::{Edid, EdidError, Latency, parse_edid, serial};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};

const SCHEMA: &str = "icecaps-parity-edid-facts-v1";
const LIBRARY: &str = "displaycaps";

fn set_dir() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../../tests/parity/icecaps-edid")
}

fn read(p: &Path) -> Vec<u8> {
    std::fs::read(p).unwrap_or_else(|e| panic!("{}: {e}", p.display()))
}

/// The sink key DisplayCaps' snapshot reports for this EDID (`sink.rs`, `identity`).
fn sink_key(raw: &[u8], e: &Edid) -> Option<String> {
    Some(displaycaps_model::sink_key(
        e.manufacturer.as_deref(),
        e.manufacturer_id.swap_bytes(),
        e.product_code,
        serial(raw).as_deref(),
    ))
}

fn hex16(v: u16) -> String {
    format!("0x{v:04x}")
}

fn latency(l: Option<Latency>) -> Value {
    match l {
        None => Value::Null,
        Some(Latency::NotSupported) => json!("not_supported"),
        Some(Latency::Ms(ms)) => json!({ "ms": ms }),
    }
}

/// The facts document (schema `icecaps-parity-edid-facts-v1`) for DisplayCaps' parse of a vector.
fn edid_facts(name: &str, raw: &[u8], e: &Edid, key: Option<String>) -> Value {
    // DisplayCaps sorts extension blocks into CTA, DisplayID (0x70) and the rest.
    let mut tags: Vec<String> = std::iter::repeat_n(0x02u8, e.cta.len())
        .chain(std::iter::repeat_n(0x70u8, e.displayid.len()))
        .chain(e.other_extensions.iter().copied())
        .map(|t| format!("0x{t:02x}"))
        .collect();
    tags.sort();
    let ctas: Vec<Value> = e
        .cta
        .iter()
        .map(|c| {
            json!({
                "block": c.block,
                "revision": c.revision,
                "checksum_ok": c.checksum_ok,
                "basic_audio": c.basic_audio,
                "truncated": c.truncated,
                "vendor_ouis": c.vendor_ouis.iter().map(|o| format!("0x{o:06x}")).collect::<Vec<_>>(),
                "extended_tags": c.extended_tags,
            })
        })
        .collect();
    let sads: Vec<Value> = e
        .sads()
        .map(|s| {
            json!({
                "raw": s.raw.iter().map(|b| format!("{b:02x}")).collect::<String>(),
                "format_code": s.format_code(),
                "channels": s.channels(),
                "rates_hz": s.rates_hz(),
                "lpcm_bit_depths": s.lpcm_bit_depths(),
                "max_bitrate_kbps": s.max_bitrate_kbps(),
            })
        })
        .collect();
    let hdmi = e.hdmi().map(|h| {
        json!({
            "physical_address": hex16(h.physical_address),
            "supports_ai": h.supports_ai,
            "max_tmds_mhz": h.max_tmds_mhz,
            "video_latency": latency(h.video_latency_ms),
            "audio_latency": latency(h.audio_latency_ms),
        })
    });
    let hf = e.hdmi_forum().map(|f| {
        json!({
            "version": f.version,
            "max_tmds_mhz": f.max_tmds_mhz,
            "scdc": f.scdc,
            "max_frl_rate": f.max_frl_rate,
        })
    });
    json!({
        "schema": SCHEMA,
        "vector": name,
        "result": "ok",
        "identity": {
            "edid_version": format!("{}.{}", e.version.0, e.version.1),
            "manufacturer_id": hex16(e.manufacturer_id),
            "manufacturer_pnp": e.manufacturer,
            "product_code": e.product_code,
            "week": e.week,
            "year": e.year,
            "name": e.name,
            "sink_key": key,
        },
        "structure": {
            "length": raw.len(),
            "extension_count": e.extension_count,
            "missing_extensions": e.missing_extensions,
            "base_checksum_ok": e.checksum_ok,
            "extension_tags": tags,
            "cta_blocks": ctas,
        },
        "audio": {
            "sads": sads,
            "speaker_allocation": e.speaker_allocation()
                .map(|s| s.iter().map(|b| format!("{b:02x}")).collect::<String>()),
        },
        "hdmi": hdmi,
        "hdmi_forum": hf,
    })
}

/// DisplayCaps' facts for one vector.
fn facts(name: &str, raw: &[u8]) -> Value {
    let refused = |result: &str| json!({ "schema": SCHEMA, "vector": name, "result": result });
    match parse_edid(raw) {
        Ok(e) => {
            let key = sink_key(raw, &e);
            edid_facts(name, raw, &e, key)
        }
        Err(EdidError::Empty) => refused("empty"),
        Err(EdidError::TooShort(_)) => refused("too_short"),
        Err(EdidError::BadHeader) => refused("bad_header"),
    }
}

/// Appends (path, expected, got) for every differing leaf.
fn diff(
    path: &str,
    expected: Option<&Value>,
    got: Option<&Value>,
    out: &mut Vec<(String, String, String)>,
) {
    match (expected, got) {
        (Some(Value::Object(e)), Some(Value::Object(g))) => {
            let mut keys: Vec<&String> = e.keys().chain(g.keys()).collect();
            keys.sort();
            keys.dedup();
            for k in keys {
                diff(&format!("{path}/{k}"), e.get(k), g.get(k), out);
            }
        }
        (Some(Value::Array(e)), Some(Value::Array(g))) if e.len() == g.len() => {
            for (i, (a, b)) in e.iter().zip(g).enumerate() {
                diff(&format!("{path}/{i}"), Some(a), Some(b), out);
            }
        }
        (e, g) if e != g => {
            let show = |v: Option<&Value>| v.map_or("(absent)".to_string(), Value::to_string);
            out.push((path.to_string(), show(e), show(g)));
        }
        _ => {}
    }
}

/// `known-differences.tsv` lines for this library: (vector, field) → bug.
fn known(dir: &Path) -> BTreeMap<(String, String), String> {
    let text = String::from_utf8(read(&dir.join("known-differences.tsv"))).expect("utf-8");
    let mut map = BTreeMap::new();
    for (n, line) in text.lines().enumerate() {
        if line.starts_with('#') || line.trim().is_empty() {
            continue;
        }
        let cols: Vec<&str> = line.split('\t').collect();
        assert!(
            cols.len() >= 4 && !cols[3].trim().is_empty(),
            "known-differences.tsv line {}: want vector, library, field, bug[, note]",
            n + 1
        );
        if cols[1] == LIBRARY {
            map.insert(
                (cols[0].to_string(), cols[2].to_string()),
                cols[3].trim().to_string(),
            );
        }
    }
    map
}

fn manifest(dir: &Path) -> Value {
    let m: Value =
        serde_json::from_slice(&read(&dir.join("manifest.json"))).expect("manifest.json");
    assert_eq!(m["set"], "icecaps-parity-edid");
    // Versions 1 to 1.2 share the facts schema: 1.1 adds synthetic vectors (latency, malformed
    // blocks), 1.2 the edges of the latency range.
    assert!(
        m["version"] == 1 || m["version"] == "1.1" || m["version"] == "1.2",
        "this runner reads set versions 1 to 1.2, got {}",
        m["version"]
    );
    assert_eq!(m["schema"], SCHEMA);
    m
}

#[test]
fn vectors_match_the_manifest() {
    let dir = set_dir();
    let m = manifest(&dir);
    let vectors = m["vectors"].as_array().expect("vectors");
    assert!(vectors.len() >= 23, "set 1.2 has 23 vectors");
    for v in vectors {
        let name = v["name"].as_str().expect("name");
        let raw = read(&dir.join(v["edid"].as_str().expect("edid")));
        let sha: String = Sha256::digest(&raw)
            .iter()
            .map(|b| format!("{b:02x}"))
            .collect();
        assert_eq!(v["sha256"], sha, "{name}: SHA-256");
        assert_eq!(v["length"], raw.len(), "{name}: length");
        let expected: Value =
            serde_json::from_slice(&read(&dir.join(v["expected"].as_str().expect("expected"))))
                .unwrap();
        assert_eq!(expected["schema"], SCHEMA, "{name}");
        assert_eq!(expected["vector"], name, "{name}");
        assert_eq!(expected["result"], v["result"], "{name}: result");
    }
}

#[test]
fn every_vector_matches_or_is_a_listed_difference() {
    let dir = set_dir();
    let m = manifest(&dir);
    let mut known = known(&dir);
    let mut unexplained = vec![];
    for v in m["vectors"].as_array().expect("vectors") {
        let name = v["name"].as_str().expect("name");
        let raw = read(&dir.join(v["edid"].as_str().expect("edid")));
        let expected: Value =
            serde_json::from_slice(&read(&dir.join(v["expected"].as_str().expect("expected"))))
                .unwrap();
        let mut out = vec![];
        diff("", Some(&expected), Some(&facts(name, &raw)), &mut out);
        for (field, e, g) in out {
            if known.remove(&(name.to_string(), field.clone())).is_none() {
                unexplained.push(format!("{name} {field}: expected {e}, got {g}"));
            }
        }
    }
    assert!(
        unexplained.is_empty(),
        "differences not in known-differences.tsv:\n{}",
        unexplained.join("\n")
    );
    assert!(
        known.is_empty(),
        "fixed, remove from known-differences.tsv: {:?}",
        known.keys().collect::<Vec<_>>()
    );
}
