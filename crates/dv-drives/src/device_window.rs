//! The Windows half of [`crate::watch_events`]: a hidden window on the watcher thread that turns
//! `WM_DEVICECHANGE` volume notices and a slow safety timer into [`Refresher::refresh`] calls.
//!
//! The window is a never-shown top-level tool window rather than a message-only one: Windows
//! sends the `DBT_DEVTYP_VOLUME` broadcasts (including the one `DefineDosDevice`, and so `subst`,
//! sends) only to top-level windows; measured: with an `HWND_MESSAGE` parent a `subst` letter was
//! seen only by the 5 s poll. It also registers for `GUID_DEVINTERFACE_VOLUME` notices,
//! which arrive whichever kind of window it is.

use std::cell::RefCell;
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};

use windows_sys::Win32::Foundation::{GetLastError, HWND, LPARAM, LRESULT, WPARAM};
use windows_sys::Win32::System::LibraryLoader::GetModuleHandleW;
use windows_sys::Win32::System::Threading::GetCurrentThreadId;
use windows_sys::Win32::UI::WindowsAndMessaging::{
    CreateWindowExW, DBT_DEVTYP_DEVICEINTERFACE, DEV_BROADCAST_DEVICEINTERFACE_W,
    DEV_BROADCAST_HDR, DEVICE_NOTIFY_WINDOW_HANDLE, DefWindowProcW, DestroyWindow,
    DispatchMessageW, GetMessageW, KillTimer, MSG, PostMessageW, PostQuitMessage,
    PostThreadMessageW, RegisterClassExW, RegisterDeviceNotificationW, SetTimer, UnregisterClassW,
    UnregisterDeviceNotification, WM_APP, WM_CLOSE, WM_DEVICECHANGE, WM_QUIT, WM_TIMER,
    WNDCLASSEXW, WS_EX_NOACTIVATE, WS_EX_TOOLWINDOW, WS_POPUP,
};
use windows_sys::core::GUID;

use crate::{
    Refresher, SAFETY_POLL, SETTLE_SCHEDULE_MS, Via, notice_has_header, parse_device_notice,
};

/// `{53F5630D-B6BF-11D0-94F2-00A0C91EFB8B}` (ioevent.h / winioctl.h).
const GUID_DEVINTERFACE_VOLUME: GUID = GUID::from_u128(0x53f5630d_b6bf_11d0_94f2_00a0c91efb8b);

const TIMER_POLL: usize = 1;
/// Timer id for `SETTLE_SCHEDULE_MS[i]` is `TIMER_SETTLE_BASE + i` (index 0 is posted, not timed).
const TIMER_SETTLE_BASE: usize = 10;
/// Posted to the window to re-read at once, so the broadcaster is not kept waiting on the read.
const WM_DV_REFRESH: u32 = WM_APP + 1;

struct Ctx {
    refresher: Refresher,
    stop: Arc<AtomicBool>,
}

thread_local! {
    static CTX: RefCell<Option<Ctx>> = const { RefCell::new(None) };
}

fn wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(std::iter::once(0)).collect()
}

/// Asks the watcher thread `tid` to leave its message loop; a no-op for 0.
pub(crate) fn post_quit(tid: u32) {
    if tid != 0 {
        // SAFETY: plain message post; fails harmlessly if the thread or its queue is gone.
        unsafe { PostThreadMessageW(tid, WM_QUIT, 0, 0) };
    }
}

