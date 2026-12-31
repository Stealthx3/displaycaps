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

/// The lab guest's Windows capture passes the redaction check on every OS.
#[test]
fn a_real_windows_capture_passes_the_redaction_check() {
    let dir = concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../../tests/fixtures/windows-capture/basic-display"
    );
    let out = bin().args(["check-redaction", dir]).output().unwrap();
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
}

/// The opt-in decode check asks every hardware adapter through Direct3D 11.
#[cfg(windows)]
#[test]
fn windows_decode_check_answers() {
    let out = bin()
        .args(["probe", "--decode", "--unbounded"])
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    let snap: serde_json::Value = serde_json::from_slice(&out.stdout).unwrap();
    let layer = snap["layers"]
        .as_array()
        .unwrap()
        .iter()
        .find(|l| l["layer"] == "decode")
        .unwrap();
    let reason = layer["availability"]["reason"].as_str().unwrap_or("");
    assert!(
        !["not_requested", "not_implemented", "read_error"].contains(&reason),
        "{layer}"
    );
}

/// Every file under `dir`, as lossy text.
#[cfg(windows)]
fn all_text(dir: &std::path::Path) -> String {
    let mut out = String::new();
    for e in std::fs::read_dir(dir).unwrap().flatten() {
        if e.path().is_dir() {
            out += &all_text(&e.path());
        } else {
            out += &String::from_utf8_lossy(&std::fs::read(e.path()).unwrap());
        }
    }
    out
}

/// A capture of this machine names neither it nor its user, and replays its displays.
#[cfg(windows)]
#[test]
fn windows_capture_is_masked_and_replays() {
    let t = temp("capture");
    let run = |args: &[&std::ffi::OsStr]| {
        let out = bin().args(args).output().unwrap();
        assert!(
            out.status.success(),
            "{args:?} {}",
            String::from_utf8_lossy(&out.stderr)
        );
        String::from_utf8(out.stdout).unwrap()
    };
    let tarball = run(&["capture".as_ref(), "--out".as_ref(), t.as_ref()]);
    let fixture = t.join("fixture");
    // The import checks the masking too.
    run(&["import".as_ref(), tarball.trim().as_ref(), fixture.as_ref()]);

    let facts: serde_json::Value = serde_json::from_str(&run(&["windows-facts".as_ref()])).unwrap();
    let mut originals: Vec<String> = ["COMPUTERNAME", "USERNAME"]
        .iter()
        .filter_map(|k| std::env::var(k).ok())
        .collect();
    for (list, key) in [("monitors", "instance_id"), ("drivers", "instance_id")] {
        for d in facts[list].as_array().into_iter().flatten() {
            let id = d[key].as_str().unwrap();
            // `0000` and the like name nothing.
            if let Some(tail) = id.rsplit('\\').next().filter(|x| x.len() > 4) {
                originals.push(tail.to_string());
            }
        }
    }
    let text = all_text(&fixture).to_lowercase();
    let words: Vec<&str> = text.split(|c: char| !c.is_alphanumeric()).collect();
    for o in originals {
        // A short account name (`lab`) can be part of an ordinary word.
        let o = o.to_lowercase();
        let found = if o.len() > 4 {
            text.contains(&o)
        } else {
            words.contains(&o.as_str())
        };
        assert!(!found, "{o} is in the capture");
    }

    let replay: serde_json::Value =
        serde_json::from_str(&run(&["replay".as_ref(), fixture.as_ref()])).unwrap();
    assert_eq!(replay["environment"]["os"]["value"]["id"], "windows");
    assert_eq!(
        replay["endpoints"].as_array().map_or(0, Vec::len),
        facts["displays"].as_array().map_or(0, Vec::len)
    );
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
            // Opt-in, and not asked for here.
            "decode" => reason == "not_requested",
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
