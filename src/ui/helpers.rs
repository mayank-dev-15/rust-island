//! Shared pure-Rust helpers, dark-theme palette, wide-string utilities,
//! programmatic high-DPI rust-glass tray icon rasterizer, and best-effort
//! Windows 11 dark-mode popup menu opt-in.

use std::ffi::c_void;

use windows::Win32::Foundation::HWND;
use windows::Win32::Graphics::Gdi::{
    BI_RGB, BITMAPINFO, BITMAPINFOHEADER, CreateBitmap, CreateDIBSection, DIB_RGB_COLORS,
    DeleteObject, GdiFlush, HBITMAP, HGDIOBJ,
};
use windows::Win32::System::LibraryLoader::{GetProcAddress, LoadLibraryW};
use windows::Win32::UI::WindowsAndMessaging::{CreateIconIndirect, HICON, ICONINFO};
use windows::core::{PCWSTR, w};

use crate::model::ColorRgba;

// ---------------------------------------------------------------------------
// Rust-Glass Dark Theme Palette (Win32 COLORREF = 0x00BBGGRR)
// ---------------------------------------------------------------------------

pub const fn rgb(r: u8, g: u8, b: u8) -> u32 {
    (r as u32) | ((g as u32) << 8) | ((b as u32) << 16)
}

/// Deep smoked iron-obsidian window background.
pub const CLR_BG: u32 = rgb(20, 18, 17);
/// Elevated card / panel surface.
pub const CLR_SURFACE: u32 = rgb(30, 26, 25);
/// Subtle input / button fill.
pub const CLR_CONTROL: u32 = rgb(40, 35, 33);
/// Control hover fill.
pub const CLR_CONTROL_HOVER: u32 = rgb(54, 46, 43);
/// Control pressed fill.
pub const CLR_CONTROL_PRESSED: u32 = rgb(68, 56, 50);
/// Subtle warm border.
pub const CLR_BORDER: u32 = rgb(72, 60, 54);
/// Oxidized rust-copper accent.
pub const CLR_ACCENT: u32 = rgb(224, 114, 62);
/// Hovered accent.
pub const CLR_ACCENT_HOVER: u32 = rgb(238, 134, 82);
/// Active tab underline / rim glow.
pub const CLR_ACCENT_SOFT: u32 = rgb(92, 48, 30);
/// Primary warm off-white text.
pub const CLR_TEXT: u32 = rgb(246, 239, 234);
/// Secondary muted text.
pub const CLR_TEXT_MUTED: u32 = rgb(176, 158, 148);
/// Subtle status ok (emerald).
pub const CLR_STATUS_OK: u32 = rgb(118, 204, 148);
/// Subtle status warn (amber).
pub const CLR_STATUS_WARN: u32 = rgb(240, 182, 102);

// ---------------------------------------------------------------------------
// Wide string & color parsing/formatting helpers
// ---------------------------------------------------------------------------

/// Encodes a Rust `&str` as a NUL-terminated UTF-16 `Vec<u16>` for Win32 APIs.
pub fn to_wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(std::iter::once(0)).collect()
}

/// Decodes a UTF-16 slice up to the first NUL terminator.
pub fn from_wide(buf: &[u16]) -> String {
    let end = buf.iter().position(|&c| c == 0).unwrap_or(buf.len());
    String::from_utf16_lossy(&buf[..end])
}

/// Parses `#RRGGBB` / `RRGGBB` / `#RGB` / `RGB` / `#RRGGBBAA` into `ColorRgba`.
/// Returns `None` on invalid input.
pub fn parse_hex_color(input: &str) -> Option<ColorRgba> {
    let trimmed = input.trim();
    let hex = trimmed.strip_prefix('#').unwrap_or(trimmed);
    if hex.len() == 3 && hex.bytes().all(|b| b.is_ascii_hexdigit()) {
        let mut expanded = String::with_capacity(6);
        for b in hex.bytes() {
            expanded.push(b as char);
            expanded.push(b as char);
        }
        return ColorRgba::from_hex(&expanded);
    }
    if (hex.len() == 6 || hex.len() == 8) && hex.bytes().all(|b| b.is_ascii_hexdigit()) {
        return ColorRgba::from_hex(hex);
    }
    None
}

/// Formats a `ColorRgba` as canonical uppercase `#RRGGBB`.
pub fn format_hex_rgb(c: ColorRgba) -> String {
    c.to_hex_rgb()
}

