//! Lightweight clipboard change listener helper (`WM_CLIPBOARDUPDATE`).
//!
//! Uses `GetClipboardSequenceNumber` to ignore duplicate notifications, retries
//! briefly when the copying app still holds the clipboard open, caps reads to
//! avoid stalling on giant payloads, and never logs clipboard contents.

use std::sync::atomic::{AtomicU64, Ordering};
use std::thread;
use std::time::Duration;

use windows::Win32::Foundation::{GlobalFree, HANDLE, HGLOBAL, HWND};
use windows::Win32::System::DataExchange::{
    CloseClipboard, EmptyClipboard, GetClipboardData, GetClipboardSequenceNumber, OpenClipboard,
    SetClipboardData,
};
use windows::Win32::System::Memory::{GMEM_MOVEABLE, GlobalAlloc, GlobalLock, GlobalUnlock};

use crate::model::{AppEvent, ClipboardEntry};
use crate::sensors::{EventSink, monotonic_ms};

const CF_UNICODETEXT_FMT: u32 = 13;
const MAX_CLIPBOARD_UTF16_UNITS: usize = 32 * 1024;
const PREVIEW_MAX_CHARS: usize = 72;
const OPEN_RETRY_DELAYS_MS: &[u64] = &[2, 5, 10, 15, 20, 25, 30, 40];

/// Result of attempting to read UTF-16 text from the Windows clipboard.
#[derive(Debug, PartialEq, Eq)]
pub enum ClipboardRead {
    Text(String),
    Empty,
    Busy,
}

struct ClipboardGuard;

impl ClipboardGuard {
    /// Opens the clipboard with short bounded retries to survive contention right
    /// after another application (or Windows Clipboard History) emits `WM_CLIPBOARDUPDATE`.
    fn open_with_retry(owner: Option<HWND>) -> Option<Self> {
        // SAFETY: `owner` is either `None` or a valid HWND associated with our host window.
        if unsafe { OpenClipboard(owner) }.is_ok() {
            return Some(Self);
        }
        for &delay_ms in OPEN_RETRY_DELAYS_MS {
            thread::sleep(Duration::from_millis(delay_ms));
            // SAFETY: Same as above.
            if unsafe { OpenClipboard(owner) }.is_ok() {
                return Some(Self);
            }
        }
        None
    }
}

impl Drop for ClipboardGuard {
    fn drop(&mut self) {
        // SAFETY: Only constructed after a successful `OpenClipboard`.
        let _ = unsafe { CloseClipboard() };
    }
}

/// Pure decision helper: should we update `last_seq` after a clipboard read outcome?
/// Never consume the sequence number on `ClipboardRead::Busy` so a retry can recover it.
#[inline]
pub fn should_advance_seq(read: &ClipboardRead) -> bool {
    !matches!(read, ClipboardRead::Busy)
}

/// Formats a compact single-line preview without storing control characters.
pub fn format_clipboard_preview(text: &str, max_chars: usize) -> String {
    let mut out = String::with_capacity(max_chars.min(text.len()));
    let mut last_was_space = true;
    let mut count = 0usize;

    for ch in text.chars() {
        if ch.is_whitespace() || ch.is_control() {
            if !last_was_space && count < max_chars {
                out.push(' ');
                count += 1;
                last_was_space = true;
            }
            continue;
        }
        if count >= max_chars {
            if let Some(last) = out.char_indices().next_back()
                && count == max_chars
                && max_chars > 1
            {
                out.truncate(last.0);
                out.push('…');
            }
            break;
        }
        out.push(ch);
        count += 1;
        last_was_space = false;
    }

    out.trim().to_string()
}

/// Reads UTF-16 text from the Windows clipboard if available (bounded to 64 KiB),
/// distinguishing lock contention (`Busy`) from non-text/empty contents (`Empty`).
pub fn read_clipboard_text_status(owner: Option<HWND>) -> ClipboardRead {
    let Some(_guard) = ClipboardGuard::open_with_retry(owner) else {
        return ClipboardRead::Busy;
    };
    // SAFETY: Clipboard is open and guarded for the lifetime of this function.
    let Ok(handle) = (unsafe { GetClipboardData(CF_UNICODETEXT_FMT) }) else {
        return ClipboardRead::Empty;
    };
    if handle.0.is_null() {
        return ClipboardRead::Empty;
    }
    let hglobal = HGLOBAL(handle.0);
    // SAFETY: `CF_UNICODETEXT` handle is backed by global memory managed by the system.
    let ptr = unsafe { GlobalLock(hglobal) } as *const u16;
    if ptr.is_null() {
        return ClipboardRead::Empty;
    }

    let mut len = 0usize;
    // SAFETY: Scan up to `MAX_CLIPBOARD_UTF16_UNITS` looking for null terminator.
    unsafe {
        while len < MAX_CLIPBOARD_UTF16_UNITS && *ptr.add(len) != 0 {
            len += 1;
        }
        let slice = std::slice::from_raw_parts(ptr, len);
        let text = String::from_utf16_lossy(slice);
        let _ = GlobalUnlock(hglobal);
        if text.trim().is_empty() {
            ClipboardRead::Empty
        } else {
            ClipboardRead::Text(text)
        }
    }
}

