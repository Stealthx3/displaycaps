// SPDX-License-Identifier: LGPL-2.1-or-later
//! The `displaycaps` binary end to end: version, schema, a scoped live probe, and a capture that
//! imports back as a fixture and replays.

use std::path::PathBuf;
use std::process::Command;

fn bin() -> Command {
    Command::new(env!("CARGO_BIN_EXE_displaycaps"))
}

fn temp(name: &str) -> PathBuf {
    let d = std::env::temp_dir().join(format!("displaycaps-cli-it-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&d);
    std::fs::create_dir_all(&d).unwrap();
    d
}

#[test]
fn version_names_the_schema() {
    let out = bin().arg("version").output().unwrap();
    assert!(out.status.success());
    let text = String::from_utf8(out.stdout).unwrap();
    assert!(text.starts_with("displaycaps "), "{text}");
    assert!(text.contains("snapshot schema 1."), "{text}");
}

#[test]
fn schema_is_the_published_one() {
    let out = bin().arg("schema").output().unwrap();
    assert!(out.status.success());
    let v: serde_json::Value = serde_json::from_slice(&out.stdout).unwrap();
    assert!(
        v["$id"]
            .as_str()
            .unwrap()
            .contains("displaycaps-snapshot-v1")
    );
    let committed = std::fs::read_to_string(
        PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("../../schema/displaycaps-snapshot-v1.schema.json"),
    )
    .unwrap();
    assert_eq!(String::from_utf8(out.stdout).unwrap(), committed);
}

#[test]
fn scoped_probe_reports_only_the_scope() {
    let out = bin()
        .args(["probe", "--unbounded", "--layer", "environment"])
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    let v: serde_json::Value = serde_json::from_slice(&out.stdout).unwrap();
    let layers = v["layers"].as_array().unwrap();
    assert_eq!(layers.len(), 1);
    assert_eq!(layers[0]["layer"], "environment");
    assert!(v["environment"].is_object());
    assert_eq!(v["source"]["kind"], "live");
}

#[test]
fn probe_rejects_unknown_options_and_layers() {
    assert!(!bin().args(["probe", "--bogus"]).status().unwrap().success());
    assert!(
        !bin()
            .args(["probe", "--hdr", "hdr11"])
            .status()
            .unwrap()
            .success()
    );
    assert!(
        !bin()
            .args(["probe", "--content", "4k@24"])
            .status()
            .unwrap()
            .success()
    );
    assert!(
        !bin()
            .args(["probe", "--layer", "audio"])
            .status()
            .unwrap()
            .success()
    );
}

#[cfg(windows)]
#[test]
fn capture_says_it_is_not_there_yet() {
    let t = temp("capture");
    let out = bin().args(["capture", "--out"]).arg(&t).output().unwrap();
    assert!(!out.status.success());
    assert!(String::from_utf8_lossy(&out.stderr).contains("windows-facts"));
    let _ = std::fs::remove_dir_all(&t);
}

#[cfg(windows)]
#[test]
fn windows_facts_and_the_snapshot_name_the_same_build() {
    let json = |args: &[&str]| -> serde_json::Value {
        let out = bin().args(args).output().unwrap();
        assert!(
            out.status.success(),
            "{}",
            String::from_utf8_lossy(&out.stderr)
        );
        serde_json::from_slice(&out.stdout).unwrap()
    };
    let facts = json(&["windows-facts"]);
    let snap = json(&["probe"]);
    let os = &snap["environment"]["os"]["value"];
    assert_eq!(os["id"], "windows");
    assert_eq!(os["version_id"], facts["os"]["build"]);
    assert!(facts["displays"].is_array());
    // Nothing Linux-only is claimed to be missing: each display layer is read, says it isn't
    // read on Windows yet, or (run outside the desktop, as over SSH) that there is no session.
    // Access denied (5) from either display-config call.
    let no_desktop = facts["paths_error_code"] == 5;
    // The link maths cover HDMI, DisplayPort and virtual connectors; "internal" and "other" name
    // no interface. Only displays on other connectors may leave the link not implemented.
    let outside_link_maths = |c: &serde_json::Value| match c.as_str() {
        Some(s) => !["hdmi", "display_port", "usb_c", "edp", "virtual"].contains(&s),
        None => !matches!(c["other"].as_str(), Some("internal" | "other")),
    };
    let link_unimplemented_ok = snap["endpoints"].as_array().is_some_and(|e| {
        !e.is_empty()
            && e.iter()
                .all(|e| outside_link_maths(&e["connector"]["value"]))
    });
    let connectors: Vec<_> = facts["paths"]
        .as_array()
        .map(|p| p.iter().map(|p| p["output_technology"].clone()).collect())
        .unwrap_or_default();
    for l in snap["layers"].as_array().unwrap() {
        let state = &l["availability"]["state"];
        let reason = l["availability"]["reason"].as_str().unwrap_or("");
        let ok = match l["layer"].as_str().unwrap() {
            "environment" => true,
            "kms" => reason == "not_exposed" || (no_desktop && reason == "no_session"),
            "sink_chain" | "host_hardware" | "compositor" => {
                state == "read" || state == "partial" || (no_desktop && reason == "no_session")
            }
            "kernel_driver" => {
                state == "read"
                    || state == "partial"
                    || reason == "not_exposed"
                    || (no_desktop && reason == "no_session")
            }
            // Worked out per display; no displays (or no signal timing) leaves it not exposed.
            "link" => {
                state == "read"
                    || state == "partial"
                    || reason == "not_exposed"
                    || (link_unimplemented_ok && reason == "not_implemented")
                    || (no_desktop && reason == "no_session")
            }
            _ => reason == "not_implemented",
        };
        assert!(ok, "{l}\noutput technologies: {connectors:?}");
    }
    let endpoints = snap["endpoints"].as_array().map_or(0, Vec::len);
    let displays = facts["displays"].as_array().map_or(0, Vec::len);
    assert_eq!(endpoints, displays, "one endpoint per active display");
    // A test machine's display is fine; a virtual one may give no EDID, which is said without
    // advice about a cable.
    let no_edid = facts["displays"]
        .as_array()
        .is_some_and(|d| d.iter().any(|d| d["has_edid"] == false));
    for f in snap["findings"].as_array().into_iter().flatten() {
        assert!(no_edid && f["code"] == "EDID_MISSING", "{f}");
    }
}

/// The watch on the live system starts (its change source opens a hidden window), delivers the
/// initial snapshot, and stops at its time limit. No display changes during the test, so no event
/// follows. Real hotplug is on the owner's hardware list.
#[cfg(windows)]
#[test]
fn windows_watch_starts_and_stops() {
    let start = std::time::Instant::now();
    let out = bin()
        .args(["watch", "--events", "1", "--seconds", "3"])
        .output()
        .unwrap();
    let err = String::from_utf8_lossy(&out.stderr);
    assert!(err.contains("watch: initial snapshot"), "{err}");
    assert!(err.contains("0 of 1 events before the timeout"), "{err}");
    assert!(!out.status.success());
    // Stopping joins the source threads, which look at the stop flag every 250 ms.
    assert!(
        start.elapsed() < std::time::Duration::from_secs(20),
        "{err}"
    );
}

#[cfg(not(windows))]
#[test]
fn capture_imports_and_replays() {
    let t = temp("capture");
    let out = bin()
        .args(["capture", "--label", "ci"])
        .arg("--out")
        .arg(&t)
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    let tarball = PathBuf::from(String::from_utf8(out.stdout).unwrap().trim());
    assert!(tarball.is_file());
    let fixture = t.join("fixture");
    let out = bin()
        .arg("import")
        .arg(&tarball)
        .arg(&fixture)
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    assert!(
        bin()
            .arg("check-redaction")
            .arg(&fixture)
            .status()
            .unwrap()
            .success()
    );
    let out = bin().arg("replay").arg(&fixture).output().unwrap();
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    let v: serde_json::Value = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!(v["source"]["kind"], "fixture");
    assert!(
        v["environment"]["os"]["state"] == "known" || v["environment"]["os"]["state"] == "unknown"
    );
    let _ = std::fs::remove_dir_all(&t);
}