/// Runs the window and its message loop on the calling thread until `stop`, `WM_QUIT` or a gone
/// receiver. Hands the refresher back with a reason when the window cannot be created, so the
/// caller can poll instead. Publishes the thread id in `tid_out` once the queue exists.
pub(crate) fn run(
    refresher: Refresher,
    stop: Arc<AtomicBool>,
    tid_out: &AtomicU32,
) -> Result<(), (Refresher, String)> {
    // SAFETY: no arguments.
    let tid = unsafe { GetCurrentThreadId() };
    // SAFETY: a null name asks for the handle of the running executable.
    let hinst = unsafe { GetModuleHandleW(std::ptr::null()) };
    // One class per watcher thread, so two watchers (tests) never collide on the name.
    let class = wide(&format!("DriveViewerDeviceWatcher{tid}"));
    let wc = WNDCLASSEXW {
        cbSize: size_of::<WNDCLASSEXW>() as u32,
        style: 0,
        lpfnWndProc: Some(wndproc),
        cbClsExtra: 0,
        cbWndExtra: 0,
        hInstance: hinst,
        hIcon: std::ptr::null_mut(),
        hCursor: std::ptr::null_mut(),
        hbrBackground: std::ptr::null_mut(),
        lpszMenuName: std::ptr::null(),
        lpszClassName: class.as_ptr(),
        hIconSm: std::ptr::null_mut(),
    };
    // SAFETY: wc is fully initialised and `class` outlives the registration (unregistered below).
    if unsafe { RegisterClassExW(&wc) } == 0 {
        // SAFETY: no arguments.
        let err = unsafe { GetLastError() };
        return Err((refresher, format!("RegisterClassExW failed, error {err}")));
    }
    let title = wide("DriveViewer drive watcher");
    // SAFETY: class and title are live NUL-terminated strings; null parent, menu and param.
    // No WS_VISIBLE: the window is never shown.
    let hwnd = unsafe {
        CreateWindowExW(
            WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE,
            class.as_ptr(),
            title.as_ptr(),
            WS_POPUP,
            0,
            0,
            0,
            0,
            std::ptr::null_mut(),
            std::ptr::null_mut(),
            hinst,
            std::ptr::null(),
        )
    };
    if hwnd.is_null() {
        // SAFETY: no arguments.
        let err = unsafe { GetLastError() };
        // SAFETY: the class was registered above with this name and instance.
        unsafe { UnregisterClassW(class.as_ptr(), hinst) };
        return Err((refresher, format!("CreateWindowExW failed, error {err}")));
    }

    let filter = DEV_BROADCAST_DEVICEINTERFACE_W {
        dbcc_size: size_of::<DEV_BROADCAST_DEVICEINTERFACE_W>() as u32,
        dbcc_devicetype: DBT_DEVTYP_DEVICEINTERFACE,
        dbcc_classguid: GUID_DEVINTERFACE_VOLUME,
        ..Default::default()
    };
    // SAFETY: hwnd is our live window and filter a valid DEV_BROADCAST_DEVICEINTERFACE_W.
    let notify = unsafe {
        RegisterDeviceNotificationW(
            hwnd,
            (&filter as *const DEV_BROADCAST_DEVICEINTERFACE_W).cast(),
            DEVICE_NOTIFY_WINDOW_HANDLE,
        )
    };
    if notify.is_null() {
        // The volume broadcasts and the safety poll still work without it.
        // SAFETY: no arguments.
        let err = unsafe { GetLastError() };
        eprintln!("dv: drive watcher could not register volume notices (error {err})");
    }

    CTX.with(|c| {
        *c.borrow_mut() = Some(Ctx {
            refresher,
            stop: stop.clone(),
        })
    });
    // SAFETY: hwnd is our live window; no timer callback, so WM_TIMER is posted.
    unsafe { SetTimer(hwnd, TIMER_POLL, SAFETY_POLL.as_millis() as u32, None) };
    // The queue exists (CreateWindowExW made it), so a posted WM_QUIT now reaches the loop.
    tid_out.store(tid, Ordering::SeqCst);

    if !stop.load(Ordering::SeqCst) {
        // SAFETY: MSG is plain data; all-zero is a valid initial value.
        let mut msg: MSG = unsafe { std::mem::zeroed() };
        loop {
            // SAFETY: msg is a live MSG; null hwnd takes every message for this thread.
            let r = unsafe { GetMessageW(&mut msg, std::ptr::null_mut(), 0, 0) };
            if r <= 0 {
                break;
            }
            // SAFETY: msg came from GetMessageW.
            unsafe { DispatchMessageW(&msg) };
        }
    }

    // SAFETY: every handle below was created on this thread above and is released once.
    unsafe {
        KillTimer(hwnd, TIMER_POLL);
        for i in 1..SETTLE_SCHEDULE_MS.len() {
            KillTimer(hwnd, TIMER_SETTLE_BASE + i);
        }
        if !notify.is_null() {
            UnregisterDeviceNotification(notify);
        }
        DestroyWindow(hwnd);
    }
    CTX.with(|c| c.borrow_mut().take());
    // SAFETY: the window of this class is destroyed; class and instance match the registration.
    unsafe { UnregisterClassW(class.as_ptr(), hinst) };
    Ok(())
}

