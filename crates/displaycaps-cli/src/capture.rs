// SPDX-License-Identifier: LGPL-2.1-or-later
// Copied from AudioCaps v1.0.0 (commit 24ef6cd) crates/audiocaps-cli/src/capture.rs; the generic
// framework (staging, file copy with redaction, command recording, tarball) is kept, every audio
// collector is dropped and the DRM connector copy is new and minimal.
//! `displaycaps capture`: saves the files and command outputs that DisplayCaps reads into a
//! redacted tarball. Read-only and passive:
//! - only regular files under `/proc`, `/sys` and `/etc` are read, never `/dev`;
//! - commands may only query, with a timeout, and their output is redacted; every command used
//!   here is passive: `drm_info` uses `drmModeGetConnectorCurrent` (never a forced probe) and
//!   never calls SET_MASTER; it and `vulkaninfo` open primary DRM nodes, so they run only inside
//!   a display session whose compositor already holds master, `xrandr --current` never re-probes outputs, and nothing writes
//!   KMS, compositor or DDC/CI state. `scripts/check-passive.sh` checks a capture under strace.
//!
//! What it saves: os-release and the kernel version; every DRM card and connector under
//! `/sys/class/drm` (status, modes, enabled, dpms, EDID with the serial zeroed) and the GPU's PCI
//! ids and driver link; the display driver's module parameters (e.g. amdgpu's feature masks);
//! `drm_info -j`; the compositor's output state (`wayland-info`, `kscreen-doctor -j`,
//! `wlr-randr --json`, Mutter's `GetCurrentState`, `xrandr --current --verbose`, and this
//! library's own compositor facts, `displaycaps-compositor.json`); and `vainfo -a`,
//! `vulkaninfo --summary` and this library's own decode facts, `displaycaps-decode.json` (render
//! nodes only: no device is created and nothing is decoded). A tool that isn't installed is recorded as skipped.
//!
//! On Windows it saves this library's own display facts (`displaycaps-windows.json`) and decode facts
//! instead, masked and searched by [`crate::windows`]. A Windows capture replays on every OS.
//!
//! Opt-in (`--ddc`, `--cec`): this library's DDC/CI facts (`displaycaps-ddc.json`: the default VCP
//! features and the capabilities string of each connected monitor, read with Get VCP Feature
//! only) and CEC facts (`displaycaps-cec.json`: query messages on configured adapters only). These
//! are the only reads of `/dev`, and only when asked.

use std::collections::BTreeSet;
use std::fs;
use std::io::{self, Read};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use displaycaps_backends::manifest::{CAPTURE_FORMAT, CapturedCommand, CapturedSandbox, Manifest};
use displaycaps_parse::edid;

use crate::redact::{RULES, Redactor};

/// Creates a symlink (captures hold sysfs links). On Windows this needs Developer Mode or admin.
pub(crate) fn symlink(target: impl AsRef<Path>, link: impl AsRef<Path>) -> io::Result<()> {
    #[cfg(unix)]
    return std::os::unix::fs::symlink(target, link);
    #[cfg(windows)]
    {
        let dir = link
            .as_ref()
            .parent()
            .unwrap_or(Path::new("."))
            .join(target.as_ref());
        if dir.is_dir() {
            std::os::windows::fs::symlink_dir(target, link)
        } else {
            std::os::windows::fs::symlink_file(target, link)
        }
    }
}

const MAX_FILE: u64 = 1 << 20;
const CMD_TIMEOUT: Duration = Duration::from_secs(5);

/// Options for a capture.
#[derive(Debug, Clone)]
pub struct Options {
    /// Directory to write the tarball into.
    pub out_dir: PathBuf,
    /// Label for the tarball name, e.g. `htpc`.
    pub label: String,
    /// Opt-in: save DDC/CI facts.
    pub ddc: bool,
    /// Opt-in: save CEC facts.
    pub cec: bool,
}

