// SPDX-License-Identifier: LGPL-2.1-or-later
//! The watch's change source on Windows (Phase 10.5). One thread owns a hidden top-level window
//! that only listens:
//!
//! - `WM_DISPLAYCHANGE`: Windows broadcasts it when the desktop's resolution or the set of
//!   displays changes;
//! - `WM_DEVICECHANGE` with `DBT_DEVNODES_CHANGED`, `DBT_DEVICEARRIVAL` or
//!   `DBT_DEVICEREMOVECOMPLETE`: a device (a monitor, an adapter) came or went;
//! - `IDXGIFactory1::IsCurrent` turning false, looked at with each wake-up: Microsoft's documented
//!   sign that an output's description changed, which covers switching HDR or Advanced Color
//!   (those don't always come with `WM_DISPLAYCHANGE`).
//!
//! Broadcasts reach only top-level windows, so a message-only window can't be used; the window is
//! never shown, takes no input and changes nothing. Each message becomes a [`Cause`] for the watch,
//! which re-probes the watched scope.
//!
//! [`cause_of`] is plain data and is tested on every OS.
#![cfg_attr(not(windows), allow(dead_code))] // tested everywhere, used on Windows

use crate::watch::Cause;

/// `WM_DISPLAYCHANGE`.
pub(crate) const WM_DISPLAYCHANGE: u32 = 0x007E;
/// `WM_DEVICECHANGE`.
pub(crate) const WM_DEVICECHANGE: u32 = 0x0219;
const DBT_DEVNODES_CHANGED: usize = 0x0007;
const DBT_DEVICEARRIVAL: usize = 0x8000;
const DBT_DEVICEREMOVECOMPLETE: usize = 0x8004;

/// The watch cause of a window message, if it is one the watch reacts to.
pub(crate) fn cause_of(msg: u32, wparam: usize) -> Option<Cause> {
    match (msg, wparam) {
        (WM_DISPLAYCHANGE, _) => Some(Cause::DisplayChange),
        (WM_DEVICECHANGE, DBT_DEVNODES_CHANGED | DBT_DEVICEARRIVAL | DBT_DEVICEREMOVECOMPLETE) => {
            Some(Cause::Hotplug)
        }
        _ => None,
    }
}

#[cfg(windows)]
pub(crate) use imp::start;

#[cfg(windows)]
#[allow(unsafe_code)]
mod imp {
    use std::cell::RefCell;
    use std::sync::Arc;
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::sync::mpsc::{self, Sender};
    use std::thread;
    use std::time::Duration;

    use windows::Win32::Foundation::{HWND, LPARAM, LRESULT, WPARAM};
    use windows::Win32::Graphics::Dxgi::{CreateDXGIFactory1, IDXGIFactory1};
    use windows::Win32::Foundation::{ERROR_CLASS_ALREADY_EXISTS, GetLastError, HMODULE};
    use windows::Win32::System::LibraryLoader::{
        GET_MODULE_HANDLE_EX_FLAG_FROM_ADDRESS, GET_MODULE_HANDLE_EX_FLAG_UNCHANGED_REFCOUNT,
        GetModuleHandleExW,
    };
    use windows::Win32::UI::WindowsAndMessaging::{
        CreateWindowExW, DefWindowProcW, DestroyWindow, DispatchMessageW, MSG, MWMO_INPUTAVAILABLE,
        MsgWaitForMultipleObjectsEx, PM_REMOVE, PeekMessageW, QS_ALLINPUT, RegisterClassW,
        UnregisterClassW, WINDOW_EX_STYLE, WNDCLASSW, WS_EX_NOACTIVATE, WS_EX_TOOLWINDOW,
        WS_OVERLAPPED,
    };
    use windows::core::{PCWSTR, w};

    use super::cause_of;
    use crate::watch::Cause;

    const CLASS: PCWSTR = w!("DisplayCapsWatch");

    thread_local! {
        static TX: RefCell<Option<Sender<Cause>>> = const { RefCell::new(None) };
    }

