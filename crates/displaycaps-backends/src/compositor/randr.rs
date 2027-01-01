// SPDX-License-Identifier: LGPL-2.1-or-later
//! The live X11 RandR reader (libxcb through the `xcb` crate). Read-only and passive: it uses
//! `GetScreenResourcesCurrent`, never `GetScreenResources` (which makes the server re-probe every
//! output), reads output properties with `delete` and `pending` off, and sends no request that
//! changes state.

use std::collections::BTreeMap;

use displaycaps_model::UnknownReason;
use xcb::{Xid, randr, x};

use super::facts::{RandrFacts, RandrMode, RandrOutput, Read, to_hex};
use super::{sigpipe, xconnect};

/// Output settings the compositor layer reports (read when its fields are in scope).
const SETTINGS: &[&str] = &["max bpc", "Colorspace", "Broadcast RGB"];

/// Reads RandR from the X display `display` (e.g. `:0`); with `outputs` false only the server
/// and RandR versions. Each output's `EDID` is read to join it to its connector; the settings
/// properties only with `settings`. libxcb's replies have no deadline: a hung X server holds the
/// reader thread (never the probe, whose backend deadline still applies).
pub(crate) fn read(display: &str, outputs: bool, settings: bool) -> Read<RandrFacts> {
    // Until the connection is closed again, which `read_inner` does on every path.
    let _sigpipe = sigpipe::Blocked::new();
    match read_inner(display, outputs, settings) {
        Ok(f) => Read::Ok(f),
        Err((r, d)) => Read::err(r, d),
    }
}

type Fail = (UnknownReason, String);

fn e(err: impl std::fmt::Display) -> Fail {
    (UnknownReason::ReadError, err.to_string())
}

fn read_inner(display: &str, outputs: bool, settings: bool) -> Result<RandrFacts, Fail> {
    let (conn, screen) = xconnect::connect(display).map_err(|err| {
        (
            UnknownReason::ServiceNotRunning,
            format!("X display {display}: {err}"),
        )
    })?;
    let setup = conn.get_setup();
    let root = setup
        .roots()
        .nth(usize::try_from(screen).unwrap_or(0))
        .ok_or_else(|| e("no X screen"))?
        .root();
    let mut facts = RandrFacts {
        vendor: Some(setup.vendor().to_utf8().into_owned()),
        release: Some(setup.release_number()),
        ..RandrFacts::default()
    };
    let v = conn
        .wait_for_reply(conn.send_request(&randr::QueryVersion {
            major_version: 1,
            minor_version: 6,
        }))
        .map_err(|err| (UnknownReason::NotExposed, format!("RandR: {err}")))?;
    facts.version = [v.major_version(), v.minor_version()];
    if !outputs {
        return Ok(facts);
    }
    let res = conn
        .wait_for_reply(conn.send_request(&randr::GetScreenResourcesCurrent { window: root }))
        .map_err(e)?;
    let ts = res.config_timestamp();
    let modes: BTreeMap<u32, RandrMode> = res.modes().iter().map(|m| (m.id, mode(m))).collect();
    let mut atom_names = BTreeMap::new();
    for &output in res.outputs() {
        let info = conn
            .wait_for_reply(conn.send_request(&randr::GetOutputInfo {
                output,
                config_timestamp: ts,
            }))
            .map_err(e)?;
        let mut o = RandrOutput {
            name: String::from_utf8_lossy(info.name()).into_owned(),
            connection: match info.connection() {
                randr::Connection::Connected => "connected",
                randr::Connection::Disconnected => "disconnected",
                _ => "unknown",
            }
            .into(),
            modes: info
                .modes()
                .iter()
                .filter_map(|m| modes.get(&m.resource_id()).copied())
                .collect(),
            preferred: usize::from(info.num_preferred()),
            ..RandrOutput::default()
        };
        let crtc = info.crtc();
        if !crtc.is_none() {
            let c = conn
                .wait_for_reply(conn.send_request(&randr::GetCrtcInfo {
                    crtc,
                    config_timestamp: ts,
                }))
                .map_err(e)?;
            o.current = modes.get(&c.mode().resource_id()).copied();
        }
        let props = conn
            .wait_for_reply(conn.send_request(&randr::ListOutputProperties { output }))
            .map_err(e)?;
        for &atom in props.atoms() {
            let name = atom_name(&conn, &mut atom_names, atom)?;
            if name != "EDID" && !(settings && SETTINGS.contains(&name.as_str())) {
                continue;
            }
            let p = conn
                .wait_for_reply(conn.send_request(&randr::GetOutputProperty {
                    output,
                    property: atom,
                    r#type: x::ATOM_ANY,
                    long_offset: 0,
                    long_length: 1024,
                    delete: false,
                    pending: false,
                }))
                .map_err(e)?;
            let text = if name == "EDID" {
                to_hex(p.data::<u8>())
            } else if p.r#type() == x::ATOM_ATOM {
                let mut names = vec![];
                for &a in p.data::<x::Atom>() {
                    names.push(atom_name(&conn, &mut atom_names, a)?);
                }
                names.join(",")
            } else {
                match p.format() {
                    32 => join(p.data::<u32>().iter().map(|v| *v as i32)),
                    16 => join(p.data::<u16>().iter()),
                    _ => join(p.data::<u8>().iter()),
                }
            };
            o.properties.insert(name, text);
        }
        facts.outputs.push(o);
    }
    Ok(facts)
}

