// SPDX-License-Identifier: LGPL-2.1-or-later
//! Keeping libxcb's `SIGPIPE` away from the application.
//!
//! libxcb writes to its socket without `MSG_NOSIGNAL`. When the X server hangs up first, the kernel
//! sends the writing thread `SIGPIPE`, and unless the application handles it, that ends the whole
//! process. The application's handler isn't ours to change, so the thread that talks to X11 holds a
//! [`Blocked`] for as long as it does: the write then just fails, and the signal it left is taken
//! away before the thread's mask is put back.
// The calls that set a thread's mask and take a pending signal have no safe wrapper here.
#![allow(unsafe_code)]

use std::marker::PhantomData;
use std::mem::MaybeUninit;

use nix::libc;

/// Blocks `SIGPIPE` in this thread until dropped. Declare it before the connection, so that it's
/// dropped after it.
pub(super) struct Blocked {
    /// The thread's mask as it was.
    mask: libc::sigset_t,
    /// A `SIGPIPE` was already waiting for this thread: it isn't ours to take.
    waiting_before: bool,
    /// A mask belongs to one thread, so this must not move to another.
    _thread: PhantomData<*const ()>,
}

impl Blocked {
    pub(super) fn new() -> Self {
        let mut mask = MaybeUninit::uninit();
        // SAFETY: both sets are valid for the call, which fills `mask`; with a valid `how` it
        // can't fail.
        let mask = unsafe {
            libc::pthread_sigmask(libc::SIG_BLOCK, &only_sigpipe(), mask.as_mut_ptr());
            mask.assume_init()
        };
        Self {
            mask,
            waiting_before: waiting(),
            _thread: PhantomData,
        }
    }
}

impl Drop for Blocked {
    fn drop(&mut self) {
        if !self.waiting_before && waiting() {
            let now = libc::timespec {
                tv_sec: 0,
                tv_nsec: 0,
            };
            // SAFETY: the set and the time are valid; no information about the signal is asked for.
            // The kernel hands out a thread's own signal before one sent to the whole process.
            while unsafe { libc::sigtimedwait(&only_sigpipe(), std::ptr::null_mut(), &now) } == -1
                && nix::errno::Errno::last() == nix::errno::Errno::EINTR
            {}
        }
        // SAFETY: `mask` came from this thread (the type isn't `Send`).
        unsafe {
            libc::pthread_sigmask(libc::SIG_SETMASK, &self.mask, std::ptr::null_mut());
        }
    }
}

fn only_sigpipe() -> libc::sigset_t {
    let mut set = MaybeUninit::uninit();
    // SAFETY: `sigemptyset` initialises the set, and `SIGPIPE` is a valid signal.
    unsafe {
        libc::sigemptyset(set.as_mut_ptr());
        libc::sigaddset(set.as_mut_ptr(), libc::SIGPIPE);
        set.assume_init()
    }
}

/// Whether a `SIGPIPE` waits for this thread alone, as one from its own write does. `sigpending`
/// also counts signals sent to the whole process, which are the application's; it is asked only
/// without `/proc`.
fn waiting() -> bool {
    let status = std::fs::read_to_string("/proc/thread-self/status").unwrap_or_default();
    let own = status
        .lines()
        .find_map(|l| l.strip_prefix("SigPnd:"))
        .and_then(|v| u64::from_str_radix(v.trim(), 16).ok());
    if let Some(bits) = own {
        return bits & (1 << (libc::SIGPIPE - 1)) != 0;
    }
    let mut set = MaybeUninit::uninit();
    // SAFETY: `sigpending` fills the set when it returns 0.
    unsafe {
        libc::sigpending(set.as_mut_ptr()) == 0
            && libc::sigismember(&set.assume_init(), libc::SIGPIPE) == 1
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::fd::AsRawFd;

    /// Writes to a socket nobody reads, as libxcb does. The test harness ignores `SIGPIPE`, but
    /// the kernel keeps an ignored signal waiting while it's blocked.
    fn broken_write() {
        let (a, b) = std::os::unix::net::UnixStream::pair().unwrap();
        drop(b);
        // SAFETY: a valid descriptor and one readable byte.
        let n = unsafe { libc::write(a.as_raw_fd(), [0_u8].as_ptr().cast(), 1) };
        assert_eq!(
            (n, nix::errno::Errno::last()),
            (-1, nix::errno::Errno::EPIPE)
        );
    }

    fn is_blocked() -> bool {
        let mut set = MaybeUninit::uninit();
        // SAFETY: a null set only reads the mask into `set`.
        unsafe {
            libc::pthread_sigmask(libc::SIG_BLOCK, std::ptr::null(), set.as_mut_ptr());
            libc::sigismember(&set.assume_init(), libc::SIGPIPE) == 1
        }
    }

    /// Runs on a thread of its own, whose mask and signals end with it.
    fn alone(f: fn()) {
        std::thread::spawn(f).join().unwrap();
    }

    #[test]
    fn mask_is_restored() {
        alone(|| {
            assert!(!is_blocked());
            let g = Blocked::new();
            assert!(is_blocked());
            broken_write();
            assert!(waiting());
            drop(g);
            assert!(!is_blocked() && !waiting());
            // On a panic too.
            let r = std::panic::catch_unwind(|| {
                let _g = Blocked::new();
                broken_write();
                panic!("expected by the test");
            });
            assert!(r.is_err() && !is_blocked() && !waiting());
        });
    }

    #[test]
    fn a_thread_that_blocks_it_itself() {
        alone(|| {
            let _outer = Blocked::new();
            drop(Blocked::new());
            assert!(is_blocked(), "still the caller's choice");
            // Ours is taken away.
            {
                let _g = Blocked::new();
                broken_write();
            }
            assert!(is_blocked() && !waiting());
            // One that was waiting before stays, also when ours joins it.
            broken_write();
            {
                let _g = Blocked::new();
                broken_write();
            }
            assert!(waiting());
        });
    }
}
