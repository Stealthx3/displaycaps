// SPDX-License-Identifier: LGPL-2.1-or-later
//! Connecting to the X server without libXau.
//!
//! `xcb_connect` asks libXau which `.Xauthority` entry to send. Unless `XAUTHORITY` is set, libXau
//! builds the file's path in a static buffer that it frees and replaces without a lock, so two
//! threads that connect at once damage the heap. One of them can be the application's own, which no
//! lock in here can hold back. libxcb leaves libXau alone when it's given the authorization, even
//! an empty one (`xcb_connect_to_display_with_auth_info`, and `xcb_connect_to_fd` always). So the
//! entry is found here, by the rules of libxcb's `get_authptr` and libXau's `XauGetBestAuthByAddr`.
//!
//! Which entry fits depends on the server's address. A local display is this machine's host name,
//! and libxcb opens the socket as ever. For a remote one the socket is opened here, as libxcb does
//! it, to learn the address it reached.
//!
//! One difference: `XDM-AUTHORIZATION-1` entries (DES, used by XDMCP logins) are not used. A
//! display that accepts nothing else is reported as one that refused the connection.
//!
//! The cookie is a secret: it's never copied, logged or part of an error, and its buffer is
//! overwritten after the connection is set up.
// The xcb crate's safe API takes the cookie as `&str` and rejects NUL bytes; a cookie is 16 random
// bytes. So libxcb is called here.
#![allow(unsafe_code)]

use std::ffi::{CString, OsString, c_char, c_int};
use std::io::Read as _;
use std::net::{IpAddr, Shutdown, SocketAddr, TcpStream, ToSocketAddrs as _};
use std::os::fd::IntoRawFd;
use std::os::unix::fs::OpenOptionsExt;
use std::path::{Path, PathBuf};
use std::sync::mpsc::{RecvTimeoutError, channel};
use std::time::Duration;

use displaycaps_parse::xauthority::{
    FAMILY_INTERNET, FAMILY_INTERNET6, FAMILY_LOCAL, MIT_MAGIC_COOKIE, mit_cookie,
};
use xcb::ConnError;
use xcb::ffi::xcb_connection_t;

/// The most that is read of an authorization file. An entry has about 60 bytes, so this is room for
/// thousands; entries past it are not seen.
const FILE_LIMIT: u64 = 1 << 20;

/// How long one address of a remote display may take to answer. The system would wait for minutes,
/// and a watch can't stop meanwhile.
const CONNECT_TIMEOUT: Duration = Duration::from_secs(3);

/// How long a remote display may then take for its whole greeting. An SSH tunnel accepts at once,
/// whether or not a server at its other end answers.
const GREETING_TIMEOUT: Duration = Duration::from_secs(5);

/// `xcb_auth_info_t`.
#[repr(C)]
struct AuthInfo {
    namelen: c_int,
    name: *mut c_char,
    datalen: c_int,
    data: *mut c_char,
}

#[link(name = "xcb")]
unsafe extern "C" {
    fn xcb_connect_to_display_with_auth_info(
        display: *const c_char,
        auth: *mut AuthInfo,
        screen: *mut c_int,
    ) -> *mut xcb_connection_t;
    fn xcb_connect_to_fd(fd: c_int, auth: *mut AuthInfo) -> *mut xcb_connection_t;
    fn xcb_connection_has_error(c: *mut xcb_connection_t) -> c_int;
    fn xcb_disconnect(c: *mut xcb_connection_t);
}

/// Connects to `display` (e.g. `:0`) and returns the connection and the screen the name asks for.
pub(super) fn connect(display: &str) -> Result<(xcb::Connection, i32), ConnError> {
    connect_within(display, GREETING_TIMEOUT)
}