/// Records one of this library's in-process readers: its JSON output, redacted, or why not.
fn in_process(
    st: &mut Staging,
    name: &str,
    skipped: Option<&str>,
    facts: impl FnOnce() -> Result<String, String>,
) -> CapturedCommand {
    let mut rec = CapturedCommand {
        name: name.to_string(),
        argv: vec!["(in-process)".into()],
        exit_code: None,
        output_file: None,
        skipped: skipped.map(String::from),
    };
    if skipped.is_some() {
        return rec;
    }
    match facts() {
        Ok(mut text) => {
            text.push('\n');
            let file = format!("{name}.json");
            let text = match st.masked(&text) {
                Ok((text, _)) => text,
                Err(why) => {
                    rec.skipped = Some(why);
                    return rec;
                }
            };
            match fs::write(st.dir.join("commands").join(&file), text) {
                Ok(()) => {
                    rec.exit_code = Some(0);
                    rec.output_file = Some(file);
                }
                Err(e) => rec.skipped = Some(format!("could not write {file}: {e}")),
            }
        }
        Err(e) => {
            rec.exit_code = Some(1);
            rec.skipped = Some(e);
        }
    }
    rec
}

fn left_out(left: &[String]) -> String {
    format!(
        "left out, the masking missed something in it ({})",
        left.join(", ")
    )
}

/// Whether this is a kernel module's parameter holding one number.
fn is_number_file(path: &Path, text: &str) -> bool {
    let t = text.trim();
    path.parent()
        .and_then(Path::file_name)
        .is_some_and(|d| d == "parameters")
        && !t.is_empty()
        && t.strip_prefix("0x").map_or_else(
            || t.bytes().all(|b| b.is_ascii_digit() || b == b'-'),
            |hex| hex.bytes().all(|b| b.is_ascii_hexdigit()),
        )
}

struct Staging {
    dir: PathBuf,
    redactor: Redactor,
    files: usize,
    seen: BTreeSet<PathBuf>,
    notes: Vec<String>,
}

impl Staging {
    /// The masked form of a text and whether it is JSON, which is masked as such: in the raw text a
    /// serial of digits could overwrite a number. Or why it must not be written: what the search after
    /// the masking still finds in it.
    fn masked(&self, text: &str) -> Result<(String, bool), String> {
        let (out, left, json) = match serde_json::from_str::<serde_json::Value>(text) {
            Ok(mut v) => {
                self.redactor.json(&mut v);
                let mut s = serde_json::to_string_pretty(&v).unwrap_or_default();
                s.push('\n');
                let left = self.redactor.left_in_json(&v, &s);
                (s, left, true)
            }
            Err(_) => {
                let s = self.redactor.text(text);
                let left = self.redactor.left(&s);
                (s, left, false)
            }
        };
        if left.is_empty() {
            Ok((out, json))
        } else {
            Err(left_out(&left))
        }
    }

    fn dest(&self, live: &Path) -> PathBuf {
        self.dir
            .join("root")
            .join(live.strip_prefix("/").unwrap_or(live))
    }

    /// Copies one regular file (redacting it), or recreates one symlink with the same target.
    /// Device nodes are never opened.
    fn copy(&mut self, live: &Path) {
        if !self.seen.insert(live.to_path_buf()) || live.starts_with("/dev") {
            return;
        }
        let Ok(meta) = fs::symlink_metadata(live) else {
            return;
        };
        let dest = self.dest(live);
        if let Some(p) = dest.parent() {
            let _ = fs::create_dir_all(p);
        }
        if meta.file_type().is_symlink() {
            if let Ok(target) = fs::read_link(live) {
                let _ = symlink(target, &dest);
            }
            return;
        }
        if !meta.is_file() {
            return;
        }
        let mut buf = Vec::new();
        // procfs/sysfs report size 0 or 4096, so read with a cap instead of trusting the size.
        match fs::File::open(live).and_then(|f| f.take(MAX_FILE).read_to_end(&mut buf)) {
            Ok(_) => {}
            Err(e) => {
                if e.kind() != io::ErrorKind::PermissionDenied {
                    self.notes
                        .push(format!("unreadable: {} ({})", live.display(), e.kind()));
                }
                return;
            }
        }
        let data = if live.file_name().is_some_and(|n| n == "edid") {
            self.redactor.learn_edid(&buf);
            edid::redact_serials(&mut buf);
            buf
        } else if let Ok(text) = std::str::from_utf8(&buf) {
            // A serial of digits can equal a number by chance.
            let text = if is_number_file(live, text) {
                text.to_string()
            } else {
                self.redactor.text(text)
            };
            let left = if is_number_file(live, &text) {
                vec![]
            } else {
                self.redactor.left(&text)
            };
            if !left.is_empty() {
                self.notes
                    .push(format!("{}: {}", live.display(), left_out(&left)));
                return;
            }
            text.into_bytes()
        } else {
            self.notes.push(format!(
                "binary file not redacted, skipped: {}",
                live.display()
            ));
            return;
        };
        if fs::write(&dest, data).is_ok() {
            self.files += 1;
        }
    }

