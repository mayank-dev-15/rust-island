//! Quick Utilities, File Shelf open/reveal, Scratchpad persistence,
//! cursor color eyedropper, and native Windows `OcrEngine` capture helper.

use std::fs;
use std::path::Path;
use std::thread;

use windows::Graphics::Imaging::{BitmapAlphaMode, BitmapPixelFormat, SoftwareBitmap};
use windows::Media::Ocr::OcrEngine;
use windows::Storage::Streams::DataWriter;
use windows::Win32::Foundation::{HWND, POINT};
use windows::Win32::Graphics::Gdi::{
    BI_RGB, BITMAPINFO, BITMAPINFOHEADER, BitBlt, CreateCompatibleBitmap, CreateCompatibleDC,
    DIB_RGB_COLORS, DeleteDC, DeleteObject, GetDC, GetDIBits, GetPixel, ReleaseDC, SRCCOPY,
    SelectObject,
};
use windows::Win32::System::Shutdown::LockWorkStation;
use windows::Win32::UI::Shell::ShellExecuteW;
use windows::Win32::UI::WindowsAndMessaging::{
    GetCursorPos, GetSystemMetrics, SM_CXSCREEN, SM_CYSCREEN, SW_SHOWNORMAL,
};
use windows::core::PCWSTR;

use crate::config;
use crate::model::AppEvent;
use crate::sensors::{EventSink, clipboard};

#[link(name = "powrprof")]
unsafe extern "system" {
    fn SetSuspendState(b_hibernate: u8, b_force: u8, b_wakeup_events_disabled: u8) -> u8;
}

/// Formats a Win32 `COLORREF` (`0x00BBGGRR`) as `#RRGGBB`.
#[inline]
pub fn colorref_to_hex(colorref: u32) -> String {
    let r = (colorref & 0xFF) as u8;
    let g = ((colorref >> 8) & 0xFF) as u8;
    let b = ((colorref >> 16) & 0xFF) as u8;
    format!("#{r:02X}{g:02X}{b:02X}")
}

/// Locks the Windows workstation immediately.
pub fn lock_workstation() -> bool {
    // SAFETY: No pointers or preconditions.
    unsafe { LockWorkStation() }.is_ok()
}

/// Suspends (sleeps) Windows best-effort via `powrprof.dll!SetSuspendState`.
pub fn sleep_system() -> bool {
    // SAFETY: `b_hibernate = 0` requests Sleep; `b_force = 0` respects app locks.
    unsafe { SetSuspendState(0, 0, 0) != 0 }
}

fn to_wide_null(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(std::iter::once(0)).collect()
}

/// Opens a file or folder with its default Windows handler.
pub fn open_shelf_item(path: &str) -> bool {
    if path.trim().is_empty() {
        return false;
    }
    let open_w = to_wide_null("open");
    let path_w = to_wide_null(path.trim());
    // SAFETY: Valid null-terminated UTF-16 strings passed to `ShellExecuteW`.
    let res = unsafe {
        ShellExecuteW(
            None,
            PCWSTR(open_w.as_ptr()),
            PCWSTR(path_w.as_ptr()),
            PCWSTR::null(),
            PCWSTR::null(),
            SW_SHOWNORMAL,
        )
    };
    (res.0 as isize) > 32
}

/// Opens Windows Explorer with the specified shelf item selected.
pub fn reveal_shelf_item(path: &str) -> bool {
    let trimmed = path.trim();
    if trimmed.is_empty() {
        return false;
    }
    let open_w = to_wide_null("open");
    let exe_w = to_wide_null("explorer.exe");
    let arg = format!("/select,\"{trimmed}\"");
    let arg_w = to_wide_null(&arg);
    // SAFETY: Valid null-terminated UTF-16 strings.
    let res = unsafe {
        ShellExecuteW(
            None,
            PCWSTR(open_w.as_ptr()),
            PCWSTR(exe_w.as_ptr()),
            PCWSTR(arg_w.as_ptr()),
            PCWSTR::null(),
            SW_SHOWNORMAL,
        )
    };
    (res.0 as isize) > 32
}

/// Atomically persists the quick scratchpad text to `config::scratchpad_path()`.
pub fn save_scratchpad_text(text: &str) -> Result<(), String> {
    let path = config::scratchpad_path();
    save_text_atomic(&path, text)
}

fn save_text_atomic(path: &Path, text: &str) -> Result<(), String> {
    if let Some(parent) = path.parent()
        && !parent.as_os_str().is_empty()
    {
        fs::create_dir_all(parent).map_err(|e| format!("create dir failed: {e}"))?;
    }
    let tmp = path.with_extension("txt.tmp");
    fs::write(&tmp, text).map_err(|e| format!("write tmp failed: {e}"))?;
    if path.exists() {
        let _ = fs::remove_file(path);
    }
    fs::rename(&tmp, path).map_err(|e| format!("commit failed: {e}"))?;
    Ok(())
}

