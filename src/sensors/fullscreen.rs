//! Event-driven fullscreen application detection.
//!
//! Runs a tiny sleeping WinEvent hook thread (`EVENT_SYSTEM_FOREGROUND`) consuming
//! **0.00% CPU** when idle — no polling timers. Combines `SHQueryUserNotificationState`
//! with foreground window rect vs monitor rect verification (ignoring desktop/shell
//! windows such as `WorkerW`, `Progman`, `Shell_TrayWnd`, and our own process).

use std::ffi::c_void;
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::sync::{Arc, OnceLock};
use std::thread::{self, JoinHandle};

use windows::Win32::Foundation::{HWND, RECT};
use windows::Win32::Graphics::Gdi::{GetMonitorInfoW, MONITOR_DEFAULTTONEAREST, MONITORINFO, MonitorFromWindow};
use windows::Win32::System::Threading::GetCurrentProcessId;
use windows::Win32::UI::Shell::{
    QUNS_BUSY, QUNS_PRESENTATION_MODE, QUNS_RUNNING_D3D_FULL_SCREEN, SHQueryUserNotificationState,
};
use windows::Win32::UI::WindowsAndMessaging::{
    DispatchMessageW, EVENT_SYSTEM_FOREGROUND, GetClassNameW, GetForegroundWindow, GetMessageW,
    GetWindowRect, GetWindowThreadProcessId, IsIconic, IsWindowVisible, MSG, PostThreadMessageW,
    TranslateMessage, WINEVENT_OUTOFCONTEXT, WM_QUIT,
};

use crate::model::AppEvent;
use crate::sensors::EventSink;

type HWineventHook = *mut c_void;
type WinEventProc = Option<
    unsafe extern "system" fn(
        h_win_event_hook: HWineventHook,
        event: u32,
        hwnd: HWND,
        id_object: i32,
        id_child: i32,
        id_event_thread: u32,
        dwms_event_time: u32,
    ),
>;

#[link(name = "user32")]
unsafe extern "system" {
    fn SetWinEventHook(
        event_min: u32,
        event_max: u32,
        hmod_win_event_proc: *mut c_void,
        pfn_win_event_proc: WinEventProc,
        id_process: u32,
        id_thread: u32,
        dw_flags: u32,
    ) -> HWineventHook;
    fn UnhookWinEvent(h_win_event_hook: HWineventHook) -> i32;
}

const WINEVENT_SKIPOWNPROCESS: u32 = 0x0002;

struct HookContext {
    sink: EventSink,
    enabled: AtomicBool,
    last_state: AtomicBool,
}

static ACTIVE_HOOK_CTX: OnceLock<std::sync::Mutex<Option<Arc<HookContext>>>> = OnceLock::new();

fn hook_ctx_slot() -> &'static std::sync::Mutex<Option<Arc<HookContext>>> {
    ACTIVE_HOOK_CTX.get_or_init(|| std::sync::Mutex::new(None))
}

/// Pure shell/desktop window class exclusion check.
pub fn is_shell_window_class(class_name: &str) -> bool {
    matches!(
        class_name,
        "WorkerW"
            | "Progman"
            | "Shell_TrayWnd"
            | "Shell_SecondaryTrayWnd"
            | "MultitaskingViewFrame"
            | "Windows.UI.Core.CoreWindow"
            | "ForegroundStaging"
            | "DV2ControlHost"
    )
}

/// Pure geometry check: does `win` cover `mon` (allowing small border rounding tolerance)?
pub fn covers_monitor_rect(win: (i32, i32, i32, i32), mon: (i32, i32, i32, i32), tol: i32) -> bool {
    let (wl, wt, wr, wb) = win;
    let (ml, mt, mr, mb) = mon;
    if wr <= wl || wb <= wt || mr <= ml || mb <= mt {
        return false;
    }
    wl <= ml + tol && wt <= mt + tol && wr >= mr - tol && wb >= mb - tol
}

fn read_window_class(hwnd: HWND) -> String {
    let mut buf = [0u16; 96];
    // SAFETY: Valid HWND and mutable stack buffer.
    let len = unsafe { GetClassNameW(hwnd, &mut buf) };
    if len <= 0 {
        return String::new();
    }
    String::from_utf16_lossy(&buf[..len as usize])
}

