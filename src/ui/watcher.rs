//! Event-driven TOML configuration file watcher.
//!
//! Blocks on Win32 `FindFirstChangeNotificationW` + a manual-reset stop event
//! via `WaitForMultipleObjects` — **zero idle CPU / zero polling**.
//! Debounces rapid editor saves and ignores malformed mid-write files safely.

use std::fs;
use std::path::{Path, PathBuf};
use std::thread::{self, JoinHandle};

use windows::Win32::Foundation::{CloseHandle, HANDLE, WAIT_OBJECT_0, WAIT_TIMEOUT};
use windows::Win32::Storage::FileSystem::{
    FILE_NOTIFY_CHANGE_FILE_NAME, FILE_NOTIFY_CHANGE_LAST_WRITE, FILE_NOTIFY_CHANGE_SIZE,
    FindCloseChangeNotification, FindFirstChangeNotificationW, FindNextChangeNotification,
};
use windows::Win32::System::Threading::{
    CreateEventW, SetEvent, WaitForMultipleObjects, WaitForSingleObject,
};
use windows::core::PCWSTR;

use crate::config;
use crate::model::AppEvent;
use crate::sensors::EventSink;
use crate::ui::helpers::to_wide;

const DEBOUNCE_MS: u32 = 160;

/// Small `Send` wrapper for Win32 event handle.
struct SendHandle(HANDLE);
// SAFETY: Win32 event handles created with CreateEventW are safe to signal/wait across threads.
unsafe impl Send for SendHandle {}

/// Event-driven watcher for `config.toml`.
pub struct ConfigWatcher {
    path: PathBuf,
    stop_event: Option<SendHandle>,
    worker: Option<JoinHandle<()>>,
    stopped: bool,
}

impl ConfigWatcher {
    /// Starts watching the parent directory of `path`.
    /// Creates the parent directory if it does not yet exist.
    pub fn start(path: PathBuf, sink: EventSink) -> Result<Self, String> {
        let dir = resolve_watch_dir(&path)?;
        if !dir.exists() {
            let _ = fs::create_dir_all(&dir);
        }

        // Snapshot current file bytes so unrelated directory touches or our own
        // identical writes do not trigger redundant config reloads.
        let initial_bytes = fs::read(&path).ok();

        // SAFETY: Create a manual-reset, initially non-signaled event for instant shutdown.
        let stop_event = unsafe { CreateEventW(None, true, false, None) }
            .map_err(|e| format!("CreateEventW failed: {e}"))?;

        let watch_path = path.clone();
        let watch_dir = dir.clone();
        let thread_stop = SendHandle(stop_event);

        let worker = thread::Builder::new()
            .name("rust-island-cfg-watch".to_string())
            .spawn(move || {
                watcher_loop(watch_dir, watch_path, thread_stop, sink, initial_bytes);
            })
            .map_err(|e| {
                // SAFETY: Clean up event handle if spawning thread failed.
                unsafe {
                    let _ = CloseHandle(stop_event);
                }
                format!("failed to spawn config watcher thread: {e}")
            })?;

        Ok(Self {
            path,
            stop_event: Some(SendHandle(stop_event)),
            worker: Some(worker),
            stopped: false,
        })
    }

    /// Returns the watched config file path.
    pub fn path(&self) -> &Path {
        &self.path
    }

    /// Signals the watcher thread to stop immediately and joins it.
    pub fn stop(&mut self) {
        if self.stopped {
            return;
        }
        self.stopped = true;
        if let Some(ev) = &self.stop_event {
            // SAFETY: Valid manual-reset event owned by `self`.
            unsafe {
                let _ = SetEvent(ev.0);
            }
        }
        if let Some(handle) = self.worker.take() {
            let _ = handle.join();
        }
        if let Some(ev) = self.stop_event.take() {
            // SAFETY: Worker has joined and no longer touches the event handle.
            unsafe {
                let _ = CloseHandle(ev.0);
            }
        }
    }
}

impl Drop for ConfigWatcher {
    fn drop(&mut self) {
        self.stop();
    }
}

/// Resolves the directory to monitor for a given config file path.
pub fn resolve_watch_dir(config_file: &Path) -> Result<PathBuf, String> {
    match config_file.parent() {
        Some(p) if !p.as_os_str().is_empty() => Ok(p.to_path_buf()),
        _ => std::env::current_dir()
            .map_err(|e| format!("failed to resolve current directory: {e}")),
    }
}