/// Converts a Win32 `COLORREF` (`0x00BBGGRR`) to `ColorRgba`.
pub fn colorref_to_rgba(cr: u32) -> ColorRgba {
    let r = (cr & 0xFF) as u8;
    let g = ((cr >> 8) & 0xFF) as u8;
    let b = ((cr >> 16) & 0xFF) as u8;
    ColorRgba::from_rgb_u8(r, g, b)
}

/// Normalizes a hex color string to `#RRGGBB`, falling back to `fallback` if invalid.
pub fn normalize_hex_rgb(input: &str, fallback: &str) -> String {
    parse_hex_color(input)
        .map(format_hex_rgb)
        .unwrap_or_else(|| fallback.to_string())
}

// ---------------------------------------------------------------------------
// Best-effort dark-mode popup menu opt-in (uxtheme ordinals 135 & 136)
// ---------------------------------------------------------------------------

/// Enables native Windows 10 1903+ / Windows 11 dark-mode context menus for this process.
/// Safe no-op if the undocumented ordinals are unavailable.
pub fn enable_dark_menus() {
    type SetPreferredAppModeFn = unsafe extern "system" fn(i32) -> i32;
    type FlushMenuThemesFn = unsafe extern "system" fn();
    const ALLOW_DARK: i32 = 1;

    // SAFETY: Standard LoadLibraryW/GetProcAddress lookup on system uxtheme.dll.
    // Function signatures match Windows 10 1903+ / Windows 11 exports.
    unsafe {
        if let Ok(module) = LoadLibraryW(w!("uxtheme.dll")) {
            let ordinal_135 = PCWSTR(135usize as *const u16);
            let ordinal_136 = PCWSTR(136usize as *const u16);
            if let Some(proc) = GetProcAddress(module, windows::core::PCSTR(ordinal_135.0 as *const u8)) {
                let func: SetPreferredAppModeFn = std::mem::transmute(proc);
                let _ = func(ALLOW_DARK);
            }
            if let Some(proc) = GetProcAddress(module, windows::core::PCSTR(ordinal_136.0 as *const u8)) {
                let func: FlushMenuThemesFn = std::mem::transmute(proc);
                func();
            }
        }
    }
}

// ---------------------------------------------------------------------------
// Programmatic high-DPI rust-glass pill tray icon (pure memory, no .ico asset)
// ---------------------------------------------------------------------------

/// Signed distance to a rounded rectangle centered at `(cx, cy)`.
#[inline]
fn sd_round_box(px: f32, py: f32, cx: f32, cy: f32, half_w: f32, half_h: f32, r: f32) -> f32 {
    let qx = (px - cx).abs() - (half_w - r);
    let qy = (py - cy).abs() - (half_h - r);
    let outside = (qx.max(0.0) * qx.max(0.0) + qy.max(0.0) * qy.max(0.0)).sqrt();
    let inside = qx.max(qy).min(0.0);
    outside + inside - r
}

#[inline]
fn smoothstep(edge0: f32, edge1: f32, x: f32) -> f32 {
    let t = ((x - edge0) / (edge1 - edge0)).clamp(0.0, 1.0);
    t * t * (3.0 - 2.0 * t)
}