fn connect_within(
    display: &str,
    greeting: Duration,
) -> Result<(xcb::Connection, i32), ConnError> {
    match parse(display) {
        Target::Tcp(t) => {
            let stream = open_tcp(&t).ok_or(ConnError::Connection)?;
            let peer = stream.peer_addr().map_err(|_| ConnError::Connection)?;
            let (family, address) = peer_address(peer.ip());
            let file = AuthFile::read();
            let cookie = file.cookie(family, &address, Some(t.number));
            let ours = stream.try_clone().map_err(|_| ConnError::Connection)?;
            let c = or_shut_down(&ours, greeting, || {
                // SAFETY: `auth` and what it points to outlive the call, which only reads them, and
                // the descriptor is handed over: libxcb closes it on every path.
                with_auth(cookie, |auth| unsafe {
                    xcb_connect_to_fd(stream.into_raw_fd(), auth)
                })
            })
            .ok_or(ConnError::Connection)?;
            let conn = adopt(c)?;
            // `xcb_connect` refuses a screen the server doesn't have; `xcb_connect_to_fd` has no name.
            let screens = conn.get_setup().roots().count();
            if usize::try_from(t.screen).is_ok_and(|s| s >= screens) {
                return Err(ConnError::ClosedInvalidScreen);
            }
            Ok((conn, t.screen))
        }
        Target::Local(number) => {
            let name = CString::new(display).map_err(|_| ConnError::ClosedParseErr)?;
            let file = AuthFile::read();
            let cookie = file.cookie(FAMILY_LOCAL, &host_name(), number);
            let mut screen = 0;
            // SAFETY: the name, `auth` with what it points to and `screen` outlive the call.
            let c = with_auth(cookie, |auth| unsafe {
                xcb_connect_to_display_with_auth_info(name.as_ptr(), auth, &raw mut screen)
            });
            Ok((adopt(c)?, screen))
        }
    }
}

/// Runs `call`, which waits for the other end of `stream`, and shuts the connection down if that takes
/// longer than `limit`; the wait then ends with an error. A receive timeout on the socket would do
/// nothing: libxcb doesn't block in the read but in a `poll` without a limit. `None` when there is no
/// thread to keep the time, and `call` didn't run.
fn or_shut_down<T>(stream: &TcpStream, limit: Duration, call: impl FnOnce() -> T) -> Option<T> {
    std::thread::scope(|s| {
        let (done, wait) = channel::<()>();
        std::thread::Builder::new()
            .name("displaycaps-x11-limit".into())
            .spawn_scoped(s, move || {
                if wait.recv_timeout(limit) == Err(RecvTimeoutError::Timeout) {
                    let _ = stream.shutdown(Shutdown::Both);
                }
            })
            .ok()?;
        let result = call();
        drop(done);
        Some(result)
    })
}

/// Runs `call` with the authorization to send: `cookie`, or an empty one. Never a null pointer, which
/// would make libxcb ask libXau.
fn with_auth<T>(cookie: Option<&[u8]>, call: impl FnOnce(*mut AuthInfo) -> T) -> T {
    let (name, data) = match cookie {
        Some(c) => (MIT_MAGIC_COOKIE, c),
        None => (&b""[..], &b""[..]),
    };
    // Both lengths come from 16-bit fields of the file. libxcb only reads through the pointers.
    let mut auth = AuthInfo {
        namelen: c_int::try_from(name.len()).unwrap_or(0),
        name: name.as_ptr().cast_mut().cast(),
        datalen: c_int::try_from(data.len()).unwrap_or(0),
        data: data.as_ptr().cast_mut().cast(),
    };
    call(&raw mut auth)
}

/// Takes ownership of what libxcb returned: a connection, or why there is none.
fn adopt(c: *mut xcb_connection_t) -> Result<xcb::Connection, ConnError> {
    // SAFETY: libxcb never returns null: it's a connection, or a static error object that
    // `xcb_connection_has_error` and `xcb_disconnect` accept. Nothing else holds `c`.
    unsafe {
        let error = xcb_connection_has_error(c);
        if error != 0 {
            xcb_disconnect(c);
            return Err(match error {
                2 => ConnError::ClosedExtNotSupported,
                3 => ConnError::ClosedMemInsufficient,
                4 => ConnError::ClosedReqLenExceed,
                5 => ConnError::ClosedParseErr,
                6 => ConnError::ClosedInvalidScreen,
                7 => ConnError::ClosedFdPassingFailed,
                _ => ConnError::Connection,
            });
        }
        // Without extensions: the crate's lookup of one panics when the server lacks it, and reads
        // through a null pointer when the server is gone by then. libxcb checks for RandR itself
        // at the first request, which then fails with an error.
        let conn = xcb::Connection::from_raw_conn(c);
        conn.has_error().map(|()| conn)
    }
}