    /// Copies a directory tree of regular files and symlinks (not following links), `depth`
    /// directory levels deep (1 copies only the files directly inside).
    fn copy_tree(&mut self, live: &Path, depth: u32) {
        if depth == 0 {
            return;
        }
        let Ok(entries) = fs::read_dir(live) else {
            return;
        };
        let mut entries: Vec<_> = entries.flatten().collect();
        entries.sort_by_key(|e| e.file_name());
        for e in entries {
            let Ok(ft) = e.file_type() else { continue };
            let p = e.path();
            if ft.is_dir() {
                self.copy_tree(&p, depth - 1);
            } else if ft.is_file() || ft.is_symlink() {
                self.copy(&p);
            }
        }
    }
}

/// Runs one query command with a timeout and stores its redacted output under `commands/`.
fn run_command(
    st: &mut Staging,
    name: &str,
    argv: &[&str],
    env: &[(&str, &str)],
) -> CapturedCommand {
    let mut rec = CapturedCommand {
        name: name.to_string(),
        argv: argv.iter().map(|s| s.to_string()).collect(),
        exit_code: None,
        output_file: None,
        skipped: None,
    };
    let mut cmd = Command::new(argv[0]);
    cmd.args(&argv[1..])
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null());
    for (k, v) in env {
        cmd.env(k, v);
    }
    let mut child = match cmd.spawn() {
        Ok(c) => c,
        Err(e) => {
            rec.skipped = Some(format!("not run: {}", e.kind()));
            return rec;
        }
    };
    let mut stdout = child.stdout.take().expect("piped");
    let reader = std::thread::spawn(move || {
        let mut b = Vec::new();
        let _ = stdout.read_to_end(&mut b);
        b
    });
    let start = Instant::now();
    let status = loop {
        match child.try_wait() {
            Ok(Some(s)) => break Some(s),
            Ok(None) if start.elapsed() > CMD_TIMEOUT => {
                let _ = child.kill();
                let _ = child.wait();
                break None;
            }
            Ok(None) => std::thread::sleep(Duration::from_millis(20)),
            Err(_) => break None,
        }
    };
    let out = reader.join().unwrap_or_default();
    match status {
        None => rec.skipped = Some("timed out after 5 s".into()),
        Some(s) => {
            rec.exit_code = s.code();
            let text = String::from_utf8_lossy(&out);
            let (file, data) = match st.masked(&text) {
                Ok((data, true)) => (format!("{name}.json"), data),
                Ok((data, false)) => (format!("{name}.txt"), data),
                Err(why) => {
                    rec.skipped = Some(why);
                    return rec;
                }
            };
            if !data.trim().is_empty()
                && fs::write(st.dir.join("commands").join(&file), data).is_ok()
            {
                rec.output_file = Some(file);
            }
        }
    }
    rec
}