/// Rasterizes a crisp anti-aliased rust-glass Dynamic Island pill glyph into
/// premultiplied BGRA bytes (`size * size * 4`). Pure Rust — easily unit-tested.
pub fn rasterize_tray_icon_bgra(size: u32, accent: ColorRgba) -> Vec<u8> {
    let s = size.max(16) as usize;
    let sf = s as f32;
    let mut pixels = vec![0u8; s * s * 4];

    let cx = sf * 0.5;
    let cy = sf * 0.5;
    let half_w = sf * 0.44;
    let half_h = sf * 0.28;
    let radius = half_h;

    // Indicator dot on right side of the pill (echoes live Dynamic Island indicator).
    let dot_cx = cx + half_w * 0.44;
    let dot_cy = cy;
    let dot_r = sf * 0.088;

    // Minimal glass bar/waveform mark on left side.
    let bar1_cx = cx - half_w * 0.48;
    let bar2_cx = cx - half_w * 0.28;
    let bar3_cx = cx - half_w * 0.08;
    let bar_hw = (sf * 0.036).max(0.8);

    // Warm dark core color derived lightly toward oxidized umber.
    let core_top = ColorRgba::from_rgb_u8(46, 28, 22);
    let core_bot = ColorRgba::from_rgb_u8(16, 12, 12);
    let rim_warm = ColorRgba::new(
        (accent.r * 0.72 + 0.28).min(1.0),
        (accent.g * 0.72 + 0.24).min(1.0),
        (accent.b * 0.72 + 0.18).min(1.0),
        1.0,
    );

    let aa = 1.0f32;
    let rim_w = (sf * 0.075).max(1.25);

    for y in 0..s {
        let py = y as f32 + 0.5;
        for x in 0..s {
            let px = x as f32 + 0.5;
            let d = sd_round_box(px, py, cx, cy, half_w, half_h, radius);
            let cov = (0.5 - d / aa).clamp(0.0, 1.0);
            if cov <= 0.001 {
                continue;
            }

            let v = ((py - (cy - half_h)) / (half_h * 2.0)).clamp(0.0, 1.0);
            let u = ((px - (cx - half_w)) / (half_w * 2.0)).clamp(0.0, 1.0);

            // Vertical smoked rust-glass core gradient.
            let mut r = core_top.r + (core_bot.r - core_top.r) * v;
            let mut g = core_top.g + (core_bot.g - core_top.g) * v;
            let mut b = core_top.b + (core_bot.b - core_top.b) * v;

            // Subtle internal oxidized copper sheen from top-left toward bottom-right.
            let sheen = ((1.0 - (u * 0.7 + v * 0.8)).clamp(0.0, 1.0)).powf(2.0) * 0.26;
            r += accent.r * sheen;
            g += accent.g * sheen * 0.85;
            b += accent.b * sheen * 0.65;

            // Crisp Fresnel specular rim hugging the pill border (stronger along top).
            let rim_band = smoothstep(-rim_w * 1.4, -rim_w * 0.1, d);
            let top_bias = (1.0 - v * 0.65).clamp(0.28, 1.0);
            let rim_mix = (rim_band * top_bias * 0.92).clamp(0.0, 1.0);
            r = r * (1.0 - rim_mix) + rim_warm.r * rim_mix;
            g = g * (1.0 - rim_mix) + rim_warm.g * rim_mix;
            b = b * (1.0 - rim_mix) + rim_warm.b * rim_mix;

            // Accent active dot on the right.
            let d_dot = ((px - dot_cx).powi(2) + (py - dot_cy).powi(2)).sqrt() - dot_r;
            let dot_cov = (0.5 - d_dot / aa).clamp(0.0, 1.0);
            if dot_cov > 0.0 {
                r = r * (1.0 - dot_cov) + accent.r * dot_cov;
                g = g * (1.0 - dot_cov) + accent.g * dot_cov;
                b = b * (1.0 - dot_cov) + accent.b * dot_cov;
            }

            // Three miniature rounded waveform bars on the left.
            let b1 = sd_round_box(px, py, bar1_cx, cy, bar_hw, sf * 0.065, bar_hw);
            let b2 = sd_round_box(px, py, bar2_cx, cy, bar_hw, sf * 0.115, bar_hw);
            let b3 = sd_round_box(px, py, bar3_cx, cy, bar_hw, sf * 0.080, bar_hw);
            let bar_d = b1.min(b2).min(b3);
            let bar_cov = (0.5 - bar_d / aa).clamp(0.0, 1.0) * 0.90;
            if bar_cov > 0.0 {
                let wr = 0.98;
                let wg = 0.93;
                let wb = 0.89;
                r = r * (1.0 - bar_cov) + wr * bar_cov;
                g = g * (1.0 - bar_cov) + wg * bar_cov;
                b = b * (1.0 - bar_cov) + wb * bar_cov;
            }

            let idx = (y * s + x) * 4;
            let a = cov;
            pixels[idx] = (b.clamp(0.0, 1.0) * a * 255.0 + 0.5) as u8;
            pixels[idx + 1] = (g.clamp(0.0, 1.0) * a * 255.0 + 0.5) as u8;
            pixels[idx + 2] = (r.clamp(0.0, 1.0) * a * 255.0 + 0.5) as u8;
            pixels[idx + 3] = (a * 255.0 + 0.5) as u8;
        }
    }

    pixels
}