unsafe extern "system" fn wndproc(hwnd: HWND, msg: u32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    // A panic must not unwind into user32: catch it, log it and end the loop.
    match catch_unwind(AssertUnwindSafe(|| handle(hwnd, msg, wparam, lparam))) {
        Ok(Some(result)) => result,
        // SAFETY: forwarding the unmodified message to the default procedure.
        Ok(None) => unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) },
        Err(_) => {
            eprintln!("dv: drive watcher window procedure panicked; stopping the watcher");
            // SAFETY: called on the window's own thread.
            unsafe { PostQuitMessage(0) };
            0
        }
    }
}

/// `Some(result)` for the messages handled here, `None` to pass on to `DefWindowProcW`.
fn handle(hwnd: HWND, msg: u32, wparam: WPARAM, lparam: LPARAM) -> Option<LRESULT> {
    match msg {
        WM_DEVICECHANGE => {
            if notice_has_header(wparam) && lparam != 0 {
                // SAFETY: for DBT_DEVICEARRIVAL / DBT_DEVICEREMOVECOMPLETE, lParam points at a
                // DEV_BROADCAST_HDR that lives for the duration of the message.
                let devicetype = unsafe { (*(lparam as *const DEV_BROADCAST_HDR)).dbch_devicetype };
                if parse_device_notice(wparam, devicetype).is_some() {
                    schedule_refreshes(hwnd);
                }
            }
            Some(1)
        }
        WM_DV_REFRESH => {
            refresh(Via::DeviceMessage);
            Some(0)
        }
        WM_TIMER => {
            if wparam == TIMER_POLL {
                refresh(Via::Poll);
            } else if (TIMER_SETTLE_BASE + 1..TIMER_SETTLE_BASE + SETTLE_SCHEDULE_MS.len())
                .contains(&wparam)
            {
                // SAFETY: one-shot: the timer was set on this window with this id.
                unsafe { KillTimer(hwnd, wparam) };
                refresh(Via::DeviceMessage);
            }
            Some(0)
        }
        WM_CLOSE => {
            // SAFETY: called on the window's own thread; `run` destroys the window afterwards.
            unsafe { PostQuitMessage(0) };
            Some(0)
        }
        _ => None,
    }
}

/// Re-read at once (posted) and after each later delay in the schedule. Setting a timer id that
/// is already pending restarts it, so a burst of notices yields one read per delay.
fn schedule_refreshes(hwnd: HWND) {
    for (i, &ms) in SETTLE_SCHEDULE_MS.iter().enumerate() {
        if ms == 0 {
            // SAFETY: hwnd is our live window.
            unsafe { PostMessageW(hwnd, WM_DV_REFRESH, 0, 0) };
        } else {
            // SAFETY: hwnd is our live window; no callback, so WM_TIMER is posted.
            unsafe { SetTimer(hwnd, TIMER_SETTLE_BASE + i, ms, None) };
        }
    }
}

fn refresh(via: Via) {
    let keep_going = CTX.with(|c| {
        // A re-entrant call (none is expected) is skipped rather than panicking.
        let Ok(mut guard) = c.try_borrow_mut() else {
            return true;
        };
        let Some(ctx) = guard.as_mut() else {
            return true;
        };
        !ctx.stop.load(Ordering::SeqCst) && ctx.refresher.refresh(via)
    });
    if !keep_going {
        // SAFETY: called on the window's own thread.
        unsafe { PostQuitMessage(0) };
    }
}