/// Where a display name leads, as libxcb reads it.
#[derive(Debug, PartialEq, Eq)]
enum Target {
    /// A socket on this machine, or a name libxcb will refuse. With the display number when it's
    /// plain digits.
    Local(Option<i32>),
    /// A host name or address.
    Tcp(Tcp),
}

#[derive(Debug, PartialEq, Eq)]
struct Tcp {
    host: String,
    number: i32,
    screen: i32,
}

/// Reads a display name: `[protocol/][host]:number[.screen]`, or the path of a socket. Whatever
/// isn't plainly a remote display is left to libxcb.
fn parse(display: &str) -> Target {
    // A socket path counts as display 0.
    if display.starts_with('/')
        || display
            .strip_prefix("unix:")
            .is_some_and(|p| p.contains('/'))
    {
        return Target::Local(Some(0));
    }
    let (protocol, name) = match display.rsplit_once('/') {
        Some((p, n)) => (Some(p), n),
        None => (None, display),
    };
    let Some((host, numbers)) = name.rsplit_once(':') else {
        return Target::Local(None);
    };
    let (number, screen) = numbers.split_once('.').unwrap_or((numbers, "0"));
    let (Some(number), Some(screen)) = (digits(number), digits(screen)) else {
        return Target::Local(None);
    };
    let tcp = matches!(protocol, None | Some("tcp" | "inet" | "inet6"));
    if tcp && !host.is_empty() && host != "unix" {
        Target::Tcp(Tcp {
            host: host.into(),
            number,
            screen,
        })
    } else {
        Target::Local(Some(number))
    }
}

fn digits(s: &str) -> Option<i32> {
    s.bytes()
        .all(|b| b.is_ascii_digit())
        .then(|| s.parse().ok())
        .flatten()
}

/// Connects to the first address of the host that answers, with the socket options libxcb sets.
fn open_tcp(t: &Tcp) -> Option<TcpStream> {
    // libxcb computes the port in 16 bits.
    let port = (i64::from(t.number) + 6000) as u16;
    let host = t
        .host
        .strip_prefix('[')
        .and_then(|h| h.strip_suffix(']'))
        .unwrap_or(&t.host);
    let stream = first_answer((host, port).to_socket_addrs().ok()?, CONNECT_TIMEOUT)?;
    let _ = stream.set_nodelay(true);
    let _ = nix::sys::socket::setsockopt(&stream, nix::sys::socket::sockopt::KeepAlive, &true);
    Some(stream)
}

/// The connection to the first of `addresses` that answers within `limit`.
fn first_answer(
    mut addresses: impl Iterator<Item = SocketAddr>,
    limit: Duration,
) -> Option<TcpStream> {
    addresses.find_map(|a| TcpStream::connect_timeout(&a, limit).ok())
}

/// The family and address an entry for the server at `ip` has. The loopback addresses are this
/// machine.
fn peer_address(ip: IpAddr) -> (u16, Vec<u8>) {
    let local = || (FAMILY_LOCAL, host_name());
    match ip.to_canonical() {
        IpAddr::V4(a) if a == std::net::Ipv4Addr::LOCALHOST => local(),
        IpAddr::V4(a) => (FAMILY_INTERNET, a.octets().to_vec()),
        IpAddr::V6(a) if a.is_loopback() => local(),
        IpAddr::V6(a) => (FAMILY_INTERNET6, a.octets().to_vec()),
    }
}

/// The host name, as `gethostname` gives it.
fn host_name() -> Vec<u8> {
    use std::os::unix::ffi::OsStrExt;
    nix::sys::utsname::uname()
        .map(|u| u.nodename().as_bytes().to_vec())
        .unwrap_or_default()
}