fn join<T: ToString>(it: impl Iterator<Item = T>) -> String {
    it.map(|v| v.to_string()).collect::<Vec<_>>().join(",")
}

fn atom_name(
    conn: &xcb::Connection,
    cache: &mut BTreeMap<u32, String>,
    atom: x::Atom,
) -> Result<String, Fail> {
    if let Some(n) = cache.get(&atom.resource_id()) {
        return Ok(n.clone());
    }
    let r = conn
        .wait_for_reply(conn.send_request(&x::GetAtomName { atom }))
        .map_err(e)?;
    let n = r.name().to_utf8().into_owned();
    cache.insert(atom.resource_id(), n.clone());
    Ok(n)
}

fn mode(m: &randr::ModeInfo) -> RandrMode {
    let interlaced = m.mode_flags.contains(randr::ModeFlag::INTERLACE);
    let mut total = u64::from(m.htotal) * u64::from(m.vtotal);
    if m.mode_flags.contains(randr::ModeFlag::DOUBLE_SCAN) {
        total *= 2;
    }
    // Rounded like the kernel's drm_mode_vrefresh, so RandR and KMS agree.
    let mut mhz = (u64::from(m.dot_clock) * 1000 + total / 2)
        .checked_div(total)
        .unwrap_or(0);
    if interlaced {
        mhz *= 2;
    }
    RandrMode {
        width: m.width,
        height: m.height,
        refresh_mhz: u32::try_from(mhz).unwrap_or(u32::MAX),
        interlaced,
    }
}