/// Creates a Win32 `HICON` from a programmatic BGRA raster of the rust-glass pill.
/// Caller owns the returned `HICON` and must release it with `DestroyIcon`.
pub fn create_tray_icon(size: u32, accent: ColorRgba) -> Result<HICON, String> {
    let s = size.max(16);
    let bgra = rasterize_tray_icon_bgra(s, accent);

    let bmi = BITMAPINFO {
        bmiHeader: BITMAPINFOHEADER {
            biSize: std::mem::size_of::<BITMAPINFOHEADER>() as u32,
            biWidth: s as i32,
            biHeight: -(s as i32), // top-down DIB
            biPlanes: 1,
            biBitCount: 32,
            biCompression: BI_RGB.0,
            ..Default::default()
        },
        ..Default::default()
    };

    // SAFETY: Standard GDI DIB section & icon creation with proper cleanup of temp bitmaps.
    unsafe {
        let mut bits: *mut c_void = std::ptr::null_mut();
        let color_bmp: HBITMAP = CreateDIBSection(None, &bmi, DIB_RGB_COLORS, &mut bits, None, 0)
            .map_err(|e| format!("CreateDIBSection failed: {e}"))?;
        if bits.is_null() {
            let _ = DeleteObject(HGDIOBJ(color_bmp.0));
            return Err("CreateDIBSection returned null pixel buffer".to_string());
        }
        std::ptr::copy_nonoverlapping(bgra.as_ptr(), bits as *mut u8, bgra.len());
        let _ = GdiFlush();

        let mask_stride = ((s + 15) / 16) * 2;
        let mask_bits = vec![0u8; (mask_stride * s) as usize];
        let mask_bmp: HBITMAP = CreateBitmap(
            s as i32,
            s as i32,
            1,
            1,
            Some(mask_bits.as_ptr() as *const c_void),
        );
        if mask_bmp.is_invalid() {
            let _ = DeleteObject(HGDIOBJ(color_bmp.0));
            return Err("CreateBitmap mask failed".to_string());
        }

        let icon_info = ICONINFO {
            fIcon: true.into(),
            xHotspot: 0,
            yHotspot: 0,
            hbmMask: mask_bmp,
            hbmColor: color_bmp,
        };
        let result = CreateIconIndirect(&icon_info);
        let _ = DeleteObject(HGDIOBJ(color_bmp.0));
        let _ = DeleteObject(HGDIOBJ(mask_bmp.0));

        result.map_err(|e| format!("CreateIconIndirect failed: {e}"))
    }
}

/// Convenience helper for converting a raw `isize` handle to `HWND`.
#[inline]
pub fn hwnd_from_raw(raw: isize) -> HWND {
    HWND(raw as *mut c_void)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hex_color_parse_and_format() {
        assert_eq!(
            parse_hex_color("#e0723e").map(format_hex_rgb).as_deref(),
            Some("#E0723E")
        );
        assert_eq!(
            parse_hex_color("E0723E").map(format_hex_rgb).as_deref(),
            Some("#E0723E")
        );
        assert_eq!(
            parse_hex_color("#f80").map(format_hex_rgb).as_deref(),
            Some("#FF8800")
        );
        assert_eq!(parse_hex_color("  #11223344  ").is_some(), true);
        assert!(parse_hex_color("").is_none());
        assert!(parse_hex_color("#12345").is_none());
        assert!(parse_hex_color("#ZZZZZZ").is_none());
        assert_eq!(normalize_hex_rgb("xyz", "#E0723E"), "#E0723E");
    }

    #[test]
    fn colorref_roundtrip() {
        let orig = ColorRgba::from_rgb_u8(224, 114, 62);
        let cr = orig.to_colorref();
        let back = colorref_to_rgba(cr);
        assert_eq!(format_hex_rgb(back), "#E0723E");
    }

    #[test]
    fn tray_icon_raster_is_premultiplied_and_nonzero() {
        let accent = ColorRgba::from_rgb_u8(224, 114, 62);
        for &size in &[16u32, 24, 32, 48] {
            let buf = rasterize_tray_icon_bgra(size, accent);
            assert_eq!(buf.len(), (size * size * 4) as usize);
            let mut opaque_count = 0usize;
            for px in buf.chunks_exact(4) {
                let (b, g, r, a) = (px[0], px[1], px[2], px[3]);
                assert!(b <= a && g <= a && r <= a, "premultiplied invariant broken");
                if a > 200 {
                    opaque_count += 1;
                }
            }
            assert!(opaque_count > 10, "tray icon for size {size} looks empty");
        }
        // Top-left corner outside the pill should be transparent.
        let buf = rasterize_tray_icon_bgra(32, accent);
        assert_eq!(buf[3], 0);
    }

    #[test]
    fn wide_string_roundtrip() {
        let w = to_wide("Rust Glass • 125%");
        assert_eq!(w.last().copied(), Some(0));
        assert_eq!(from_wide(&w), "Rust Glass • 125%");
    }
}