/// The bytes of the authorization file, overwritten when dropped. Deliberately without `Debug`.
struct AuthFile(Vec<u8>);

impl AuthFile {
    /// Reads the process's authorization file; empty when there is none or it can't be read.
    fn read() -> Self {
        authority_path(std::env::var_os("XAUTHORITY"), std::env::var_os("HOME"))
            .and_then(|p| Self::read_from(&p))
            .unwrap_or(Self(vec![]))
    }

    fn read_from(path: &Path) -> Option<Self> {
        use nix::{fcntl::OFlag, unistd};
        // As libXau: for the real user, also in a set-user-ID program.
        unistd::access(path, unistd::AccessFlags::R_OK).ok()?;
        // A pipe in its place must not hold the thread.
        let mut f = std::fs::OpenOptions::new()
            .read(true)
            .custom_flags(OFlag::O_NONBLOCK.bits())
            .open(path)
            .ok()?;
        let meta = f.metadata().ok()?;
        if !meta.is_file() {
            return None;
        }
        // The full size at once: a buffer that grows would leave copies behind.
        let size = usize::try_from(meta.len().min(FILE_LIMIT)).ok()?;
        let mut file = Self(vec![0; size]);
        let mut at = 0;
        while at < size {
            match f.read(&mut file.0[at..]) {
                Ok(0) => break,
                Ok(n) => at += n,
                Err(e) if e.kind() == std::io::ErrorKind::Interrupted => {}
                Err(_) => return None,
            }
        }
        file.0.truncate(at);
        Some(file)
    }

    fn cookie(&self, family: u16, address: &[u8], number: Option<i32>) -> Option<&[u8]> {
        mit_cookie(&self.0, family, address, number?.to_string().as_bytes())
    }
}

impl Drop for AuthFile {
    fn drop(&mut self) {
        wipe(&mut self.0);
    }
}

/// Overwrites `bytes`; volatile, so the compiler can't leave it out.
fn wipe(bytes: &mut [u8]) {
    for b in bytes {
        // SAFETY: `b` is a valid, exclusive reference.
        unsafe { std::ptr::write_volatile(b, 0) };
    }
    std::sync::atomic::compiler_fence(std::sync::atomic::Ordering::SeqCst);
}

/// `XAUTHORITY` as it is, even empty, else `.Xauthority` in `HOME`.
fn authority_path(xauthority: Option<OsString>, home: Option<OsString>) -> Option<PathBuf> {
    if let Some(p) = xauthority {
        return Some(p.into());
    }
    let mut p = home?;
    p.push(if p == "/" {
        ".Xauthority"
    } else {
        "/.Xauthority"
    });
    Some(p.into())
}

#[cfg(test)]
mod tests {
    use super::*;

    use std::io::{Read, Write};
    use std::net::TcpListener;
    use std::os::unix::net::UnixListener;
    use std::process::Command;
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::time::Instant;

    use displaycaps_parse::xauthority::FAMILY_WILD;

    #[test]
    fn display_names() {
        let tcp = |host: &str, number, screen| {
            Target::Tcp(Tcp {
                host: host.into(),
                number,
                screen,
            })
        };
        assert_eq!(parse(":0"), Target::Local(Some(0)));
        assert_eq!(parse(":12.1"), Target::Local(Some(12)));
        assert_eq!(parse("unix:3"), Target::Local(Some(3)));
        assert_eq!(parse("unix/host:3"), Target::Local(Some(3)));
        assert_eq!(parse("/tmp/.X11-unix/X5"), Target::Local(Some(0)));
        assert_eq!(parse("unix:/tmp/.X11-unix/X5.1"), Target::Local(Some(0)));
        assert_eq!(parse("host:10.0"), tcp("host", 10, 0));
        assert_eq!(parse("tcp/host:1.2"), tcp("host", 1, 2));
        assert_eq!(parse("[2001:db8::1]:1"), tcp("[2001:db8::1]", 1, 0));
        for odd in [
            "",
            "host",
            ":",
            ":x",
            ":1.",
            ":1.x",
            "host:-1",
            ":99999999999",
        ] {
            assert_eq!(parse(odd), Target::Local(None), "{odd}");
        }
    }