fn is_hwnd_fullscreen(hwnd: HWND) -> bool {
    if hwnd.0.is_null() {
        return false;
    }
    // SAFETY: Read-only Win32 queries on a valid/nullable HWND.
    unsafe {
        if !IsWindowVisible(hwnd).as_bool() || IsIconic(hwnd).as_bool() {
            return false;
        }
        let mut pid = 0u32;
        GetWindowThreadProcessId(hwnd, Some(&mut pid));
        if pid == 0 || pid == GetCurrentProcessId() {
            return false;
        }
    }

    let class = read_window_class(hwnd);
    if is_shell_window_class(&class) {
        return false;
    }

    let mut win_rect = RECT::default();
    // SAFETY: Valid out-pointer.
    if unsafe { GetWindowRect(hwnd, &mut win_rect) }.is_err() {
        return false;
    }

    // SAFETY: Valid HWND with `MONITOR_DEFAULTTONEAREST`.
    let hmon = unsafe { MonitorFromWindow(hwnd, MONITOR_DEFAULTTONEAREST) };
    if hmon.0.is_null() {
        return false;
    }
    let mut mi = MONITORINFO {
        cbSize: std::mem::size_of::<MONITORINFO>() as u32,
        ..Default::default()
    };
    // SAFETY: `cbSize` set to struct size.
    if !unsafe { GetMonitorInfoW(hmon, &mut mi) }.as_bool() {
        return false;
    }

    covers_monitor_rect(
        (win_rect.left, win_rect.top, win_rect.right, win_rect.bottom),
        (
            mi.rcMonitor.left,
            mi.rcMonitor.top,
            mi.rcMonitor.right,
            mi.rcMonitor.bottom,
        ),
        2,
    )
}

/// Checks right now whether a fullscreen app/game/video currently occupies the screen.
pub fn check_fullscreen_now() -> bool {
    // First check the foreground window rect vs its monitor rect (fast and excludes shell).
    // SAFETY: Read-only Win32 query.
    let fg = unsafe { GetForegroundWindow() };
    let fg_is_fs = is_hwnd_fullscreen(fg);

    // Combine with `SHQueryUserNotificationState` for exclusive D3D / presentation mode.
    // SAFETY: No pointers passed; safe read-only shell state query.
    if let Ok(state) = unsafe { SHQueryUserNotificationState() } {
        if state == QUNS_RUNNING_D3D_FULL_SCREEN || state == QUNS_PRESENTATION_MODE {
            return true;
        }
        if state == QUNS_BUSY {
            // Avoid false positives when the shell/desktop reports busy.
            return fg_is_fs;
        }
    }

    fg_is_fs
}

unsafe extern "system" fn win_event_proc(
    _hook: HWineventHook,
    event: u32,
    hwnd: HWND,
    _id_object: i32,
    _id_child: i32,
    _id_event_thread: u32,
    _dwms_event_time: u32,
) {
    if event != EVENT_SYSTEM_FOREGROUND {
        return;
    }
    let ctx = match hook_ctx_slot().lock() {
        Ok(g) => g.clone(),
        Err(_) => return,
    };
    let Some(ctx) = ctx else {
        return;
    };
    if !ctx.enabled.load(Ordering::Relaxed) {
        return;
    }

    let is_fs = if !hwnd.0.is_null() {
        is_hwnd_fullscreen(hwnd) || check_fullscreen_now()
    } else {
        check_fullscreen_now()
    };

    let prev = ctx.last_state.swap(is_fs, Ordering::Relaxed);
    if prev != is_fs {
        ctx.sink.emit(AppEvent::FullscreenChanged(is_fs));
    }
}

/// Event-driven foreground hook monitoring fullscreen occlusion with zero idle CPU.
pub struct FullscreenMonitor {
    ctx: Arc<HookContext>,
    thread_id: Arc<AtomicU32>,
    thread: Option<JoinHandle<()>>,
}