    extern "system" fn wndproc(hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
        if let Some(c) = cause_of(msg, wp.0) {
            TX.with(|tx| {
                if let Some(tx) = tx.borrow().as_ref() {
                    let _ = tx.send(c);
                }
            });
        }
        // SAFETY: the default handling for every message, as Windows expects.
        unsafe { DefWindowProcW(hwnd, msg, wp, lp) }
    }

    /// The running source: its thread, and its window for tests that post to it.
    pub(crate) struct Source {
        pub handle: thread::JoinHandle<()>,
        /// The hidden window's handle, as an integer.
        #[cfg_attr(not(test), allow(dead_code))]
        pub hwnd: isize,
    }

    /// Starts the window thread. It looks at `stop` at least every `poll`.
    pub(crate) fn start(
        tx: Sender<Cause>,
        stop: Arc<AtomicBool>,
        poll: Duration,
    ) -> Option<Source> {
        let (ready_tx, ready_rx) = mpsc::channel();
        let handle = thread::Builder::new()
            .name("displaycaps-display-events".into())
            .spawn(move || {
                // The class belongs to the module this code is in (the library, not the exe), so
                // two copies in one process (displaycaps.dll beside another library that bundles
                // it) each register their own class and run their own `wndproc`.
                let mut module = HMODULE::default();
                // SAFETY: looks up the module that holds `wndproc`; no reference is taken.
                if unsafe {
                    GetModuleHandleExW(
                        GET_MODULE_HANDLE_EX_FLAG_FROM_ADDRESS
                            | GET_MODULE_HANDLE_EX_FLAG_UNCHANGED_REFCOUNT,
                        PCWSTR(wndproc as *const () as *const u16),
                        &mut module,
                    )
                }
                .is_err()
                {
                    let _ = ready_tx.send(None);
                    return;
                }
                let class = WNDCLASSW {
                    lpfnWndProc: Some(wndproc),
                    hInstance: module.into(),
                    lpszClassName: CLASS,
                    ..WNDCLASSW::default()
                };
                // SAFETY: a valid class description. Another watch of this copy may have
                // registered it already, which is fine: the class is the same.
                if unsafe { RegisterClassW(&class) } == 0
                    && unsafe { GetLastError() } != ERROR_CLASS_ALREADY_EXISTS
                {
                    let _ = ready_tx.send(None);
                    return;
                }
                // SAFETY: a hidden, unowned top-level window of that class; never shown.
                let hwnd = match unsafe {
                    CreateWindowExW(
                        WINDOW_EX_STYLE(WS_EX_TOOLWINDOW.0 | WS_EX_NOACTIVATE.0),
                        CLASS,
                        PCWSTR::null(),
                        WS_OVERLAPPED,
                        0,
                        0,
                        0,
                        0,
                        None,
                        None,
                        Some(module.into()),
                        None,
                    )
                } {
                    Ok(h) => h,
                    Err(_) => {
                        let _ = ready_tx.send(None);
                        return;
                    }
                };
                TX.with(|t| *t.borrow_mut() = Some(tx));
                // SAFETY: a factory object only; no device.
                let mut factory: Option<IDXGIFactory1> = unsafe { CreateDXGIFactory1() }.ok();
                let _ = ready_tx.send(Some(hwnd.0 as isize));
                let ms = u32::try_from(poll.as_millis()).unwrap_or(u32::MAX);
                while !stop.load(Ordering::SeqCst) {
                    // SAFETY: waits for messages to this thread, or the timeout.
                    unsafe {
                        MsgWaitForMultipleObjectsEx(None, ms, QS_ALLINPUT, MWMO_INPUTAVAILABLE)
                    };
                    let mut msg = MSG::default();
                    // SAFETY: drains this thread's queue; sent messages reach `wndproc` here.
                    while unsafe { PeekMessageW(&mut msg, None, 0, 0, PM_REMOVE) }.as_bool() {
                        // SAFETY: a message just taken from the queue.
                        unsafe { DispatchMessageW(&msg) };
                    }
                    // A factory that couldn't be made is tried again on a later wake-up.
                    if factory.is_none() {
                        // SAFETY: a factory object only; no device.
                        factory = unsafe { CreateDXGIFactory1() }.ok();
                    }
                    // SAFETY: a valid factory; asking changes nothing.
                    if let Some(f) = &factory
                        && !unsafe { f.IsCurrent() }.as_bool()
                    {
                        TX.with(|tx| {
                            if let Some(tx) = tx.borrow().as_ref() {
                                let _ = tx.send(Cause::DisplayChange);
                            }
                        });
                        // SAFETY: as above.
                        factory = unsafe { CreateDXGIFactory1() }.ok();
                    }
                }
                TX.with(|t| *t.borrow_mut() = None);
                // SAFETY: the window and class this thread created.
                unsafe {
                    let _ = DestroyWindow(hwnd);
                    let _ = UnregisterClassW(CLASS, Some(module.into()));
                }
            })
            .ok()?;
        match ready_rx.recv() {
            Ok(Some(hwnd)) => Some(Source { handle, hwnd }),
            _ => {
                let _ = handle.join();
                None
            }
        }
    }