    #[test]
    fn peers() {
        let of = |s: &str| peer_address(s.parse().unwrap());
        assert_eq!(of("127.0.0.1"), (FAMILY_LOCAL, host_name()));
        assert_eq!(of("::1"), (FAMILY_LOCAL, host_name()));
        assert_eq!(of("::ffff:127.0.0.1"), (FAMILY_LOCAL, host_name()));
        assert_eq!(of("127.0.0.2"), (FAMILY_INTERNET, vec![127, 0, 0, 2]));
        assert_eq!(
            of("::ffff:192.0.2.9"),
            (FAMILY_INTERNET, vec![192, 0, 2, 9])
        );
        let (family, address) = of("2001:db8::1");
        assert_eq!((family, address.len()), (FAMILY_INTERNET6, 16));
    }

    /// An address that never answers is given up, and the next one is tried.
    #[test]
    fn silent_address() {
        // A full queue: the system drops further connection requests without an answer. Listening
        // again only makes the queue shorter.
        let silent = TcpListener::bind("127.0.0.1:0").unwrap();
        let none = nix::sys::socket::Backlog::new(0).unwrap();
        nix::sys::socket::listen(&silent, none).unwrap();
        let silent_at = silent.local_addr().unwrap();
        let limit = Duration::from_millis(200);
        let mut queue = vec![];
        while let Ok(s) = TcpStream::connect_timeout(&silent_at, limit) {
            queue.push(s);
            assert!(queue.len() < 50, "the queue never fills");
        }

        let start = Instant::now();
        assert!(first_answer([silent_at].into_iter(), limit).is_none());
        let took = start.elapsed();
        assert!(took >= limit && took < limit * 20, "{took:?}");

        let good = TcpListener::bind("127.0.0.1:0").unwrap();
        let good_at = good.local_addr().unwrap();
        let s = first_answer([silent_at, good_at].into_iter(), limit).unwrap();
        assert_eq!(s.peer_addr().unwrap(), good_at);
    }

    /// A server that accepts and then says nothing, or too little too slowly, is given up. One that
    /// greets in time is kept, also after the limit.
    #[test]
    fn silent_server() {
        // A port that stands for a display number.
        let (server, number) = (0..1000)
            .map(|i| 45000 + (std::process::id() + i * 7) % 10000)
            .find_map(|n| {
                let l = TcpListener::bind(("127.0.0.1", 6000 + n as u16)).ok()?;
                Some((l, n))
            })
            .unwrap();
        let display = format!("127.0.0.1:{number}");
        let limit = Duration::from_millis(300);
        // The greeting: accepted, X11, no vendor, one screen without depths.
        let mut greeting = vec![1, 0];
        for v in [11_u16, 0, 18] {
            greeting.extend(v.to_ne_bytes());
        }
        greeting.extend([0; 18]);
        greeting.extend(0xffff_u16.to_ne_bytes());
        greeting.extend([1, 0, 0, 0, 32, 32, 8, 255, 0, 0, 0, 0]);
        greeting.extend([0; 40]);

        // Each case: how many bytes of the greeting it sends, and the pause after each.
        for (what, bytes, pause) in [
            ("silent", 0, 0),
            ("half a greeting", 40, 0),
            ("a byte at a time", greeting.len(), 50),
        ] {
            std::thread::scope(|s| {
                s.spawn(|| {
                    let mut c = server.accept().unwrap().0;
                    request(&mut c);
                    for b in &greeting[..bytes] {
                        // The client gives up in between.
                        if c.write_all(&[*b]).is_err() {
                            break;
                        }
                        std::thread::sleep(Duration::from_millis(pause));
                    }
                    // Keeps the connection open until the client is gone.
                    let _ = c.read_to_end(&mut vec![]);
                });
                let start = Instant::now();
                assert!(connect_within(&display, limit).is_err(), "{what}");
                let took = start.elapsed();
                assert!(took >= limit && took < limit * 10, "{what}: {took:?}");
            });
        }

        std::thread::scope(|s| {
            s.spawn(|| {
                let mut c = server.accept().unwrap().0;
                request(&mut c);
                c.write_all(&greeting).unwrap();
                let _ = c.read_to_end(&mut vec![]);
            });
            let (conn, screen) = connect_within(&display, limit).unwrap();
            assert_eq!(screen, 0);
            std::thread::sleep(limit * 2);
            assert!(conn.has_error().is_ok());
            // Nothing has come, and the connection still stands.
            assert!(matches!(conn.poll_for_event(), Ok(None)));
        });
    }