impl FullscreenMonitor {
    pub fn start(enabled: bool, sink: EventSink) -> Self {
        let initial_fs = if enabled { check_fullscreen_now() } else { false };
        let ctx = Arc::new(HookContext {
            sink,
            enabled: AtomicBool::new(enabled),
            last_state: AtomicBool::new(initial_fs),
        });
        if let Ok(mut slot) = hook_ctx_slot().lock() {
            *slot = Some(Arc::clone(&ctx));
        }

        let thread_id = Arc::new(AtomicU32::new(0));
        let tid_out = Arc::clone(&thread_id);
        let ready = Arc::new((std::sync::Mutex::new(false), std::sync::Condvar::new()));
        let ready_worker = Arc::clone(&ready);

        let thread = thread::Builder::new()
            .name("ri-fullscreen".into())
            .spawn(move || {
                // SAFETY: `GetCurrentThreadId` returns the OS thread ID for `PostThreadMessageW`.
                let tid = unsafe { windows::Win32::System::Threading::GetCurrentThreadId() };
                tid_out.store(tid, Ordering::Release);

                // Force message queue creation before signaling readiness so `WM_QUIT` cannot be lost.
                let mut msg = MSG::default();
                unsafe {
                    let _ = windows::Win32::UI::WindowsAndMessaging::PeekMessageW(
                        &mut msg,
                        None,
                        0,
                        0,
                        windows::Win32::UI::WindowsAndMessaging::PM_NOREMOVE,
                    );
                }

                // SAFETY: Out-of-context WinEvent hook installed on this dedicated message-loop thread.
                let hook = unsafe {
                    SetWinEventHook(
                        EVENT_SYSTEM_FOREGROUND,
                        EVENT_SYSTEM_FOREGROUND,
                        std::ptr::null_mut(),
                        Some(win_event_proc),
                        0,
                        0,
                        WINEVENT_OUTOFCONTEXT | WINEVENT_SKIPOWNPROCESS,
                    )
                };

                if let Ok(mut done) = ready_worker.0.lock() {
                    *done = true;
                    ready_worker.1.notify_all();
                }

                if hook.is_null() {
                    return;
                }

                // Sleep cleanly inside `GetMessageW` until `WM_QUIT` arrives on shutdown.
                unsafe {
                    while GetMessageW(&mut msg, None, 0, 0).0 > 0 {
                        let _ = TranslateMessage(&msg);
                        DispatchMessageW(&msg);
                    }
                    let _ = UnhookWinEvent(hook);
                }
            })
            .ok();

        if thread.is_some()
            && let Ok(mut guard) = ready.0.lock()
        {
            while !*guard {
                guard = match ready.1.wait_timeout(guard, std::time::Duration::from_millis(100)) {
                    Ok((g, timeout)) => {
                        if timeout.timed_out() {
                            break;
                        }
                        g
                    }
                    Err(_) => break,
                };
            }
        }

        Self {
            ctx,
            thread_id,
            thread,
        }
    }

    pub fn set_enabled(&mut self, enabled: bool) {
        let was_enabled = self.ctx.enabled.swap(enabled, Ordering::Relaxed);
        if !enabled && was_enabled {
            let prev = self.ctx.last_state.swap(false, Ordering::Relaxed);
            if prev {
                self.ctx.sink.emit(AppEvent::FullscreenChanged(false));
            }
        } else if enabled && !was_enabled {
            let fs = check_fullscreen_now();
            let prev = self.ctx.last_state.swap(fs, Ordering::Relaxed);
            if prev != fs {
                self.ctx.sink.emit(AppEvent::FullscreenChanged(fs));
            }
        }
    }

    pub fn is_fullscreen(&self) -> bool {
        self.ctx.last_state.load(Ordering::Relaxed)
    }

    pub fn shutdown(&mut self) {
        self.ctx.enabled.store(false, Ordering::Relaxed);
        let tid = self.thread_id.load(Ordering::Acquire);
        if tid != 0 {
            // SAFETY: Sends `WM_QUIT` to our own dedicated hook thread's message queue.
            unsafe {
                let _ = PostThreadMessageW(
                    tid,
                    WM_QUIT,
                    windows::Win32::Foundation::WPARAM(0),
                    windows::Win32::Foundation::LPARAM(0),
                );
            }
        }
        if let Some(handle) = self.thread.take() {
            let _ = handle.join();
        }
        if let Ok(mut slot) = hook_ctx_slot().lock()
            && slot
                .as_ref()
                .map(|c| Arc::ptr_eq(c, &self.ctx))
                .unwrap_or(false)
        {
            *slot = None;
        }
    }
}

impl Drop for FullscreenMonitor {
    fn drop(&mut self) {
        self.shutdown();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn shell_classes_excluded() {
        assert!(is_shell_window_class("Progman"));
        assert!(is_shell_window_class("WorkerW"));
        assert!(is_shell_window_class("Shell_TrayWnd"));
        assert!(!is_shell_window_class("Chrome_WidgetWin_1"));
        assert!(!is_shell_window_class("UnrealWindow"));
    }

    #[test]
    fn monitor_rect_coverage_with_tolerance() {
        let mon = (0, 0, 1920, 1080);
        assert!(covers_monitor_rect((0, 0, 1920, 1080), mon, 2));
        assert!(covers_monitor_rect((-8, -8, 1928, 1088), mon, 2));
        assert!(covers_monitor_rect((1, 1, 1919, 1079), mon, 2));
        // Maximized window leaves 48px taskbar on bottom -> NOT fullscreen.
        assert!(!covers_monitor_rect((0, 0, 1920, 1032), mon, 2));
        // Empty rect -> NOT fullscreen.
        assert!(!covers_monitor_rect((0, 0, 0, 0), mon, 2));
    }
}