/// Query commands, run with the capturing user's environment (so they reach the session).
const COMMANDS: &[(&str, &[&str])] = &[
    ("drm_info", &["drm_info", "-j"]),
    ("wayland-info", &["wayland-info"]),
    ("kscreen-doctor", &["kscreen-doctor", "-j"]),
    ("wlr-randr", &["wlr-randr", "--json"]),
    (
        "mutter-displayconfig",
        &[
            "gdbus",
            "call",
            "--session",
            "--dest",
            "org.gnome.Mutter.DisplayConfig",
            "--object-path",
            "/org/gnome/Mutter/DisplayConfig",
            "--method",
            "org.gnome.Mutter.DisplayConfig.GetCurrentState",
        ],
    ),
    ("xrandr", &["xrandr", "--current", "--verbose"]),
    ("vainfo", &["vainfo", "-a"]),
    ("vulkaninfo", &["vulkaninfo", "--summary"]),
];

/// Commands that open a primary DRM node (`/dev/dri/card*`).
const PRIMARY_NODE: &[&str] = &["drm_info", "vulkaninfo"];

/// The GPU behind a card: PCI ids, uevent, the driver link, and that driver's module parameters.
fn copy_gpu(st: &mut Staging, card: &Path) {
    let dev = card.join("device");
    for f in [
        "vendor", "device",
        // Not subsystem_vendor or subsystem_device: the board ids identify the machine and the
        // library doesn't use them (uevent's copy is zeroed by the redactor).
        "class", "revision", "uevent", "driver", "boot_vga",
    ] {
        st.copy(&dev.join(f));
    }
    if let Ok(real) = fs::canonicalize(&dev) {
        st.copy(&real.join("driver"));
    }
    let driver = fs::read_link(dev.join("driver"))
        .ok()
        .and_then(|t| t.file_name().map(|n| n.to_string_lossy().into_owned()));
    for m in driver
        .iter()
        .map(String::as_str)
        .chain(["drm", "drm_kms_helper"])
    {
        st.copy_tree(&Path::new("/sys/module").join(m).join("parameters"), 1);
    }
}