/// Samples the screen pixel under the current cursor, returning `#RRGGBB`.
pub fn pick_cursor_color_hex() -> Option<String> {
    let mut pt = POINT::default();
    // SAFETY: Valid out-pointer.
    unsafe { GetCursorPos(&mut pt) }.ok()?;
    // SAFETY: `GetDC(None)` acquires the primary screen DC, released unconditionally below.
    let hdc = unsafe { GetDC(None) };
    if hdc.0.is_null() {
        return None;
    }
    let colorref = unsafe { GetPixel(hdc, pt.x, pt.y) }.0;
    unsafe {
        let _ = ReleaseDC(None, hdc);
    }
    // `CLR_INVALID` is `0xFFFFFFFF`.
    if colorref == u32::MAX {
        return None;
    }
    Some(colorref_to_hex(colorref))
}

/// Captures a screen region around the cursor (or full primary screen) and runs
/// Windows built-in `OcrEngine` off-thread, copying recognized text to clipboard
/// and emitting `AppEvent::OcrResult(text)`.
pub fn start_screen_ocr(sink: EventSink, owner_hwnd: Option<HWND>) {
    let owner_raw = owner_hwnd.map(|h| h.0 as isize).unwrap_or(0);
    let _ = thread::Builder::new()
        .name("ri-ocr".into())
        .spawn(move || {
            let text = capture_and_ocr_region().unwrap_or_default();
            if !text.is_empty() {
                let owner = (owner_raw != 0).then_some(HWND(owner_raw as *mut std::ffi::c_void));
                let _ = clipboard::write_clipboard_text(&text, owner);
            }
            sink.emit(AppEvent::OcrResult(text));
        });
}

fn capture_and_ocr_region() -> Option<String> {
    // SAFETY: Query screen size and capture a clean top-down BGRA DIB of the primary screen.
    let (w, h, bgra) = unsafe {
        let screen_w = GetSystemMetrics(SM_CXSCREEN).max(1);
        let screen_h = GetSystemMetrics(SM_CYSCREEN).max(1);
        let hdc_screen = GetDC(None);
        if hdc_screen.0.is_null() {
            return None;
        }
        let hdc_mem = CreateCompatibleDC(Some(hdc_screen));
        if hdc_mem.0.is_null() {
            let _ = ReleaseDC(None, hdc_screen);
            return None;
        }
        let hbmp = CreateCompatibleBitmap(hdc_screen, screen_w, screen_h);
        if hbmp.0.is_null() {
            let _ = DeleteDC(hdc_mem);
            let _ = ReleaseDC(None, hdc_screen);
            return None;
        }
        let old = SelectObject(hdc_mem, hbmp.into());
        let ok = BitBlt(hdc_mem, 0, 0, screen_w, screen_h, Some(hdc_screen), 0, 0, SRCCOPY).is_ok();
        let mut pixels = vec![0u8; (screen_w as usize).saturating_mul(screen_h as usize).saturating_mul(4)];
        let copied = if ok {
            let mut bmi = BITMAPINFO {
                bmiHeader: BITMAPINFOHEADER {
                    biSize: std::mem::size_of::<BITMAPINFOHEADER>() as u32,
                    biWidth: screen_w,
                    // Negative height produces top-down BGRA rows matching `SoftwareBitmap`.
                    biHeight: -screen_h,
                    biPlanes: 1,
                    biBitCount: 32,
                    biCompression: BI_RGB.0,
                    ..Default::default()
                },
                ..Default::default()
            };
            GetDIBits(
                hdc_mem,
                hbmp,
                0,
                screen_h as u32,
                Some(pixels.as_mut_ptr().cast()),
                &mut bmi,
                DIB_RGB_COLORS,
            ) > 0
        } else {
            false
        };
        let _ = SelectObject(hdc_mem, old);
        let _ = DeleteObject(hbmp.into());
        let _ = DeleteDC(hdc_mem);
        let _ = ReleaseDC(None, hdc_screen);
        if !copied {
            return None;
        }
        (screen_w, screen_h, pixels)
    };

    let engine = OcrEngine::TryCreateFromUserProfileLanguages().ok()?;
    let bitmap = SoftwareBitmap::Create(BitmapPixelFormat::Bgra8, w, h).ok()?;
    let writer = DataWriter::new().ok()?;
    writer.WriteBytes(&bgra).ok()?;
    let buf = writer.DetachBuffer().ok()?;
    let bitmap_alpha = SoftwareBitmap::ConvertWithAlpha(
        &bitmap,
        BitmapPixelFormat::Bgra8,
        BitmapAlphaMode::Ignore,
    )
    .unwrap_or(bitmap);
    bitmap_alpha.CopyFromBuffer(&buf).ok()?;
    let result = engine.RecognizeAsync(&bitmap_alpha).ok()?.join().ok()?;
    let text = result.Text().ok()?.to_string_lossy();
    let trimmed = text.trim().to_string();
    (!trimmed.is_empty()).then_some(trimmed)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn colorref_formats_to_rgb_hex() {
        // COLORREF is 0x00BBGGRR: R=0xE0, G=0x72, B=0x3E -> #E0723E.
        assert_eq!(colorref_to_hex(0x003E_72E0), "#E0723E");
        assert_eq!(colorref_to_hex(0x0000_0000), "#000000");
        assert_eq!(colorref_to_hex(0x00FF_FFFF), "#FFFFFF");
    }
}