/// Returns `true` when `new_bytes` differs from `last_bytes` and should be parsed.
pub fn should_reload_bytes(last_bytes: Option<&[u8]>, new_bytes: &[u8]) -> bool {
    if new_bytes.trim_ascii().is_empty() {
        return false;
    }
    match last_bytes {
        Some(prev) => prev != new_bytes,
        None => true,
    }
}

fn watcher_loop(
    dir: PathBuf,
    file_path: PathBuf,
    stop_event: SendHandle,
    sink: EventSink,
    mut last_bytes: Option<Vec<u8>>,
) {
    let wide_dir = to_wide(&dir.to_string_lossy());
    let filter =
        FILE_NOTIFY_CHANGE_FILE_NAME | FILE_NOTIFY_CHANGE_LAST_WRITE | FILE_NOTIFY_CHANGE_SIZE;

    // SAFETY: Standard Win32 directory change notification handle.
    let change_handle = unsafe {
        match FindFirstChangeNotificationW(PCWSTR(wide_dir.as_ptr()), false, filter) {
            Ok(h) => h,
            Err(e) => {
                eprintln!(
                    "[rust-island] config watcher disabled ({}): {e}",
                    dir.display()
                );
                return;
            }
        }
    };

    let handles = [stop_event.0, change_handle];

    loop {
        // Zero-CPU wait until shutdown event or directory change.
        // SAFETY: Both handles remain valid for the duration of the loop.
        let wait = unsafe { WaitForMultipleObjects(&handles, false, u32::MAX) };

        if wait == WAIT_OBJECT_0 {
            break;
        }
        if wait.0 == WAIT_OBJECT_0.0 + 1 {
            // Re-arm immediately before reading so back-to-back writes are not missed.
            // SAFETY: Valid notification handle.
            let rearmed = unsafe { FindNextChangeNotification(change_handle) };

            // Debounce rapid editor write/rename bursts while remaining stop-interruptible.
            // SAFETY: Valid stop event handle.
            let debounce = unsafe { WaitForSingleObject(stop_event.0, DEBOUNCE_MS) };
            if debounce == WAIT_OBJECT_0 {
                break;
            }
            if debounce == WAIT_TIMEOUT {
                try_reload_config(&file_path, &mut last_bytes, &sink);
            }

            if rearmed.is_err() {
                break;
            }
        } else {
            // Unexpected wait failure — exit cleanly instead of busy-looping.
            break;
        }
    }

    // SAFETY: Release notification handle before worker returns.
    unsafe {
        let _ = FindCloseChangeNotification(change_handle);
    }
}

fn try_reload_config(file_path: &Path, last_bytes: &mut Option<Vec<u8>>, sink: &EventSink) {
    let Ok(bytes) = fs::read(file_path) else {
        // File might be momentarily replaced/locked during atomic editor save.
        return;
    };
    if !should_reload_bytes(last_bytes.as_deref(), &bytes) {
        return;
    }

    match config::load_from_path(file_path) {
        Ok(cfg) => {
            *last_bytes = Some(bytes);
            sink.emit(AppEvent::ConfigReloaded(Box::new(cfg)));
        }
        Err(err) => {
            // Preserve the user's file and keep running with the last valid config.
            eprintln!("[rust-island] ignoring invalid config reload: {err}");
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn resolve_watch_dir_handles_relative_and_nested() {
        assert_eq!(
            resolve_watch_dir(Path::new(r"C:\Users\Me\AppData\Roaming\rust-island\config.toml"))
                .unwrap(),
            PathBuf::from(r"C:\Users\Me\AppData\Roaming\rust-island")
        );
        let rel = resolve_watch_dir(Path::new("config.toml")).unwrap();
        assert!(!rel.as_os_str().is_empty());
    }

    #[test]
    fn should_reload_bytes_deduplicates_and_ignores_empty() {
        assert!(!should_reload_bytes(None, b"   \n\t  "));
        assert!(should_reload_bytes(None, b"schema_version = 1"));
        assert!(!should_reload_bytes(
            Some(b"schema_version = 1"),
            b"schema_version = 1"
        ));
        assert!(should_reload_bytes(
            Some(b"schema_version = 1"),
            b"schema_version = 2"
        ));
    }
}