    #[cfg(test)]
    mod tests {
        use super::*;
        use windows::Win32::UI::WindowsAndMessaging::PostMessageW;

        /// A synthetic `WM_DISPLAYCHANGE` and device change, posted to the source's own window
        /// (nothing is broadcast), arrive as causes; the source stops when asked.
        #[test]
        fn posted_messages_become_causes_and_the_source_stops() {
            let (tx, rx) = mpsc::channel();
            let stop = Arc::new(AtomicBool::new(false));
            let s = start(tx, stop.clone(), Duration::from_millis(50)).expect("window");
            let hwnd = HWND(s.hwnd as *mut _);
            // SAFETY: posts to the window this test created.
            unsafe {
                PostMessageW(
                    Some(hwnd),
                    super::super::WM_DISPLAYCHANGE,
                    WPARAM(32),
                    LPARAM(0),
                )
                .unwrap();
                PostMessageW(
                    Some(hwnd),
                    super::super::WM_DEVICECHANGE,
                    WPARAM(7),
                    LPARAM(0),
                )
                .unwrap();
            }
            let wait = Duration::from_secs(5);
            assert_eq!(rx.recv_timeout(wait), Ok(Cause::DisplayChange));
            assert_eq!(rx.recv_timeout(wait), Ok(Cause::Hotplug));
            stop.store(true, Ordering::SeqCst);
            s.handle.join().unwrap();
        }

        /// Two sources at once (two watches in one process) share the class and each gets the
        /// messages posted to its own window.
        #[test]
        fn two_sources_at_once_each_get_their_messages() {
            let stop = Arc::new(AtomicBool::new(false));
            let (tx1, rx1) = mpsc::channel();
            let (tx2, rx2) = mpsc::channel();
            let a = start(tx1, stop.clone(), Duration::from_millis(50)).expect("first window");
            let b = start(tx2, stop.clone(), Duration::from_millis(50)).expect("second window");
            for (s, w) in [(&a, 32usize), (&b, 7)] {
                let msg = if w == 32 {
                    super::super::WM_DISPLAYCHANGE
                } else {
                    super::super::WM_DEVICECHANGE
                };
                // SAFETY: posts to a window this test created.
                unsafe { PostMessageW(Some(HWND(s.hwnd as *mut _)), msg, WPARAM(w), LPARAM(0)) }
                    .unwrap();
            }
            let wait = Duration::from_secs(5);
            assert_eq!(rx1.recv_timeout(wait), Ok(Cause::DisplayChange));
            assert_eq!(rx2.recv_timeout(wait), Ok(Cause::Hotplug));
            stop.store(true, Ordering::SeqCst);
            a.handle.join().unwrap();
            b.handle.join().unwrap();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn display_and_device_changes_map_to_causes() {
        assert_eq!(cause_of(WM_DISPLAYCHANGE, 32), Some(Cause::DisplayChange));
        for w in [0x0007, 0x8000, 0x8004] {
            assert_eq!(cause_of(WM_DEVICECHANGE, w), Some(Cause::Hotplug));
        }
        // Query and other device events, and unrelated messages, are ignored.
        assert_eq!(cause_of(WM_DEVICECHANGE, 0x8001), None);
        assert_eq!(cause_of(0x0001, 0), None);
    }
}