/// Watches RandR on `display`: asks for this client's screen, output, CRTC and output-property
/// change notifications on the root window (that only sets this connection's event mask) and
/// sends `CompositorChange` for each batch, checking every `poll_every` (libxcb's fd can't be
/// borrowed without unsafe code, so the queue is polled). Stops when `stop` is set or the
/// connection ends.
pub(crate) fn watch(
    display: &str,
    tx: &std::sync::mpsc::Sender<crate::watch::Cause>,
    stop: &std::sync::atomic::AtomicBool,
    poll_every: std::time::Duration,
) {
    use std::sync::atomic::Ordering;
    // First, so that it outlives the connection on every return.
    let _sigpipe = sigpipe::Blocked::new();
    let Ok((conn, screen)) = xconnect::connect(display) else {
        return;
    };
    let Some(root) = conn
        .get_setup()
        .roots()
        .nth(usize::try_from(screen).unwrap_or(0))
        .map(|s| s.root())
    else {
        return;
    };
    let ck = conn.send_request_checked(&randr::SelectInput {
        window: root,
        enable: randr::NotifyMask::SCREEN_CHANGE
            | randr::NotifyMask::CRTC_CHANGE
            | randr::NotifyMask::OUTPUT_CHANGE
            | randr::NotifyMask::OUTPUT_PROPERTY,
    });
    if conn.check_request(ck).is_err() {
        return;
    }
    while !stop.load(Ordering::SeqCst) {
        let mut changed = false;
        loop {
            match conn.poll_for_event() {
                Ok(Some(_)) => changed = true,
                Ok(None) => break,
                Err(_) => return,
            }
        }
        if changed && tx.send(crate::watch::Cause::CompositorChange).is_err() {
            return;
        }
        std::thread::sleep(poll_every);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    use std::io::{Read as _, Write as _};
    use std::os::unix::net::{UnixListener, UnixStream};
    use std::path::Path;
    use std::sync::atomic::AtomicBool;
    use std::time::Duration;

    /// What the server does once a client has set up its connection.
    #[derive(Clone, Copy, Debug)]
    enum Then {
        /// Hangs up at once.
        Leave,
        /// Hangs up when asked for RandR.
        LeaveWhenAsked,
        /// Has no RandR.
        Without,
        /// Answers the question for RandR with an error.
        Fail,
        /// Has RandR, and hangs up at the first request for it.
        LeaveLater,
    }

    fn serve(mut s: UnixStream, then: Then) -> std::io::Result<()> {
        let mut head = [0; 12];
        s.read_exact(&mut head)?;
        let len = |at: usize| usize::from(u16::from_ne_bytes([head[at], head[at + 1]]));
        let mut auth = vec![0; len(6).next_multiple_of(4) + len(8).next_multiple_of(4)];
        s.read_exact(&mut auth)?;
        // Accepted, X11, and the length of what follows in units of 4 bytes.
        let mut setup = vec![1, 0];
        for v in [11_u16, 0, 19] {
            setup.extend(v.to_ne_bytes());
        }
        // Release, resource ids, motion buffer; vendor length and largest request; one screen, no formats.
        for v in [1_u32, 0x20_0000, 0x1f_ffff, 0] {
            setup.extend(v.to_ne_bytes());
        }
        for v in [4_u16, 0xffff] {
            setup.extend(v.to_ne_bytes());
        }
        setup.extend([1, 0, 0, 0, 32, 32, 8, 255, 0, 0, 0, 0]);
        setup.extend(b"test");
        // The screen: its root window, and no depths.
        setup.extend(0x100_u32.to_ne_bytes());
        setup.extend([0; 36]);
        s.write_all(&setup)?;
        if matches!(then, Then::Leave) {
            return Ok(());
        }
        // QueryExtension with the name "RANDR".
        let mut ask = [0; 16];
        s.read_exact(&mut ask)?;
        assert_eq!((ask[0], &ask[8..13]), (98, &b"RANDR"[..]));
        let mut answer = [0; 32];
        answer[2..4].copy_from_slice(&1_u16.to_ne_bytes());
        match then {
            Then::Leave | Then::LeaveWhenAsked => return Ok(()),
            Then::Without => answer[0] = 1,
            Then::Fail => answer[1] = 17,
            Then::LeaveLater => {
                answer[0] = 1;
                answer[8..12].copy_from_slice(&[1, 140, 89, 147]);
            }
        }
        s.write_all(&answer)?;
        if matches!(then, Then::LeaveLater) {
            s.read_exact(&mut [0; 4])?;
            return Ok(());
        }
        // The client is the one to close.
        s.read_to_end(&mut Vec::new()).map(|_| ())
    }

    /// Without RandR, or when the server goes away at any point after the setup, a read gives a
    /// reason and a watch ends. The xcb crate's own lookup of the extension panics in the one case
    /// and reads through a null pointer in the other, so it isn't used.
    #[test]
    fn servers_without_randr_or_gone() {
        let number = 40000 + std::process::id() % 10000;
        let dir = Path::new("/tmp/.X11-unix");
        std::fs::create_dir_all(dir).unwrap();
        let socket = dir.join(format!("X{number}"));
        let display = format!(":{number}");
        for then in [
            Then::Leave,
            Then::LeaveWhenAsked,
            Then::Without,
            Then::Fail,
            Then::LeaveLater,
        ] {
            let _ = std::fs::remove_file(&socket);
            let server = UnixListener::bind(&socket).unwrap();
            std::thread::scope(|s| {
                s.spawn(|| {
                    for _ in 0..2 {
                        // A client that is gone first isn't an error of the server.
                        let _ = serve(server.accept().unwrap().0, then);
                    }
                });
                match read(&display, true, true) {
                    Read::Ok(_) => panic!("{then:?}: read"),
                    Read::Err { detail, .. } => assert!(!detail.is_empty(), "{then:?}"),
                }
                let (tx, _rx) = std::sync::mpsc::channel();
                let stop = AtomicBool::new(false);
                watch(&display, &tx, &stop, Duration::from_millis(1));
            });
        }
        std::fs::remove_file(&socket).unwrap();
    }
}