    #[test]
    fn paths() {
        let at = |x: Option<&str>, h: Option<&str>| {
            authority_path(x.map(Into::into), h.map(Into::into))
                .map(|p| p.to_string_lossy().into_owned())
        };
        assert_eq!(at(Some("/x"), Some("/h")).as_deref(), Some("/x"));
        assert_eq!(at(Some(""), Some("/h")).as_deref(), Some(""));
        assert_eq!(at(None, Some("/h")).as_deref(), Some("/h/.Xauthority"));
        assert_eq!(at(None, Some("/")).as_deref(), Some("/.Xauthority"));
        assert_eq!(at(None, None), None);
    }

    #[test]
    fn files() {
        let dir = std::env::temp_dir().join(format!("displaycaps-xauth-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let p = dir.join("big");
        std::fs::write(&p, vec![7; FILE_LIMIT as usize + 100]).unwrap();
        assert_eq!(
            AuthFile::read_from(&p).unwrap().0.len(),
            FILE_LIMIT as usize
        );
        assert!(AuthFile::read_from(&dir).is_none());
        assert!(AuthFile::read_from(&dir.join("none")).is_none());
        assert!(AuthFile::read_from(Path::new("/dev/null")).is_none());
        // Would block forever if it were opened like a file.
        let pipe = dir.join("pipe");
        nix::unistd::mkfifo(&pipe, nix::sys::stat::Mode::S_IRWXU).unwrap();
        assert!(AuthFile::read_from(&pipe).is_none());
        std::fs::remove_dir_all(&dir).unwrap();
        let mut b = [1, 2, 3];
        wipe(&mut b);
        assert_eq!(b, [0; 3]);
    }

    const CHILD: &str = "DISPLAYCAPS_TEST_XCONNECT";

    /// Not a test of its own: [`same_as_libxcb`] starts this binary again with an environment to
    /// connect in, the old way and the new way. Alone it does nothing.
    #[test]
    fn child() {
        if std::env::var_os(CHILD).is_none() {
            return;
        }
        let display = std::env::var("DISPLAY").unwrap();
        let text = |r: Result<(xcb::Connection, i32), ConnError>| {
            r.map_or_else(|e| format!("{e:?}"), |(_, s)| format!("screen {s}"))
        };
        let old = xcb::Connection::connect(Some(&display));
        let old = text(old);
        assert_eq!(text(connect(&display)), old);
    }

    /// One setup request of an X11 client, whole.
    fn request(s: &mut (impl Read + Write)) -> Vec<u8> {
        let mut b = vec![0; 12];
        s.read_exact(&mut b).unwrap();
        let len = |at: usize| usize::from(u16::from_ne_bytes([b[at], b[at + 1]]));
        let more = len(6).next_multiple_of(4) + len(8).next_multiple_of(4);
        b.resize(12 + more, 0);
        s.read_exact(&mut b[12..]).unwrap();
        b
    }

    fn entry(family: u16, parts: [&[u8]; 4]) -> Vec<u8> {
        let mut f = family.to_be_bytes().to_vec();
        for p in parts {
            f.extend((p.len() as u16).to_be_bytes());
            f.extend(p);
        }
        f
    }

    /// Servers that note what a client sends and hang up: what libxcb with libXau sends and what
    /// [`connect`] sends must be the same bytes, and end in the same error.
    #[test]
    fn same_as_libxcb() {
        // `unix` has only a socket file, `tcp` only ports on two loopback addresses. Of the two, only
        // 127.0.0.1 counts as this machine.
        let unix = 20000 + std::process::id() % 20000;
        let tcp = unix + 1;
        let sockets = Path::new("/tmp/.X11-unix");
        std::fs::create_dir_all(sockets).unwrap();
        let socket = sockets.join(format!("X{unix}"));
        let _ = std::fs::remove_file(&socket);
        let on_file = UnixListener::bind(&socket).unwrap();
        on_file.set_nonblocking(true).unwrap();
        let on_port = ["127.0.0.1", "127.0.0.2"].map(|a| {
            let l = TcpListener::bind((a, 6000 + tcp as u16)).unwrap();
            l.set_nonblocking(true).unwrap();
            l
        });
        let dir = std::env::temp_dir().join(format!("displaycaps-xconnect-{unix}"));
        let home = dir.join("home");
        std::fs::create_dir_all(&home).unwrap();
        let file = dir.join("authority");

        // Runs the child and returns the requests the servers got: the old way's, then the new's.
        let run = |display: &str, env: &[(&str, &Path)]| -> Vec<Vec<u8>> {
            let done = AtomicBool::new(false);
            std::thread::scope(|s| {
                let server = s.spawn(|| {
                    let mut got = vec![];
                    loop {
                        let last = done.load(Ordering::SeqCst);
                        if let Ok((mut c, _)) = on_file.accept() {
                            c.set_nonblocking(false).unwrap();
                            got.push(request(&mut c));
                            continue;
                        }
                        for l in &on_port {
                            if let Ok((mut c, _)) = l.accept() {
                                c.set_nonblocking(false).unwrap();
                                got.push(request(&mut c));
                            }
                        }
                        if last {
                            return got;
                        }
                        std::thread::sleep(Duration::from_millis(1));
                    }
                });
                let out = Command::new(std::env::current_exe().unwrap())
                    .args(["--exact", "compositor::xconnect::tests::child"])
                    .env_remove("XAUTHORITY")
                    .env_remove("HOME")
                    .env(CHILD, "1")
                    .env("DISPLAY", display)
                    .envs(env.iter().map(|(k, v)| (k, v.as_os_str())))
                    .output()
                    .unwrap();
                done.store(true, Ordering::SeqCst);
                let got = server.join().unwrap();
                assert!(
                    out.status.success(),
                    "{display}: {}",
                    String::from_utf8_lossy(&out.stdout)
                );
                got
            })
        };
        let same = |what: &str, got: &[Vec<u8>]| {
            assert_eq!(got.len(), 2, "{what}: both ways must reach the server");
            assert!(got[0] == got[1], "{what}: the requests differ");
        };
        let sends = |got: &[Vec<u8>], data: &[u8]| {
            let mut tail = data.to_vec();
            tail.resize(data.len().next_multiple_of(4), 0);
            got[1].len() > 12 && got[1].ends_with(&tail)
        };

        let host = host_name();
        let (n, m) = (unix.to_string(), tcp.to_string());
        let (n, m) = (n.as_bytes(), m.as_bytes());
        let mit = MIT_MAGIC_COOKIE;
        let c1: &[u8] = b"\0\x01\xfe\xff\0abcdefghij\0";
        let c2: &[u8] = b"fedcba9876543210";
        let local = |number: &[u8], data: &[u8]| entry(FAMILY_LOCAL, [&host, number, mit, data]);

        // Each way to name a display; the file knows each server under its own address.
        std::fs::write(
            &file,
            [
                entry(FAMILY_INTERNET, [&[127, 0, 0, 2], m, mit, c2]),
                local(n, c1),
                local(m, c1),
                local(b"0", b"display zero 16b"),
            ]
            .concat(),
        )
        .unwrap();
        let x = [("XAUTHORITY", file.as_path())];
        for (display, cookie) in [
            (format!(":{unix}"), c1),
            (format!(":{unix}.0"), c1),
            (format!("unix/:{unix}"), c1),
            (format!("127.0.0.1:{tcp}"), c1),
            (format!("localhost:{tcp}"), c1),
            (format!("127.0.0.2:{tcp}"), c2),
            (format!("tcp/127.0.0.2:{tcp}.0"), c2),
            // No socket file for this number: libxcb goes on to localhost's port.
            (format!(":{tcp}"), c1),
        ] {
            let got = run(&display, &x);
            same(&display, &got);
            assert!(sends(&got, cookie), "{display}: the wrong cookie");
        }
        // Names libxcb refuses, or that lead nowhere; a path depends on libxcb's version.
        for display in [
            "nonsense",
            ":",
            ":x",
            ":1.x",
            "other/127.0.0.2:0",
            "tcp/:0",
            "192.0.2.1.invalid:0",
            "/nowhere/socket",
            &format!("[::ffff:127.0.0.2]:{tcp}"),
            &socket.to_string_lossy(),
        ] {
            let got = run(display, &x);
            if !got.is_empty() {
                same(display, &got);
            }
        }

        // Where the file is.
        let display = format!(":{unix}");
        std::fs::write(home.join(".Xauthority"), local(n, c2)).unwrap();
        let got = run(&display, &[("HOME", home.as_path())]);
        same("HOME", &got);
        assert!(sends(&got, c2), "HOME: the wrong cookie");
        let got = run(&display, &[("HOME", home.as_path()), x[0]]);
        same("XAUTHORITY before HOME", &got);
        assert!(sends(&got, c1), "XAUTHORITY goes before HOME");
        for (what, env) in [
            ("neither", vec![]),
            (
                "empty XAUTHORITY",
                vec![("HOME", &*home), ("XAUTHORITY", Path::new(""))],
            ),
            ("no such file", vec![("XAUTHORITY", Path::new("/nowhere"))]),
            ("a directory", vec![("XAUTHORITY", &*home)]),
        ] {
            let got = run(&display, &env);
            same(what, &got);
            assert_eq!(got[1].len(), 12, "{what}: nothing to send");
        }

        // What is in the file: wildcards, other hosts and numbers, no data, broken ends, and mixes.
        let pieces = [
            local(n, c1),
            local(n, c2),
            local(b"", b"any number here."),
            local(b"1", c2),
            local(n, b""),
            entry(FAMILY_WILD, [b"", b"", mit, b"wildcard"]),
            entry(FAMILY_WILD, [b"elsewhere", n, mit, &[0xee; 1000]]),
            entry(FAMILY_LOCAL, [b"elsewhere", n, mit, c2]),
            entry(FAMILY_INTERNET, [&host, n, mit, c2]),
            entry(FAMILY_LOCAL, [&host, n, b"SOME-OTHER-PROTOCOL", c2]),
            entry(FAMILY_LOCAL, [&host, n, b"MIT-MAGIC-COOKIE-10", c2]),
            vec![1, 0, 0xff, 0xff, 1, 2, 3],
            local(n, c1)[..20].to_vec(),
            vec![0; 7],
        ];
        let mut seed = 1_u32;
        let mut pick = || {
            seed = seed.wrapping_mul(1_103_515_245).wrapping_add(12345);
            seed as usize >> 16
        };
        for i in 0..160 {
            let chosen: Vec<usize> = match i {
                0..14 => vec![i],
                _ => (0..1 + pick() % 5).map(|_| pick() % pieces.len()).collect(),
            };
            let bytes: Vec<u8> = chosen.iter().flat_map(|c| pieces[*c].clone()).collect();
            std::fs::write(&file, bytes).unwrap();
            same(&format!("pieces {chosen:?}"), &run(&display, &x));
        }

        // The one intended difference: an XDM entry is passed over.
        std::fs::write(
            &file,
            [
                entry(FAMILY_LOCAL, [&host, n, b"XDM-AUTHORIZATION-1", c2]),
                local(n, c1),
            ]
            .concat(),
        )
        .unwrap();
        let got = run(&display, &x);
        assert!(sends(&got, c1), "the MIT entry after an XDM one");

        std::fs::remove_dir_all(&dir).unwrap();
        std::fs::remove_file(&socket).unwrap();
    }
}