/// Writes UTF-16 text to the Windows clipboard safely with retry on contention.
pub fn write_clipboard_text(text: &str, owner: Option<HWND>) -> bool {
    let utf16: Vec<u16> = text.encode_utf16().chain(std::iter::once(0)).collect();
    let byte_len = utf16.len().saturating_mul(std::mem::size_of::<u16>());

    let _guard = match ClipboardGuard::open_with_retry(owner) {
        Some(g) => g,
        None => return false,
    };

    // SAFETY: Clipboard is open.
    if unsafe { EmptyClipboard() }.is_err() {
        return false;
    }

    // SAFETY: Allocates moveable global memory block owned by us until `SetClipboardData` succeeds.
    let hmem = match unsafe { GlobalAlloc(GMEM_MOVEABLE, byte_len) } {
        Ok(h) => h,
        Err(_) => return false,
    };

    // SAFETY: Lock newly allocated block and copy UTF-16 buffer.
    let dst = unsafe { GlobalLock(hmem) } as *mut u16;
    if dst.is_null() {
        unsafe {
            let _ = GlobalFree(Some(hmem));
        }
        return false;
    }
    unsafe {
        std::ptr::copy_nonoverlapping(utf16.as_ptr(), dst, utf16.len());
        let _ = GlobalUnlock(hmem);
    }

    // SAFETY: On success, Windows takes ownership of `hmem`. On failure, we free it.
    let result = unsafe { SetClipboardData(CF_UNICODETEXT_FMT, Some(HANDLE(hmem.0))) };
    if result.is_err() {
        unsafe {
            let _ = GlobalFree(Some(hmem));
        }
        return false;
    }
    true
}

/// Tracks clipboard sequence numbers and emits `AppEvent::ClipboardUpdated`.
pub struct ClipboardMonitor {
    sink: EventSink,
    enabled: bool,
    last_seq: u32,
    owner_hwnd: Option<HWND>,
    next_id: AtomicU64,
}

impl ClipboardMonitor {
    pub fn new(enabled: bool, sink: EventSink) -> Self {
        // SAFETY: Querying clipboard sequence number is lock-free and never opens the clipboard.
        let initial_seq = unsafe { GetClipboardSequenceNumber() };
        Self {
            sink,
            enabled,
            last_seq: initial_seq,
            owner_hwnd: None,
            next_id: AtomicU64::new(1),
        }
    }

    /// Optional owner HWND for `OpenClipboard` (improves `EmptyClipboard`/`SetClipboardData` reliability).
    #[allow(dead_code)]
    pub fn set_owner_hwnd(&mut self, hwnd_raw: isize) {
        self.owner_hwnd = if hwnd_raw != 0 {
            Some(HWND(hwnd_raw as *mut std::ffi::c_void))
        } else {
            None
        };
    }

    pub fn set_enabled(&mut self, enabled: bool) {
        let was_enabled = self.enabled;
        self.enabled = enabled;
        if enabled && !was_enabled {
            // SAFETY: Lock-free sequence read.
            self.last_seq = unsafe { GetClipboardSequenceNumber() };
        }
    }

    /// Called by `window.rs` on `WM_CLIPBOARDUPDATE`.
    pub fn on_clipboard_update(&mut self) {
        if !self.enabled {
            return;
        }
        // SAFETY: Lock-free sequence read. `seq == 0` means unavailable/no access, so don't
        // silently drop a real `WM_CLIPBOARDUPDATE` when `seq == 0`.
        let seq = unsafe { GetClipboardSequenceNumber() };
        if seq != 0 && seq == self.last_seq {
            return;
        }

        let read = read_clipboard_text_status(self.owner_hwnd);
        if should_advance_seq(&read) && seq != 0 {
            self.last_seq = seq;
        }

        let ClipboardRead::Text(full_text) = read else {
            return;
        };
        let preview = format_clipboard_preview(&full_text, PREVIEW_MAX_CHARS);
        if preview.is_empty() {
            return;
        }

        let id = self.next_id.fetch_add(1, Ordering::Relaxed);
        self.sink.emit(AppEvent::ClipboardUpdated(ClipboardEntry {
            id,
            preview,
            full_text,
            copied_ms: monotonic_ms(),
            pinned: false,
        }));
    }

    /// Copies text to clipboard and updates `last_seq` to prevent echoing our own copy.
    pub fn copy_text(&mut self, text: &str) -> bool {
        let ok = write_clipboard_text(text, self.owner_hwnd);
        if ok {
            // SAFETY: Lock-free sequence read.
            self.last_seq = unsafe { GetClipboardSequenceNumber() };
        }
        ok
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn preview_collapses_whitespace_and_truncates() {
        assert_eq!(format_clipboard_preview("  hello\r\n\tworld  ", 40), "hello world");
        let long = "abcdefghijklmnopqrstuvwxyz0123456789";
        let prev = format_clipboard_preview(long, 10);
        assert!(prev.ends_with('…'));
        assert!(prev.chars().count() <= 10);
    }

    #[test]
    fn preview_empty_for_whitespace_only() {
        assert_eq!(format_clipboard_preview(" \n\t ", 32), "");
    }

    #[test]
    fn busy_clipboard_does_not_advance_sequence_number() {
        assert!(!should_advance_seq(&ClipboardRead::Busy));
        assert!(should_advance_seq(&ClipboardRead::Empty));
        assert!(should_advance_seq(&ClipboardRead::Text("hi".into())));
    }
}