/// Runs a capture and returns the tarball path.
pub fn capture(opts: &Options) -> io::Result<PathBuf> {
    let now_ms = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0);
    let stamp = crate::timefmt::stamp(now_ms / 1000);
    let base = format!("displaycaps-capture-{}-{stamp}", sanitize(&opts.label));
    fs::create_dir_all(&opts.out_dir)?;
    let dir = opts.out_dir.join(format!(".{base}.staging"));
    if dir.exists() {
        fs::remove_dir_all(&dir)?;
    }
    fs::create_dir_all(dir.join("root"))?;
    fs::create_dir_all(dir.join("commands"))?;

    if cfg!(windows) {
        let mut st = Staging {
            dir,
            redactor: crate::windows::redactor(|k| std::env::var(k).ok()),
            files: 0,
            seen: BTreeSet::new(),
            notes: vec![],
        };
        let commands = windows_commands(&mut st, opts);
        return finish(opts, &st, &base, now_ms, commands, crate::windows::RULES);
    }

    let host = fs::read_to_string("/proc/sys/kernel/hostname").ok();
    let user = std::env::var("USER")
        .ok()
        .or_else(|| std::env::var("LOGNAME").ok());
    let mut commands = Vec::new();
    let mut st = Staging {
        dir: dir.clone(),
        redactor: Redactor::new(host.as_deref(), user.as_deref()),
        files: 0,
        seen: BTreeSet::new(),
        notes: vec![],
    };

    for f in [
        "/proc/sys/kernel/osrelease",
        "/etc/os-release",
        "/usr/lib/os-release",
        "/.flatpak-info",
    ] {
        st.copy(Path::new(f));
    }
    if let Ok(rd) = fs::read_dir("/sys/class/drm") {
        let mut names: Vec<_> = rd.flatten().map(|e| e.path()).collect();
        names.sort();
        for p in names {
            let n = p
                .file_name()
                .map(|n| n.to_string_lossy().into_owned())
                .unwrap_or_default();
            // Cards (card1) and connectors (card1-HDMI-A-1), not render nodes.
            if !n.starts_with("card") {
                continue;
            }
            st.copy(&p);
            if let Ok(real) = fs::canonicalize(&p) {
                st.copy_tree(&real, 1);
                if !n.contains('-') {
                    copy_gpu(&mut st, &real);
                }
            }
        }
        st.copy(Path::new("/sys/class/drm/version"));
    }
    // drm_info and vulkaninfo open primary /dev/dri/card* nodes. If no compositor holds DRM
    // master on a card, the kernel makes the first opener master implicitly, and closing it can
    // restore the console (a visible modeset). Run them only inside a display session.
    let session =
        std::env::var_os("WAYLAND_DISPLAY").is_some() || std::env::var_os("DISPLAY").is_some();
    // This library's own compositor reader, in-process: the facts fixtures replay. It comes before the
    // commands, so the serials it finds are masked in their output too.
    let masks = st.redactor.clone();
    let rec = in_process(
        &mut st,
        displaycaps_backends::compositor::CAPTURED,
        (!session).then_some("no display session"),
        || {
            let facts = displaycaps_backends::compositor::live_facts_with(CMD_TIMEOUT, |s| {
                masks.serial(s)
            })?;
            serde_json::to_string_pretty(&facts).map_err(|e| e.to_string())
        },
    );
    commands.push(rec);
    for (name, argv) in COMMANDS {
        if PRIMARY_NODE.contains(name) && !session {
            commands.push(CapturedCommand {
                name: name.to_string(),
                argv: argv.iter().map(|s| s.to_string()).collect(),
                exit_code: None,
                output_file: None,
                skipped: Some(
                    "no display session: would open a primary DRM node nothing holds master on"
                        .into(),
                ),
            });
            continue;
        }
        let rec = run_command(&mut st, name, argv, &[]);
        commands.push(rec);
    }
    // This library's own decode reader (render nodes only), for fixtures to replay.
    commands.push(in_process(
        &mut st,
        displaycaps_backends::decode::CAPTURED,
        None,
        || {
            serde_json::to_string_pretty(&displaycaps_backends::decode::live_facts())
                .map_err(|e| e.to_string())
        },
    ));

    let ddc_req = displaycaps_backends::runtime::DdcRequest {
        codes: vec![],
        capabilities: true,
    };
    commands.push(in_process(
        &mut st,
        displaycaps_backends::ddc::CAPTURED,
        (!opts.ddc).then_some("DDC/CI not requested (capture --ddc)"),
        || {
            displaycaps_backends::ddc::live_facts(
                &displaycaps_model::ProbeScope::everything(),
                &ddc_req,
            )
            .and_then(|f| serde_json::to_string_pretty(&f).map_err(|e| e.to_string()))
        },
    ));
    commands.push(in_process(
        &mut st,
        displaycaps_backends::cec::CAPTURED,
        (!opts.cec).then_some("CEC not requested (capture --cec)"),
        || {
            displaycaps_backends::cec::read_live()
                .map_err(|(_, d)| d)
                .and_then(|f| serde_json::to_string_pretty(&f).map_err(|e| e.to_string()))
        },
    ));

    finish(opts, &st, &base, now_ms, commands, &[])
}

/// What a Windows capture holds: this library's display and decode facts, masked and searched, for
/// replay on every OS.
fn windows_commands(st: &mut Staging, opts: &Options) -> Vec<CapturedCommand> {
    use crate::windows::{checked, document, live};
    let display = live().and_then(|f| document(f, &st.redactor));
    let decode = checked(&displaycaps_backends::decode::live_facts(), &st.redactor);
    let mut out = vec![];
    for (name, text) in [
        (displaycaps_backends::windows::CAPTURED, display),
        (displaycaps_backends::decode::CAPTURED, decode),
    ] {
        let file = format!("{name}.json");
        let written = text.and_then(|t| {
            fs::write(st.dir.join("commands").join(&file), t + "\n")
                .map_err(|e| format!("could not write {file}: {e}"))
        });
        let mut rec = CapturedCommand {
            name: name.to_string(),
            argv: vec!["(in-process)".into()],
            exit_code: Some(0),
            output_file: Some(file),
            skipped: None,
        };
        if let Err(e) = written {
            eprintln!("displaycaps: {name}: {e}");
            rec.exit_code = Some(1);
            rec.output_file = None;
            rec.skipped = Some(e);
        }
        out.push(rec);
    }
    for (asked, what) in [(opts.ddc, "--ddc"), (opts.cec, "--cec")] {
        if asked {
            st.notes
                .push(format!("{what} was asked for: not read on Windows"));
        }
    }
    out
}

