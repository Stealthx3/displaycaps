// SPDX-License-Identifier: LGPL-2.1-or-later
// Copied from AudioCaps main (commit e7a7113) crates/audiocaps-ffi/src/notify.rs; renamed for
// DisplayCaps.
//! The dispatch-mode wake-up: a non-blocking pipe on Unix (`dc_watch_fd` is its read end), an
//! auto-reset event on Windows (`dc_watch_fd` is the event handle cast to `int`; kernel handles are
//! 32-bit-safe, so the cast loses nothing).

use std::ffi::c_int;

#[cfg(unix)]
mod imp {
    use std::ffi::c_int;
    use std::os::fd::{AsRawFd, OwnedFd};

    pub struct Reader(OwnedFd);
    pub struct Writer(OwnedFd);

    pub fn pair() -> Result<(Reader, Writer), String> {
        nix::unistd::pipe2(nix::fcntl::OFlag::O_NONBLOCK | nix::fcntl::OFlag::O_CLOEXEC)
            .map(|(r, w)| (Reader(r), Writer(w)))
            .map_err(|e| format!("pipe: {e}"))
    }

    impl Reader {
        pub fn raw(&self) -> c_int {
            self.0.as_raw_fd()
        }

        pub fn drain(&self) {
            let mut buf = [0u8; 64];
            while matches!(nix::unistd::read(&self.0, &mut buf), Ok(n) if n > 0) {}
        }
    }

    impl Writer {
        pub fn signal(&self) {
            let _ = nix::unistd::write(&self.0, &[1u8]);
        }
    }
}

#[cfg(windows)]
mod imp {
    use std::ffi::c_int;
    use std::sync::Arc;

    use windows::Win32::Foundation::{CloseHandle, HANDLE};
    use windows::Win32::System::Threading::{CreateEventW, ResetEvent, SetEvent};

    struct Event(HANDLE);
    // SAFETY: an event handle may be used from any thread.
    unsafe impl Send for Event {}
    // SAFETY: SetEvent and ResetEvent are thread-safe.
    unsafe impl Sync for Event {}

    impl Drop for Event {
        fn drop(&mut self) {
            // SAFETY: the handle came from CreateEventW and is closed once.
            let _ = unsafe { CloseHandle(self.0) };
        }
    }

    pub struct Reader(Arc<Event>);
    pub struct Writer(Arc<Event>);

    pub fn pair() -> Result<(Reader, Writer), String> {
        // SAFETY: no security attributes, auto-reset, initially unset, unnamed.
        let h = unsafe { CreateEventW(None, false, false, None) }
            .map_err(|e| format!("CreateEventW: {e}"))?;
        let e = Arc::new(Event(h));
        Ok((Reader(e.clone()), Writer(e)))
    }

    impl Reader {
        pub fn raw(&self) -> c_int {
            // Kernel handles fit in 32 bits (sign-extended), by Windows' 32/64-bit interop rule.
            self.0.0.0 as isize as c_int
        }

        pub fn drain(&self) {
            // SAFETY: a valid event handle.
            let _ = unsafe { ResetEvent(self.0.0) };
        }
    }

    impl Writer {
        pub fn signal(&self) {
            // SAFETY: a valid event handle.
            let _ = unsafe { SetEvent(self.0.0) };
        }
    }
}

pub use imp::{Reader, pair};

/// The value `dc_watch_fd` returns.
pub fn raw(r: &Reader) -> c_int {
    r.raw()
}