/// Writes the manifest (`rules`: the redaction rules besides the common ones) and the tarball.
fn finish(
    opts: &Options,
    st: &Staging,
    base: &str,
    now_ms: u64,
    commands: Vec<CapturedCommand>,
    rules: &[&str],
) -> io::Result<PathBuf> {
    let manifest = Manifest {
        format: CAPTURE_FORMAT,
        tool_version: env!("CARGO_PKG_VERSION").to_string(),
        captured_at_ms: now_ms,
        sandbox: CapturedSandbox {
            snap: std::env::var_os("SNAP_INSTANCE_NAME").is_some()
                || std::env::var_os("SNAP_NAME").is_some(),
            flatpak: Path::new("/.flatpak-info").exists(),
        },
        file_count: st.files,
        commands,
        redaction: RULES.iter().chain(rules).map(|s| s.to_string()).collect(),
        // They name paths, and a path can hold an address.
        notes: st.notes.iter().map(|n| st.redactor.text(n)).collect(),
    };
    let mut m = serde_json::to_string_pretty(&manifest).map_err(io::Error::other)?;
    m.push('\n');
    fs::write(st.dir.join("manifest.json"), m)?;

    let tarball = opts.out_dir.join(format!("{base}.tar.gz"));
    crate::archive::write(&st.dir, base, &tarball)?;
    fs::remove_dir_all(&st.dir)?;
    Ok(tarball)
}

fn sanitize(s: &str) -> String {
    let s: String = s
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || c == '-' {
                c.to_ascii_lowercase()
            } else {
                '-'
            }
        })
        .collect();
    if s.is_empty() { "system".into() } else { s }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn labels_are_sanitized() {
        assert_eq!(sanitize("My HTPC #1"), "my-htpc--1");
        assert_eq!(sanitize(""), "system");
    }

    fn staging(name: &str) -> Staging {
        let dir =
            std::env::temp_dir().join(format!("displaycaps-cap-{name}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(dir.join("root")).unwrap();
        fs::create_dir_all(dir.join("commands")).unwrap();
        Staging {
            dir,
            redactor: Redactor::new(Some("lab-host"), None),
            files: 0,
            seen: BTreeSet::new(),
            notes: vec![],
        }
    }

    #[test]
    fn copy_redacts_text_and_zeroes_edid_serials() {
        let mut st = staging("copy");
        let src = st.dir.join("live");
        fs::create_dir_all(&src).unwrap();
        fs::write(src.join("uevent"), "HOST=lab-host\n").unwrap();
        // A 128-byte base block with serial 0xDEADBEEF and a valid checksum.
        let mut edid_bytes = vec![0u8; 128];
        edid_bytes[..8].copy_from_slice(&[0, 255, 255, 255, 255, 255, 255, 0]);
        edid_bytes[12..16].copy_from_slice(&[0xEF, 0xBE, 0xAD, 0xDE]);
        let sum: u8 = edid_bytes[..127]
            .iter()
            .fold(0u8, |a, b| a.wrapping_add(*b));
        edid_bytes[127] = 0u8.wrapping_sub(sum);
        fs::write(src.join("edid"), &edid_bytes).unwrap();
        st.copy(&src.join("uevent"));
        st.copy(&src.join("edid"));
        assert_eq!(st.files, 2);
        let text = fs::read_to_string(st.dest(&src.join("uevent"))).unwrap();
        assert_eq!(text, "HOST=redacted-host\n");
        let out = fs::read(st.dest(&src.join("edid"))).unwrap();
        assert_eq!(&out[12..16], &[0, 0, 0, 0]);
        assert_eq!(
            out.iter().fold(0u8, |a, b| a.wrapping_add(*b)),
            0,
            "checksum fixed"
        );
        let _ = fs::remove_dir_all(&st.dir);
    }

    #[cfg(unix)] // only Linux captures copy files; `dest` places Unix paths
    #[test]
    fn a_file_the_masking_missed_something_in_is_left_out() {
        let mut st = staging("left");
        st.redactor.serial("QX7731Z9");
        let src = st.dir.join("live");
        fs::create_dir_all(&src).unwrap();
        fs::write(src.join("a"), "id=ABQX7731Z9CD\n").unwrap();
        fs::write(src.join("b"), "id=QX7731Z9\n").unwrap();
        st.copy(&src.join("a"));
        st.copy(&src.join("b"));
        assert_eq!(st.files, 1);
        assert!(!st.dest(&src.join("a")).exists());
        assert!(
            st.notes[0].contains("left out") && st.notes[0].contains("(serial)"),
            "{:?}",
            st.notes
        );
        assert!(!st.notes[0].contains("QX7731Z9"));
        let rec = in_process(&mut st, "facts", None, || Ok("ABQX7731Z9CD".into()));
        assert!(rec.output_file.is_none() && rec.skipped.is_some());
        let _ = fs::remove_dir_all(&st.dir);
    }

    /// A monitor whose serial is digits that also stand as ordinary numbers: nothing is left out for it,
    /// and no number is overwritten.
    #[test]
    fn a_serial_that_equals_a_number_costs_no_data() {
        let mut st = staging("numbers");
        st.redactor.serial("148500");
        st.redactor.serial("4294967201");
        let facts = r#"{"clock": 148500, "modifier": 4294967201, "name": "Maker 148500"}"#;
        let rec = in_process(&mut st, "facts", None, || Ok(facts.into()));
        assert_eq!(rec.skipped, None);
        let text = fs::read_to_string(st.dir.join("commands/facts.json")).unwrap();
        let v: serde_json::Value = serde_json::from_str(&text).expect("still JSON");
        assert_eq!(v["clock"], 148500);
        assert_eq!(v["modifier"], 4_294_967_201_u64);
        assert_eq!(v["name"], "Maker redacted-serial-1");
        // A module's parameter is a number; the same digits in another file are the serial.
        let param = Path::new("/sys/module/amdgpu/parameters/ppfeaturemask");
        assert!(is_number_file(param, "4294967201\n"));
        assert!(is_number_file(param, "0xfff7bfff\n"));
        assert!(!is_number_file(param, "Maker 148500\n"));
        assert!(!is_number_file(Path::new("/sys/class/drm/x"), "148500\n"));
        let _ = fs::remove_dir_all(&st.dir);
    }

    #[test]
    fn device_nodes_are_never_copied() {
        let mut st = staging("dev");
        st.copy(Path::new("/dev/null"));
        st.copy(Path::new("/dev/dri/card0"));
        assert_eq!(st.files, 0);
        assert!(!st.dest(Path::new("/dev/null")).exists());
        let _ = fs::remove_dir_all(&st.dir);
    }

    #[test]
    fn copy_tree_takes_only_the_requested_depth() {
        let mut st = staging("tree");
        let src = st.dir.join("live");
        fs::create_dir_all(src.join("power")).unwrap();
        fs::write(src.join("status"), "connected\n").unwrap();
        fs::write(src.join("power/control"), "auto\n").unwrap();
        st.copy_tree(&src, 1);
        assert_eq!(st.files, 1);
        let _ = fs::remove_dir_all(&st.dir);
    }

    #[cfg(unix)]
    #[test]
    fn run_command_records_output_and_skips_missing_tools() {
        let mut st = staging("cmd");
        let rec = run_command(&mut st, "echo", &["echo", "host lab-host"], &[]);
        assert_eq!(rec.exit_code, Some(0));
        let file = rec.output_file.expect("output stored");
        let text = fs::read_to_string(st.dir.join("commands").join(file)).unwrap();
        assert_eq!(text, "host redacted-host\n");
        let rec = run_command(&mut st, "nope", &["/nonexistent/displaycaps-tool"], &[]);
        assert!(rec.skipped.is_some() && rec.exit_code.is_none());
        let _ = fs::remove_dir_all(&st.dir);
    }
}
