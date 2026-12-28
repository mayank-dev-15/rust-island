//! Win32 layered host window, optional Win11 acrylic companion backdrop,
//! Per-Monitor V2 DPI, multi-monitor awareness, and zero-idle-CPU event loop.
//!
//! Owned by `@architect`.

use std::cell::RefCell;
use std::ffi::c_void;
use std::mem::{size_of, zeroed};
use std::path::PathBuf;
use std::ptr::null_mut;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, Receiver};

use windows::Win32::Foundation::{
    COLORREF, ERROR_ALREADY_EXISTS, GetLastError, HINSTANCE, HWND, LPARAM, LRESULT, POINT, RECT,
    SIZE, WPARAM,
};
use windows::Win32::Graphics::Gdi::{
    AC_SRC_ALPHA, AC_SRC_OVER, BI_RGB, BITMAPINFO, BITMAPINFOHEADER, BLENDFUNCTION,
    CreateCompatibleDC, CreateDIBSection, CreateRoundRectRgn, DIB_RGB_COLORS, DeleteDC,
    DeleteObject, EnumDisplayMonitors, GetMonitorInfoW, HDC, HGDIOBJ, HMONITOR, MONITORINFOEXW,
    SelectObject, SetWindowRgn,
};
use windows::Win32::System::DataExchange::{
    AddClipboardFormatListener, CloseClipboard, GetClipboardData, OpenClipboard,
    RemoveClipboardFormatListener,
};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::System::Memory::{GlobalLock, GlobalUnlock};
use windows::Win32::System::SystemInformation::{GetLocalTime, GetTickCount64};
use windows::Win32::System::Threading::CreateMutexW;
use windows::Win32::UI::HiDpi::{
    DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2, GetDpiForMonitor, MDT_EFFECTIVE_DPI,
    SetProcessDpiAwarenessContext,
};
use windows::Win32::UI::Input::KeyboardAndMouse::{
    ReleaseCapture, SetCapture, SetFocus, TME_LEAVE, TRACKMOUSEEVENT, TrackMouseEvent, VK_ESCAPE,
};
use windows::Win32::UI::Shell::{DragAcceptFiles, DragFinish, DragQueryFileW, HDROP};
use windows::Win32::UI::WindowsAndMessaging::{
    CreateWindowExW, DefWindowProcW, DestroyWindow, DispatchMessageW, FindWindowW, GetCursorPos,
    GetMessageW, GetWindowLongPtrW, GWLP_USERDATA, GWL_EXSTYLE, HWND_NOTOPMOST, HWND_TOPMOST,
    IDC_ARROW, KillTimer, LoadCursorW, MSG, PostMessageW, PostQuitMessage, RegisterClassExW,
    SW_HIDE, SW_SHOWNA, SWP_NOACTIVATE, SWP_NOMOVE, SWP_NOSIZE, SWP_SHOWWINDOW,
    SetForegroundWindow, SetTimer, SetWindowLongPtrW, SetWindowPos, ShowWindow, TranslateMessage,
    ULW_ALPHA, UpdateLayeredWindow, WM_APP, WM_CHAR, WM_CLIPBOARDUPDATE, WM_DESTROY,
    WM_DISPLAYCHANGE, WM_DPICHANGED, WM_KEYDOWN, WM_KILLFOCUS, WM_LBUTTONDOWN, WM_LBUTTONUP,
    WM_MOUSEMOVE, WM_MOUSEWHEEL, WM_NCDESTROY, WM_POWERBROADCAST, WM_RBUTTONUP, WM_TIMER,
    WNDCLASSEXW, WS_EX_LAYERED, WS_EX_NOACTIVATE, WS_EX_TOOLWINDOW, WS_EX_TOPMOST,
    WS_EX_TRANSPARENT, WS_POPUP,
};
use windows::core::{PCWSTR, w};

use crate::config::{self, Config, GlassPreset, PillStyle};
use crate::layout::{self, LayoutFrame};
use crate::model::{
    AppEvent, AudioState, ControlId, IslandMode, IslandState, MediaInfo, MonitorInfo,
    NotificationItem, NotificationKind, PlaybackStatus, PointF, PomodoroPhase, RectF, ShelfItem,
    SystemMetrics, UserCommand,
};
use crate::physics::{DragSnapOutcome, PhysicsEngine};
use crate::render::{PixelBuffer, Renderer, backdrop};
use crate::sensors::{EventSink, SensorHub};
use crate::ui::{ConfigWatcher, SettingsWindow, TrayController, autostart};

/// Wakes the UI thread to drain queued `AppEvent`s from sensors/UI/config watcher.
pub const WM_APP_EVENT: u32 = WM_APP + 1;

/// Tray callback message forwarded directly to `TrayController::handle_message`.
pub const WM_APP_TRAY: u32 = WM_APP + 2;

/// Sent by a duplicate `--settings` launch to open settings on the running instance.
pub const WM_APP_OPEN_SETTINGS: u32 = WM_APP + 3;

const WM_MOUSELEAVE: u32 = 0x02A3;
const WM_DROPFILES: u32 = 0x0233;

#[derive(serde::Serialize, serde::Deserialize, Default)]
struct ShelfStore {
    items: Vec<ShelfStoreEntry>,
}

#[derive(serde::Serialize, serde::Deserialize)]
struct ShelfStoreEntry {
    path: String,
    name: String,
    is_dir: bool,
}

fn load_shelf_items() -> Vec<ShelfItem> {
    let path = config::shelf_path();
    let Ok(raw) = std::fs::read_to_string(&path) else {
        return Vec::new();
    };
    let Ok(store) = toml::from_str::<ShelfStore>(&raw) else {
        return Vec::new();
    };
    store
        .items
        .into_iter()
        .take(16)
        .map(|e| ShelfItem {
            path: e.path,
            name: e.name,
            is_dir: e.is_dir,
        })
        .collect()
}

fn save_shelf_items(items: &[ShelfItem]) {
    let path = config::shelf_path();
    if let Some(parent) = path.parent()
        && !parent.as_os_str().is_empty()
    {
        let _ = std::fs::create_dir_all(parent);
    }
    let store = ShelfStore {
        items: items
            .iter()
            .take(16)
            .map(|e| ShelfStoreEntry {
                path: e.path.clone(),
                name: e.name.clone(),
                is_dir: e.is_dir,
            })
            .collect(),
    };
    if let Ok(body) = toml::to_string_pretty(&store) {
        let tmp = path.with_extension("toml.tmp");
        if std::fs::write(&tmp, body).is_ok() {
            if path.exists() {
                let _ = std::fs::remove_file(&path);
            }
            let _ = std::fs::rename(&tmp, &path);
        }
    }
}

fn load_scratchpad_text() -> String {
    let path = config::scratchpad_path();
    std::fs::read_to_string(path).unwrap_or_default()
}

const PILL_CLASS: PCWSTR = w!("RustIslandHostWindow");
const BACKDROP_CLASS: PCWSTR = w!("RustIslandBackdropWindow");
const MUTEX_NAME: PCWSTR = w!("Local\\RustIsland_SingleInstance_v1");

// All timers are strictly event-driven/one-shot or killed immediately on settle.
const TIMER_ANIM: usize = 1;
const TIMER_HOVER_EXPAND: usize = 2;
const TIMER_COLLAPSE: usize = 3;
const TIMER_AUDIO_HUD: usize = 4;
const TIMER_NOTIFICATION: usize = 5;
const TIMER_CLOCK: usize = 6;
const TIMER_COUNTDOWN_DONE: usize = 7;
const TIMER_POINTER_FRAME: usize = 8;
const TIMER_NOTES_SAVE: usize = 9;

const CF_UNICODETEXT_FMT: u32 = 13;
const MAX_NOTE_CHARS: usize = 16_384;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum NoteKeyAction {
    None,
    Changed,
    ExitEdit,
    Paste,
    Copy,
    Cut,
}

fn apply_note_char(text: &mut String, code_unit: u32) -> NoteKeyAction {
    match code_unit {
        // Backspace
        0x08 => {
            if text.pop().is_some() {
                NoteKeyAction::Changed
            } else {
                NoteKeyAction::None
            }
        }
        // Enter / Carriage return
        0x0D | 0x0A => {
            if text.chars().count() < MAX_NOTE_CHARS {
                text.push('\n');
                NoteKeyAction::Changed
            } else {
                NoteKeyAction::None
            }
        }
        // Escape
        0x1B => NoteKeyAction::ExitEdit,
        // Ctrl+V paste
        0x16 => NoteKeyAction::Paste,
        // Ctrl+C copy
        0x03 => NoteKeyAction::Copy,
        // Ctrl+X cut
        0x18 => NoteKeyAction::Cut,
        // Printable Unicode scalar
        c if c >= 0x20 && c != 0x7F => {
            if let Some(ch) = char::from_u32(c)
                && text.chars().count() < MAX_NOTE_CHARS
            {
                text.push(ch);
                NoteKeyAction::Changed
            } else {
                NoteKeyAction::None
            }
        }
        _ => NoteKeyAction::None,
    }
}

fn read_live_clipboard_text(hwnd: HWND) -> Option<String> {
    unsafe {
        if OpenClipboard(Some(hwnd)).is_err() {
            return None;
        }
        let result = (|| {
            let handle = GetClipboardData(CF_UNICODETEXT_FMT).ok()?;
            let ptr = GlobalLock(windows::Win32::Foundation::HGLOBAL(handle.0)).cast::<u16>();
            if ptr.is_null() {
                return None;
            }
            let mut len = 0usize;
            while len < MAX_NOTE_CHARS && *ptr.add(len) != 0 {
                len += 1;
            }
            let slice = std::slice::from_raw_parts(ptr, len);
            let s = String::from_utf16_lossy(slice);
            let _ = GlobalUnlock(windows::Win32::Foundation::HGLOBAL(handle.0));
            Some(s)
        })();
        let _ = CloseClipboard();
        result
    }
}

#[derive(Default)]
struct CliOptions {
    open_settings: bool,
    reset_config: bool,
    render_previews: Option<PathBuf>,
}

fn parse_cli() -> Option<CliOptions> {
    let mut opts = CliOptions::default();
    let mut args = std::env::args().skip(1);
    while let Some(arg) = args.next() {
        match arg.as_str() {
            "--settings" => opts.open_settings = true,
            "--reset" => opts.reset_config = true,
            "--render-previews" => {
                let dir = args
                    .next()
                    .map(PathBuf::from)
                    .unwrap_or_else(|| PathBuf::from("target/render_previews"));
                opts.render_previews = Some(dir);
            }
            "--help" | "-h" => {
                eprintln!(
                    "rust-island — pure-Rust Windows Dynamic Island\n\
                     Options:\n\
                       --settings               Open the native Settings window on start\n\
                       --reset                  Reset config.toml to defaults before start\n\
                       --render-previews [DIR]  Render headless BMP previews and exit"
                );
                return None;
            }
            _ => {}
        }
    }
    Some(opts)
}

/// Initializes Per-Monitor V2 DPI awareness before any HWND is created.
pub fn enable_per_monitor_v2_dpi() {
    // SAFETY: Process-wide DPI initialization called once at startup.
    let _ = unsafe { SetProcessDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2) };
}

#[inline]
fn monotonic_ms() -> u64 {
    // SAFETY: `GetTickCount64` never fails.
    unsafe { GetTickCount64() }
}

fn format_local_clock(use_24h: bool, show_seconds: bool) -> (String, u32) {
    // SAFETY: `GetLocalTime` writes into stack-allocated `SYSTEMTIME`.
    let st = unsafe { GetLocalTime() };
    let text = match (use_24h, show_seconds) {
        (true, true) => format!("{:02}:{:02}:{:02}", st.wHour, st.wMinute, st.wSecond),
        (true, false) => format!("{:02}:{:02}", st.wHour, st.wMinute),
        (false, true) => {
            let h12 = match st.wHour % 12 {
                0 => 12,
                h => h,
            };
            let suffix = if st.wHour >= 12 { "PM" } else { "AM" };
            format!("{h12}:{:02}:{:02} {suffix}", st.wMinute, st.wSecond)
        }
        (false, false) => {
            let h12 = match st.wHour % 12 {
                0 => 12,
                h => h,
            };
            let suffix = if st.wHour >= 12 { "PM" } else { "AM" };
            format!("{h12}:{:02} {suffix}", st.wMinute)
        }
    };
    let next_ms = if show_seconds {
        (1000u32.saturating_sub(st.wMilliseconds as u32)).max(16) + 15
    } else {
        let secs_left = (60u32.saturating_sub(st.wSecond as u32)).max(1);
        secs_left * 1000 + 40
    };
    (text, next_ms)
}

fn enumerate_monitors() -> Vec<MonitorInfo> {
    let mut monitors: Vec<MonitorInfo> = Vec::new();
    let ptr = (&mut monitors as *mut Vec<MonitorInfo>).cast::<c_void>();

    unsafe extern "system" fn enum_proc(
        hmon: HMONITOR,
        _hdc: HDC,
        _rect: *mut RECT,
        data: LPARAM,
    ) -> windows::core::BOOL {
        // SAFETY: `data` points to `Vec<MonitorInfo>` alive for `EnumDisplayMonitors`.
        let list = unsafe { &mut *(data.0 as *mut Vec<MonitorInfo>) };
        let mut info: MONITORINFOEXW = unsafe { zeroed() };
        info.monitorInfo.cbSize = size_of::<MONITORINFOEXW>() as u32;
        let info_ptr: *mut windows::Win32::Graphics::Gdi::MONITORINFO = &mut info.monitorInfo;
        if unsafe { GetMonitorInfoW(hmon, info_ptr).as_bool() } {
            let mut dpi_x: u32 = 96;
            let mut dpi_y: u32 = 96;
            let _ = unsafe { GetDpiForMonitor(hmon, MDT_EFFECTIVE_DPI, &mut dpi_x, &mut dpi_y) };
            let r = info.monitorInfo.rcMonitor;
            let w = info.monitorInfo.rcWork;
            let end = info
                .szDevice
                .iter()
                .position(|&c| c == 0)
                .unwrap_or(info.szDevice.len());
            let name = String::from_utf16_lossy(&info.szDevice[..end]);
            let is_primary = (info.monitorInfo.dwFlags & 1) != 0;
            let idx = list.len();
            list.push(MonitorInfo {
                index: idx,
                device_name: name,
                bounds_px: RectF::new(
                    r.left as f32,
                    r.top as f32,
                    (r.right - r.left) as f32,
                    (r.bottom - r.top) as f32,
                ),
                work_area_px: RectF::new(
                    w.left as f32,
                    w.top as f32,
                    (w.right - w.left) as f32,
                    (w.bottom - w.top) as f32,
                ),
                dpi: dpi_x.max(48),
                refresh_hz: 60,
                is_primary,
            });
        }
        true.into()
    }

    // SAFETY: Stack `monitors` outlives synchronous callback enumeration.
    let _ = unsafe { EnumDisplayMonitors(None, None, Some(enum_proc), LPARAM(ptr as isize)) };
    if monitors.is_empty() {
        monitors.push(MonitorInfo::default());
    }
    monitors
}

fn current_cursor_px() -> Option<PointF> {
    let mut pt = POINT::default();
    // SAFETY: valid stack `POINT`.
    if unsafe { GetCursorPos(&mut pt) }.is_ok() {
        Some(PointF::new(pt.x as f32, pt.y as f32))
    } else {
        None
    }
}

/// Renders headless BMP previews of presets and modes without creating a GUI window.
fn render_previews(dir: &PathBuf) -> Result<(), String> {
    std::fs::create_dir_all(dir)
        .map_err(|e| format!("failed to create {}: {e}", dir.display()))?;
    let mut renderer = Renderer::new()?;
    let bg = crate::model::ColorRgba::from_rgb_u8(20, 22, 26);
    let now = monotonic_ms();

    let base_state = IslandState {
        now_ms: now,
        compact_clock: format_local_clock(true, false).0,
        active_monitor: MonitorInfo {
            dpi: 120,
            ..MonitorInfo::default()
        },
        media: MediaInfo {
            title: "Midnight Rust".to_string(),
            artist: "Architectural Glass".to_string(),
            app_id: "Spotify".to_string(),
            status: PlaybackStatus::Playing,
            position_secs: 74.0,
            duration_secs: 215.0,
            timeline_updated_ms: now,
            can_play_pause: true,
            can_next: true,
            can_prev: true,
            can_seek: true,
            ..MediaInfo::default()
        },
        audio: AudioState {
            volume: 0.68,
            muted: false,
            device_name: "Speakers".to_string(),
        },
        metrics: SystemMetrics {
            cpu_percent: 18.4,
            ram_used_gb: 6.2,
            ram_total_gb: 16.0,
            ram_percent: 38.8,
            net_rx_kbps: 420.0,
            net_tx_kbps: 64.0,
            sampled_ms: now,
        },
        notification: Some(NotificationItem {
            id: 1,
            kind: NotificationKind::Info,
            title: "Rust Island".to_string(),
            body: "Zero-idle-CPU liquid glass active".to_string(),
            progress: Some(0.75),
            ttl_ms: 3000,
            created_ms: now,
            accent: None,
        }),
        ..IslandState::default()
    };

    let jobs: &[(&str, GlassPreset, PillStyle, IslandMode)] = &[
        ("rust_compact", GlassPreset::RustGlass, PillStyle::FloatingPill, IslandMode::Compact),
        ("rust_notch", GlassPreset::RustGlass, PillStyle::NotchAttached, IslandMode::Compact),
        ("rust_media", GlassPreset::RustGlass, PillStyle::FloatingPill, IslandMode::ExpandedMedia),
        ("rust_controls", GlassPreset::RustGlass, PillStyle::FloatingPill, IslandMode::QuickControls),
        ("rust_telemetry", GlassPreset::RustGlass, PillStyle::FloatingPill, IslandMode::Telemetry),
        ("rust_timer", GlassPreset::RustGlass, PillStyle::FloatingPill, IslandMode::Timer),
        ("rust_notification", GlassPreset::RustGlass, PillStyle::FloatingPill, IslandMode::Notification),
        ("obsidian_media", GlassPreset::LiquidObsidian, PillStyle::FloatingPill, IslandMode::ExpandedMedia),
        ("copper_media", GlassPreset::CopperFrost, PillStyle::FloatingPill, IslandMode::ExpandedMedia),
        ("frosted_media", GlassPreset::FrostedClear, PillStyle::FloatingPill, IslandMode::ExpandedMedia),
        ("minimal_media", GlassPreset::MinimalDark, PillStyle::FloatingPill, IslandMode::ExpandedMedia),
    ];

    for &(name, preset, style, mode) in jobs {
        let mut cfg = Config::default();
        cfg.material.apply_preset(preset);
        cfg.layout.style = style;
        let mut state = base_state.clone();
        state.mode = mode;
        state.launcher = cfg.runtime_launcher_items();
        let mut physics = PhysicsEngine::new(&cfg);
        let target = layout::target_for_mode(mode, &state, &cfg);
        physics.set_target(&target);
        physics.snap_to_target();
        let morph = physics.snapshot();
        let frame = layout::compute_layout(&state, &morph, &cfg, state.active_monitor.dpi);
        let buf = renderer.render_headless(&state, &morph, &frame, &cfg);
        let out = dir.join(format!("{name}.bmp"));
        buf.save_bmp_over(&out, bg)?;
    }
    Ok(())
}

/// Owns the DIB section backing `UpdateLayeredWindow` (reallocated strictly on resize).
struct LayeredSurface {
    mem_dc: HDC,
    bitmap: HGDIOBJ,
    bits: *mut u8,
    width: u32,
    height: u32,
}

impl LayeredSurface {
    fn new() -> Self {
        Self {
            mem_dc: HDC::default(),
            bitmap: HGDIOBJ::default(),
            bits: null_mut(),
            width: 0,
            height: 0,
        }
    }

    fn ensure_size(&mut self, width: u32, height: u32) -> bool {
        if self.width == width && self.height == height && !self.bits.is_null() {
            return true;
        }
        self.destroy();
        if width == 0 || height == 0 {
            return false;
        }
        let bmi = BITMAPINFO {
            bmiHeader: BITMAPINFOHEADER {
                biSize: size_of::<BITMAPINFOHEADER>() as u32,
                biWidth: width as i32,
                biHeight: -(height as i32), // top-down DIB matching `PixelBuffer`
                biPlanes: 1,
                biBitCount: 32,
                biCompression: BI_RGB.0,
                ..Default::default()
            },
            ..Default::default()
        };
        let mut raw_bits: *mut c_void = null_mut();
        // SAFETY: Valid top-down 32bpp DIB creation.
        unsafe {
            let dc = CreateCompatibleDC(None);
            if dc.is_invalid() {
                return false;
            }
            let Ok(hbm) = CreateDIBSection(Some(dc), &bmi, DIB_RGB_COLORS, &mut raw_bits, None, 0)
            else {
                let _ = DeleteDC(dc);
                return false;
            };
            if hbm.is_invalid() || raw_bits.is_null() {
                let _ = DeleteDC(dc);
                return false;
            }
            let _ = SelectObject(dc, hbm.into());
            self.mem_dc = dc;
            self.bitmap = hbm.into();
            self.bits = raw_bits.cast::<u8>();
            self.width = width;
            self.height = height;
        }
        true
    }

    fn blit_to(&mut self, hwnd: HWND, buf: &PixelBuffer, dst_x: i32, dst_y: i32) {
        if buf.width == 0 || buf.height == 0 || !self.ensure_size(buf.width, buf.height) {
            return;
        }
        let src = buf.as_bgra_bytes();
        let copy_len = src
            .len()
            .min((self.width as usize) * (self.height as usize) * 4);
        // SAFETY: Both `self.bits` and `src` are valid non-overlapping buffers of at least `copy_len`.
        unsafe {
            std::ptr::copy_nonoverlapping(src.as_ptr(), self.bits, copy_len);
            let dst = POINT { x: dst_x, y: dst_y };
            let sz = SIZE {
                cx: buf.width as i32,
                cy: buf.height as i32,
            };
            let src_pt = POINT { x: 0, y: 0 };
            let blend = BLENDFUNCTION {
                BlendOp: AC_SRC_OVER as u8,
                BlendFlags: 0,
                SourceConstantAlpha: 255,
                AlphaFormat: AC_SRC_ALPHA as u8,
            };
            let _ = UpdateLayeredWindow(
                hwnd,
                None,
                Some(&dst),
                Some(&sz),
                Some(self.mem_dc),
                Some(&src_pt),
                COLORREF(0),
                Some(&blend),
                ULW_ALPHA,
            );
        }
    }

    fn destroy(&mut self) {
        unsafe {
            if !self.bitmap.is_invalid() {
                let _ = DeleteObject(self.bitmap);
                self.bitmap = HGDIOBJ::default();
            }
            if !self.mem_dc.is_invalid() {
                let _ = DeleteDC(self.mem_dc);
                self.mem_dc = HDC::default();
            }
        }
        self.bits = null_mut();
        self.width = 0;
        self.height = 0;
    }
}

impl Drop for LayeredSurface {
    fn drop(&mut self) {
        self.destroy();
    }
}

/// Complete live runtime owned exclusively by the UI thread.
struct AppRuntime {
    hwnd: HWND,
    backdrop_hwnd: HWND,
    cfg: Config,
    state: IslandState,
    monitors: Vec<MonitorInfo>,
    physics: PhysicsEngine,
    frame: LayoutFrame,
    buffer: PixelBuffer,
    renderer: Renderer,
    surface: LayeredSurface,
    sensors: SensorHub,
    tray: Option<TrayController>,
    settings: SettingsWindow,
    watcher: Option<ConfigWatcher>,
    rx: Receiver<AppEvent>,
    sink: EventSink,

    // Runtime tracking flags (zero idle CPU)
    visible: bool,
    is_shown: bool,
    anim_timer_on: bool,
    last_anim_ms: u64,
    tracking_leave: bool,
    click_through_active: bool,
    last_topmost: Option<bool>,
    last_window_rect: Option<(i32, i32, u32, u32)>,
    last_backdrop_rect: (i32, i32, i32, i32, i32, bool, bool),
    last_backdrop_tint: Option<u32>,
    last_pointer_px: Option<(i32, i32)>,
    last_hover_hit: Option<ControlId>,
    last_pointer_render_ms: u64,
    pointer_render_pending: bool,
    pointer_frame_timer_on: bool,
    pressed_control: Option<ControlId>,
    dragging_pill: bool,
    drag_origin_screen: PointF,
    drag_exceeded: bool,
    dragging_slider: Option<ControlId>,
    next_notif_id: u64,
    next_clip_id: u64,
    last_expanded_mode: IslandMode,
    lyrics_enabled: bool,
    last_bt_connected: Vec<String>,
    notes_editing: bool,
    notes_dirty_save: bool,
    shut_down: bool,
}

fn is_remembered_tab(mode: IslandMode) -> bool {
    matches!(
        mode,
        IslandMode::ExpandedMedia
            | IslandMode::QuickControls
            | IslandMode::Telemetry
            | IslandMode::Timer
            | IslandMode::Clipboard
            | IslandMode::Launcher
            | IslandMode::Shelf
            | IslandMode::Notes
    )
}

fn resolve_preferred_expand_mode(last_expanded: IslandMode, cfg: &Config) -> IslandMode {
    let tabs = layout::tab_modes_for_config(cfg, IslandMode::Compact);
    if is_remembered_tab(last_expanded) && tabs.contains(&last_expanded) {
        last_expanded
    } else {
        tabs.into_iter().next().unwrap_or(IslandMode::ExpandedMedia)
    }
}

impl AppRuntime {
    fn preferred_expand_mode(&self) -> IslandMode {
        resolve_preferred_expand_mode(self.last_expanded_mode, &self.cfg)
    }

    fn effective_visible(&self) -> bool {
        self.visible
            && self.state.mode != IslandMode::Hidden
            && !(self.cfg.behavior.fullscreen_auto_hide && self.state.fullscreen_occluded)
    }

    fn apply_zorder_and_clickthrough(&mut self) {
        let want_top = self.cfg.behavior.always_on_top;
        let top = if want_top {
            HWND_TOPMOST
        } else {
            HWND_NOTOPMOST
        };
        let want_ct = self.cfg.behavior.click_through_when_idle
            && self.state.mode == IslandMode::Compact
            && !self.state.expanded_pinned
            && !self.state.hovering;

        unsafe {
            if want_ct != self.click_through_active {
                let mut ex = GetWindowLongPtrW(self.hwnd, GWL_EXSTYLE);
                if want_ct {
                    ex |= WS_EX_TRANSPARENT.0 as isize;
                } else {
                    ex &= !(WS_EX_TRANSPARENT.0 as isize);
                }
                SetWindowLongPtrW(self.hwnd, GWL_EXSTYLE, ex);
                self.click_through_active = want_ct;
            }
            if self.last_topmost != Some(want_top) {
                let _ = SetWindowPos(
                    self.hwnd,
                    Some(top),
                    0,
                    0,
                    0,
                    0,
                    SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE,
                );
                self.last_topmost = Some(want_top);
            }
        }
    }

    fn sync_telemetry_gate(&mut self) {
        let active = self.cfg.modules.telemetry
            && self.effective_visible()
            && self.state.mode == IslandMode::Telemetry;
        self.sensors.set_telemetry_active(active);
    }

    fn sync_clock_timer(&self) {
        unsafe {
            let _ = KillTimer(Some(self.hwnd), TIMER_CLOCK);
        }
        if self.cfg.behavior.show_clock_when_idle && self.effective_visible() {
            let (_txt, next_ms) =
                format_local_clock(self.cfg.behavior.clock_24h, self.cfg.behavior.show_seconds);
            unsafe {
                let _ = SetTimer(Some(self.hwnd), TIMER_CLOCK, next_ms, None);
            }
        }
    }

    fn sync_anim_timer(&mut self) {
        let needs_tick = self.effective_visible()
            && (self.physics.is_animating()
                || self.physics.should_tick_ambient(&self.state)
                || (self.state.mode == IslandMode::Timer && self.state.timer.running));

        if needs_tick && !self.anim_timer_on {
            let hz = self
                .cfg
                .physics
                .fps_cap
                .target_hz(self.state.active_monitor.refresh_hz);
            let interval_ms = (1000 / hz.max(15)).clamp(8, 34);
            self.last_anim_ms = monotonic_ms();
            unsafe {
                let _ = SetTimer(Some(self.hwnd), TIMER_ANIM, interval_ms, None);
            }
            self.anim_timer_on = true;
        } else if !needs_tick && self.anim_timer_on {
            unsafe {
                let _ = KillTimer(Some(self.hwnd), TIMER_ANIM);
            }
            self.anim_timer_on = false;
        }
    }

    fn sync_countdown_timer(&self) {
        unsafe {
            let _ = KillTimer(Some(self.hwnd), TIMER_COUNTDOWN_DONE);
        }
        if self.state.timer.running && !self.state.timer.is_stopwatch {
            let rem_ms = (self.state.timer.display_secs(monotonic_ms()) * 1000.0).ceil() as u32;
            unsafe {
                let _ = SetTimer(Some(self.hwnd), TIMER_COUNTDOWN_DONE, rem_ms.max(50), None);
            }
        }
    }

    fn set_mode(&mut self, next: IslandMode, user_initiated: bool) {
        if next == self.state.mode {
            return;
        }
        if user_initiated {
            unsafe {
                let _ = KillTimer(Some(self.hwnd), TIMER_HOVER_EXPAND);
                let _ = KillTimer(Some(self.hwnd), TIMER_COLLAPSE);
            }
        }
        if next != IslandMode::Notes && self.notes_editing {
            self.exit_notes_edit(true);
        }
        self.state.prev_mode = self.state.mode;
        self.state.mode = next;
        if is_remembered_tab(next) {
            self.last_expanded_mode = next;
        }
        self.state.revision = self.state.revision.wrapping_add(1);
        let target = layout::target_for_mode(next, &self.state, &self.cfg);
        self.physics.set_target(&target);

        if let Some(ref mut tray) = self.tray {
            tray.update_expanded(next.is_expanded());
            tray.update_visible(self.visible && next != IslandMode::Hidden);
        }
        self.apply_zorder_and_clickthrough();
        self.sync_telemetry_gate();
        self.sync_clock_timer();
        if self.state.mode == IslandMode::QuickControls
            && (self.cfg.modules.audio_switcher || self.cfg.modules.app_mixer)
        {
            self.sensors.handle_command(&UserCommand::RefreshAudioSessions);
        }
        self.render_now();
        self.sync_anim_timer();
    }

    fn refresh_monitor(&mut self) {
        let cursor = current_cursor_px();
        let next = layout::select_monitor_or_default(&self.monitors, self.cfg.layout.monitor, cursor);
        let dpi_changed = next.dpi != self.state.active_monitor.dpi;
        self.state.active_monitor = next;
        if dpi_changed {
            self.renderer.clear_caches();
        }
        let target = layout::target_for_mode(self.state.mode, &self.state, &self.cfg);
        self.physics.set_target(&target);
    }

    fn pointer_frame_interval_ms(&self) -> u32 {
        match self.cfg.physics.fps_cap {
            config::FpsCap::Eco30 => 33,
            config::FpsCap::Balanced60 => 16,
            config::FpsCap::Fluid120 => 8,
            config::FpsCap::Adaptive => 16,
        }
    }

    fn cancel_pointer_timer(&mut self) {
        if self.pointer_frame_timer_on {
            unsafe {
                let _ = KillTimer(Some(self.hwnd), TIMER_POINTER_FRAME);
            }
            self.pointer_frame_timer_on = false;
        }
        self.pointer_render_pending = false;
    }

    fn request_pointer_render(&mut self) {
        // Animation loop already renders at the configured frame cap.
        if self.anim_timer_on {
            self.pointer_render_pending = false;
            return;
        }
        let now = monotonic_ms();
        let interval = self.pointer_frame_interval_ms() as u64;
        let elapsed = now.saturating_sub(self.last_pointer_render_ms);
        if elapsed >= interval {
            self.cancel_pointer_timer();
            self.render_now();
        } else {
            self.pointer_render_pending = true;
            if !self.pointer_frame_timer_on {
                let delay = (interval - elapsed).max(1) as u32;
                unsafe {
                    let _ = SetTimer(Some(self.hwnd), TIMER_POINTER_FRAME, delay, None);
                }
                self.pointer_frame_timer_on = true;
            }
        }
    }

    fn render_now(&mut self) {
        if !self.effective_visible() {
            self.cancel_pointer_timer();
            if self.is_shown {
                unsafe {
                    let _ = ShowWindow(self.hwnd, SW_HIDE);
                }
                self.is_shown = false;
            }
            if self.last_backdrop_rect.5 && !self.backdrop_hwnd.is_invalid() {
                unsafe {
                    let _ = ShowWindow(self.backdrop_hwnd, SW_HIDE);
                }
                self.last_backdrop_rect.5 = false;
                self.last_backdrop_tint = None;
            }
            return;
        }

        let now = monotonic_ms();
        self.state.now_ms = now;
        let morph = self.physics.snapshot();
        let frame = layout::compute_layout(&self.state, &morph, &self.cfg, self.state.active_monitor.dpi);
        let placement = layout::compute_window_placement(&frame, &self.state.active_monitor, &self.cfg);
        let (wx, wy, ww, wh) = placement.round_to_i32();
        let buf_w = ww.max(1) as u32;
        let buf_h = wh.max(1) as u32;

        let resized = self.buffer.resize(buf_w, buf_h);
        if resized {
            self.renderer.invalidate();
        }
        let res = self
            .renderer
            .render(&mut self.buffer, &self.state, &morph, &frame, &self.cfg);
        self.frame = frame;

        let next_win_rect = Some((wx, wy, buf_w, buf_h));
        let pos_changed = next_win_rect != self.last_window_rect;
        let pixels_changed = resized || res.full_redraw || !res.dirty_rect.is_empty();

        if pixels_changed || pos_changed || !self.is_shown {
            self.surface.blit_to(self.hwnd, &self.buffer, wx, wy);
            self.last_window_rect = next_win_rect;
        }
        if !self.is_shown {
            unsafe {
                let _ = ShowWindow(self.hwnd, SW_SHOWNA);
            }
            self.is_shown = true;
        }
        self.last_pointer_render_ms = now;

        // Companion Win11 acrylic blur-behind window synced strictly behind the pill.
        let use_acrylic = self.cfg.material.use_system_acrylic
            && self.cfg.effective_material().use_system_acrylic
            && backdrop::is_acrylic_supported()
            && !self.backdrop_hwnd.is_invalid();

        if use_acrylic && !res.backdrop_rect_px.is_empty() {
            let bx = wx + res.backdrop_rect_px.x.round() as i32;
            let by = wy + res.backdrop_rect_px.y.round() as i32;
            let bw = res.backdrop_rect_px.width.round().max(1.0) as i32;
            let bh = res.backdrop_rect_px.height.round().max(1.0) as i32;
            let br = res.backdrop_rgn_radius_px.round().max(0.0) as i32;
            let is_notch = matches!(self.cfg.layout.style, PillStyle::NotchAttached);
            let rect_key = (bx, by, bw, bh, br, true, is_notch);
            if rect_key != self.last_backdrop_rect {
                unsafe {
                    let rgn_top = if is_notch { -br } else { 0 };
                    let rgn = CreateRoundRectRgn(0, rgn_top, bw + 1, bh + 1, br * 2, br * 2);
                    // `SetWindowRgn` takes ownership of `rgn` when it succeeds.
                    if SetWindowRgn(self.backdrop_hwnd, Some(rgn), true) == 0 {
                        let _ = DeleteObject(rgn.into());
                    }
                    let _ = SetWindowPos(
                        self.backdrop_hwnd,
                        Some(self.hwnd),
                        bx,
                        by,
                        bw,
                        bh,
                        SWP_NOACTIVATE | SWP_SHOWWINDOW,
                    );
                }
                self.last_backdrop_rect = rect_key;
            }
            let hint = self.renderer.backdrop_color_hint(&self.cfg);
            let tint_key = hint.to_abgr_u32();
            if self.last_backdrop_tint != Some(tint_key) {
                backdrop::apply_acrylic_backdrop(self.backdrop_hwnd.0 as isize, hint, true);
                self.last_backdrop_tint = Some(tint_key);
            }
        } else if self.last_backdrop_rect.5 && !self.backdrop_hwnd.is_invalid() {
            unsafe {
                let _ = ShowWindow(self.backdrop_hwnd, SW_HIDE);
            }
            self.last_backdrop_rect.5 = false;
            self.last_backdrop_tint = None;
        }
    }

    fn apply_config(&mut self, mut cfg: Config, from_settings_live: bool) {
        cfg.validate();
        let prev_dpi_target = self.cfg.layout.monitor;
        let prev_preset = self.cfg.material.preset;
        self.cfg = cfg;
        self.state.launcher = self.cfg.runtime_launcher_items();
        self.physics.update_config(&self.cfg);
        self.sensors.update_config(&self.cfg);

        if prev_dpi_target != self.cfg.layout.monitor {
            self.refresh_monitor();
        }
        if prev_preset != self.cfg.material.preset {
            self.last_backdrop_tint = None; // re-tint acrylic backdrop
        }
        self.renderer.invalidate();
        let target = layout::target_for_mode(self.state.mode, &self.state, &self.cfg);
        self.physics.set_target(&target);

        let (clock_txt, _) =
            format_local_clock(self.cfg.behavior.clock_24h, self.cfg.behavior.show_seconds);
        self.state.compact_clock = clock_txt;

        if let Some(ref mut tray) = self.tray {
            tray.update_config(&self.cfg);
        }
        if !from_settings_live {
            self.settings.sync_config(&self.cfg);
        }
        self.apply_zorder_and_clickthrough();
        self.sync_telemetry_gate();
        self.sync_clock_timer();
        if self.state.mode == IslandMode::QuickControls
            && (self.cfg.modules.audio_switcher || self.cfg.modules.app_mixer)
        {
            self.sensors.handle_command(&UserCommand::RefreshAudioSessions);
        }
        self.render_now();
        self.sync_anim_timer();
    }

    /// Returns `true` if `AppEvent::Quit` was received (caller destroys HWND after dropping borrow).
    fn drain_events(&mut self) -> bool {
        let mut dirty = false;
        while let Ok(ev) = self.rx.try_recv() {
            match ev {
                AppEvent::MediaUpdated(mut media) => {
                    if !self.cfg.modules.media {
                        continue;
                    }
                    if media.is_playing() && media.title.is_empty() && media.artist.is_empty() {
                        media.title = if media.app_id.is_empty() {
                            "Playing".to_string()
                        } else {
                            media.app_id.clone()
                        };
                    }
                    if !self.cfg.material.accent_from_artwork {
                        media.accent_color = None;
                    }
                    let was_playing = self.state.media.is_playing();
                    let prev_track = (self.state.media.title.clone(), self.state.media.artist.clone());
                    let new_track = (media.title.clone(), media.artist.clone());
                    let changed_track = media.has_media() && prev_track != new_track;
                    let started_playing = media.is_playing() && !was_playing;
                    self.state.media = media;
                    self.state.revision = self.state.revision.wrapping_add(1);
                    if changed_track {
                        self.physics.on_track_switch(1);
                        if self.lyrics_enabled && self.cfg.modules.lyrics {
                            let req = UserCommand::FetchLyrics {
                                title: self.state.media.title.clone(),
                                artist: self.state.media.artist.clone(),
                                album: self.state.media.album.clone(),
                                duration_secs: self.state.media.duration_secs,
                            };
                            self.sensors.handle_command(&req);
                        }
                        if self.cfg.behavior.expand_on_media_change
                            && !self.state.dnd_active
                            && self.state.mode == IslandMode::Compact
                            && !self.state.fullscreen_occluded
                        {
                            let id = self.next_notif_id();
                            self.push_notification(NotificationItem {
                                id,
                                kind: NotificationKind::Media,
                                title: self.state.media.title.clone(),
                                body: self.state.media.artist.clone(),
                                progress: None,
                                ttl_ms: 2600,
                                created_ms: monotonic_ms(),
                                accent: self.state.media.accent_color,
                            });
                            continue;
                        }
                    } else if started_playing {
                        self.physics.pulse(0.40);
                    }
                    if !self.state.lyrics.lines.is_empty() {
                        let pos_ms = (self.state.media.interpolated_position_secs(monotonic_ms())
                            * 1000.0) as u64;
                        self.state.lyrics.active_index = self.state.lyrics.active_line_at(pos_ms);
                    }
                    dirty = true;
                }
                AppEvent::AudioUpdated(audio) => {
                    let prev_vol = self.state.audio.volume;
                    let changed = (audio.volume - prev_vol).abs() > 0.005
                        || audio.muted != self.state.audio.muted;
                    self.state.audio = audio;
                    self.state.revision = self.state.revision.wrapping_add(1);
                    if changed && self.cfg.modules.audio && self.cfg.behavior.expand_on_volume_change
                    {
                        self.physics.on_volume_change(self.state.audio.volume - prev_vol);
                        let dur = self.cfg.behavior.audio_hud_duration_ms;
                        self.state.audio_hud_until_ms = monotonic_ms() + dur as u64;
                        unsafe {
                            let _ = SetTimer(Some(self.hwnd), TIMER_AUDIO_HUD, dur, None);
                        }
                    }
                    dirty = true;
                }
                AppEvent::PowerUpdated(power) => {
                    let plugged_changed = power.on_battery != self.state.power.on_battery
                        || power.charging != self.state.power.charging;
                    self.state.power = power;
                    self.state.revision = self.state.revision.wrapping_add(1);
                    if plugged_changed {
                        self.physics.on_power_event();
                    }
                    dirty = true;
                }
                AppEvent::MetricsUpdated(metrics) => {
                    self.state.metrics = metrics;
                    self.state.revision = self.state.revision.wrapping_add(1);
                    dirty = true;
                }
                AppEvent::FullscreenChanged(occluded) => {
                    if self.state.fullscreen_occluded != occluded {
                        self.state.fullscreen_occluded = occluded;
                        self.sync_telemetry_gate();
                        self.sync_clock_timer();
                        dirty = true;
                    }
                }
                AppEvent::ClipboardUpdated(mut entry) => {
                    if self.cfg.modules.clipboard && !entry.full_text.is_empty() {
                        entry.id = self.next_clip_id();
                        self.state.clipboard.retain(|e| e.full_text != entry.full_text);
                        self.state.clipboard.insert(0, entry);
                        self.state
                            .clipboard
                            .truncate(self.cfg.modules.clipboard_max_items.max(1));
                        let _ = config::save_clipboard_history(
                            &config::clipboard_history_path(),
                            &self.state.clipboard,
                        );
                        self.state.revision = self.state.revision.wrapping_add(1);
                        dirty = true;
                    }
                }
                AppEvent::NotificationPush(item) => {
                    if self.cfg.modules.notifications {
                        self.push_notification(item);
                    }
                }
                AppEvent::ConfigReloaded(cfg) => {
                    self.apply_config(*cfg, true);
                    dirty = false;
                }
                AppEvent::ModeRequested(mode) => {
                    self.visible = mode != IslandMode::Hidden;
                    let target = if mode == IslandMode::ExpandedMedia
                        && !self.state.mode.is_expanded()
                    {
                        self.preferred_expand_mode()
                    } else {
                        mode
                    };
                    self.set_mode(target, true);
                    dirty = false;
                }
                AppEvent::ToggleVisibility => {
                    self.visible = !self.visible;
                    if let Some(ref mut tray) = self.tray {
                        tray.update_visible(self.visible);
                    }
                    self.sync_telemetry_gate();
                    self.sync_clock_timer();
                    dirty = true;
                }
                AppEvent::OpenSettings => {
                    self.settings
                        .open(&self.cfg, &self.monitors, autostart::is_enabled());
                }
                AppEvent::ResetPosition => {
                    let mut cfg = self.cfg.clone();
                    let d = Config::default();
                    cfg.layout.offset_x = d.layout.offset_x;
                    cfg.layout.offset_y = d.layout.offset_y;
                    cfg.layout.anchor = d.layout.anchor;
                    cfg.layout.monitor = d.layout.monitor;
                    let _ = config::save(&cfg);
                    self.apply_config(cfg, false);
                    dirty = false;
                }
                AppEvent::DisplayChanged => {
                    self.monitors = enumerate_monitors();
                    self.refresh_monitor();
                    if let Some(ref mut tray) = self.tray {
                        tray.update_monitors(&self.monitors);
                    }
                    dirty = true;
                }
                AppEvent::Wakeup => {
                    dirty = true;
                }
                AppEvent::PrivacyUpdated(privacy) => {
                    if self.state.privacy != privacy {
                        self.state.privacy = privacy;
                        self.state.revision = self.state.revision.wrapping_add(1);
                        dirty = true;
                    }
                }
                AppEvent::BluetoothUpdated(devices) => {
                    let prev_names = self.last_bt_connected.clone();
                    let now_connected: Vec<String> = devices
                        .iter()
                        .filter(|d| d.connected)
                        .map(|d| d.name.clone())
                        .collect();
                    let newly_connected = devices.iter().find(|d| {
                        d.connected && !prev_names.iter().any(|p| p == &d.name)
                    });
                    if let Some(dev) = newly_connected
                        && self.cfg.modules.bluetooth_battery
                        && self.cfg.modules.notifications
                        && !self.state.dnd_active
                        && !prev_names.is_empty()
                    {
                        let body = match dev.battery_percent {
                            Some(pct) => format!("Connected · Battery {pct}%"),
                            None => "Audio device connected".to_string(),
                        };
                        let title = dev.name.clone();
                        let progress = dev.battery_percent.map(|p| (p as f32 / 100.0).clamp(0.0, 1.0));
                        let id = self.next_notif_id();
                        self.push_notification(NotificationItem {
                            id,
                            kind: NotificationKind::Battery,
                            title,
                            body,
                            progress,
                            ttl_ms: 2800,
                            created_ms: monotonic_ms(),
                            accent: None,
                        });
                    }
                    self.last_bt_connected = now_connected;
                    self.state.bluetooth_devices = devices;
                    self.state.revision = self.state.revision.wrapping_add(1);
                    dirty = true;
                }
                AppEvent::AudioDevicesUpdated(devices) => {
                    self.state.audio_devices = devices;
                    self.state.revision = self.state.revision.wrapping_add(1);
                    dirty = true;
                }
                AppEvent::AppSessionsUpdated(sessions) => {
                    self.state.app_sessions = sessions;
                    self.state.revision = self.state.revision.wrapping_add(1);
                    dirty = true;
                }
                AppEvent::LyricsUpdated(mut lyrics) => {
                    if !lyrics.lines.is_empty() {
                        let pos_ms = (self.state.media.interpolated_position_secs(monotonic_ms())
                            * 1000.0) as u64;
                        lyrics.active_index = lyrics.active_line_at(pos_ms);
                    }
                    self.state.lyrics = lyrics;
                    self.state.revision = self.state.revision.wrapping_add(1);
                    if self.state.mode == IslandMode::ExpandedMedia {
                        let target =
                            layout::target_for_mode(self.state.mode, &self.state, &self.cfg);
                        self.physics.set_target(&target);
                    }
                    dirty = true;
                }
                AppEvent::ShelfUpdated(items) => {
                    self.state.shelf_items = items;
                    save_shelf_items(&self.state.shelf_items);
                    self.state.revision = self.state.revision.wrapping_add(1);
                    dirty = true;
                }
                AppEvent::OcrResult(text) => {
                    let preview: String = text.lines().next().unwrap_or(&text).chars().take(64).collect();
                    let id = self.next_notif_id();
                    self.push_notification(NotificationItem {
                        id,
                        kind: NotificationKind::Clipboard,
                        title: if text.is_empty() {
                            "OCR".to_string()
                        } else {
                            "OCR Copied".to_string()
                        },
                        body: if preview.is_empty() {
                            "No text detected".to_string()
                        } else {
                            preview
                        },
                        progress: None,
                        ttl_ms: 2800,
                        created_ms: monotonic_ms(),
                        accent: None,
                    });
                }
                AppEvent::PickedColor(hex) => {
                    self.state.last_picked_color = Some(hex.clone());
                    let id = self.next_notif_id();
                    self.push_notification(NotificationItem {
                        id,
                        kind: NotificationKind::Clipboard,
                        title: "Color Picked".to_string(),
                        body: format!("{hex} copied"),
                        progress: None,
                        ttl_ms: 2200,
                        created_ms: monotonic_ms(),
                        accent: crate::model::ColorRgba::from_hex(&hex),
                    });
                }
                AppEvent::ScratchpadUpdated(text) => {
                    self.state.scratchpad_text = text;
                    self.state.revision = self.state.revision.wrapping_add(1);
                    dirty = true;
                }
                AppEvent::DndChanged(active) => {
                    self.state.dnd_active = active;
                    self.state.revision = self.state.revision.wrapping_add(1);
                    dirty = true;
                }
                AppEvent::Quit => {
                    return true;
                }
            }
        }
        if dirty {
            self.render_now();
            self.sync_anim_timer();
        }
        false
    }

    fn next_notif_id(&mut self) -> u64 {
        let id = self.next_notif_id;
        self.next_notif_id = self.next_notif_id.wrapping_add(1);
        id
    }

    fn next_clip_id(&mut self) -> u64 {
        let id = self.next_clip_id;
        self.next_clip_id = self.next_clip_id.wrapping_add(1);
        id
    }

    fn push_notification(&mut self, item: NotificationItem) {
        let ttl = item.ttl_ms.clamp(800, 12_000);
        let return_mode = if self.state.mode == IslandMode::Notification {
            self.state.prev_mode
        } else {
            self.state.mode
        };
        self.state.notification = Some(item);
        self.state.toast_count = self.state.toast_count.saturating_add(1);
        self.state.prev_mode = return_mode;
        unsafe {
            let _ = SetTimer(Some(self.hwnd), TIMER_NOTIFICATION, ttl, None);
        }
        if self.state.mode != IslandMode::Notification {
            self.set_mode(IslandMode::Notification, false);
        } else {
            self.render_now();
            self.sync_anim_timer();
        }
    }

    fn dismiss_notification(&mut self) {
        unsafe {
            let _ = KillTimer(Some(self.hwnd), TIMER_NOTIFICATION);
        }
        self.state.notification = None;
        if self.state.mode == IslandMode::Notification {
            let back = if self.state.prev_mode == IslandMode::Notification
                || self.state.prev_mode == IslandMode::Hidden
            {
                IslandMode::Compact
            } else {
                self.state.prev_mode
            };
            self.set_mode(back, false);
        }
    }

    fn dispatch_control(&mut self, id: ControlId, pt: PointF) {
        match id {
            ControlId::PillBody => {
                if self.state.mode == IslandMode::Compact {
                    let target = self.preferred_expand_mode();
                    self.set_mode(target, true);
                } else if self.state.mode == IslandMode::Notification {
                    self.dismiss_notification();
                }
            }
            ControlId::Tab(mode) => {
                self.set_mode(mode, true);
            }
            ControlId::MediaPrev => {
                self.physics.on_track_switch(-1);
                self.sensors.handle_command(&UserCommand::MediaPrev);
                self.sync_anim_timer();
            }
            ControlId::MediaPlayPause => {
                self.physics.pulse(0.45);
                self.sensors.handle_command(&UserCommand::MediaPlayPause);
                self.sync_anim_timer();
            }
            ControlId::MediaNext => {
                self.physics.on_track_switch(1);
                self.sensors.handle_command(&UserCommand::MediaNext);
                self.sync_anim_timer();
            }
            ControlId::MediaSeekBar => {
                if let Some(reg) = self.frame.hits.iter().find(|r| r.id == id) {
                    let norm = layout::normalized_slider_value(reg.rect, pt);
                    let secs = norm as f64 * self.state.media.duration_secs.max(0.0);
                    self.state.media.position_secs = secs;
                    self.state.media.timeline_updated_ms = monotonic_ms();
                    self.sensors.handle_command(&UserCommand::MediaSeek(secs));
                    self.render_now();
                }
            }
            ControlId::VolumeMute => {
                self.physics.pulse(0.35);
                self.sensors.handle_command(&UserCommand::ToggleMute);
                self.sync_anim_timer();
            }
            ControlId::VolumeSlider => {
                if let Some(reg) = self.frame.hits.iter().find(|r| r.id == id) {
                    let norm = layout::normalized_slider_value(reg.rect, pt);
                    self.state.audio.volume = norm;
                    self.sensors.handle_command(&UserCommand::SetVolume(norm));
                    self.render_now();
                }
            }
            ControlId::TimerStartPause => {
                let now = monotonic_ms();
                if self.state.timer.running {
                    let cur = self.state.timer.display_secs(now);
                    if self.state.timer.is_stopwatch {
                        self.state.timer.elapsed_secs = cur;
                    } else {
                        self.state.timer.remaining_secs = cur;
                    }
                    self.state.timer.running = false;
                } else {
                    if !self.state.timer.is_stopwatch && self.state.timer.remaining_secs <= 0.1 {
                        self.state.timer.remaining_secs = self.state.timer.duration_secs;
                    }
                    self.state.timer.last_tick_ms = now;
                    self.state.timer.running = true;
                }
                self.sync_countdown_timer();
                self.render_now();
                self.sync_anim_timer();
            }
            ControlId::TimerReset => {
                self.state.timer.running = false;
                self.state.timer.elapsed_secs = 0.0;
                self.state.timer.remaining_secs = self.state.timer.duration_secs;
                self.state.timer.last_tick_ms = monotonic_ms();
                self.sync_countdown_timer();
                self.render_now();
                self.sync_anim_timer();
            }
            ControlId::TimerPreset(secs) => {
                self.state.timer.running = false;
                self.state.timer.is_stopwatch = false;
                self.state.timer.duration_secs = secs as f64;
                self.state.timer.remaining_secs = secs as f64;
                self.state.timer.last_tick_ms = monotonic_ms();
                self.sync_countdown_timer();
                self.physics.pulse(0.35);
                self.render_now();
                self.sync_anim_timer();
            }
            ControlId::ClipboardCopy(idx) => {
                if let Some(entry) = self.state.clipboard.get(idx) {
                    let text = entry.full_text.clone();
                    let preview = entry.preview.clone();
                    self.sensors
                        .handle_command(&UserCommand::CopyToClipboard(text));
                    let id = self.next_notif_id();
                    self.push_notification(NotificationItem {
                        id,
                        kind: NotificationKind::Clipboard,
                        title: "Copied".to_string(),
                        body: preview,
                        progress: None,
                        ttl_ms: 1500,
                        created_ms: monotonic_ms(),
                        accent: None,
                    });
                }
            }
            ControlId::ClipboardClear => {
                self.state.clipboard.clear();
                let _ = config::save_clipboard_history(
                    &config::clipboard_history_path(),
                    &self.state.clipboard,
                );
                self.render_now();
            }
            ControlId::LauncherRun(idx) => {
                if let Some(item) = self.state.launcher.get(idx) {
                    let cmd = item.command.clone();
                    self.sensors.handle_command(&UserCommand::LaunchCommand(cmd));
                    self.state.expanded_pinned = false;
                    self.set_mode(IslandMode::Compact, true);
                }
            }
            ControlId::PinToggle => {
                self.state.expanded_pinned = !self.state.expanded_pinned;
                self.apply_zorder_and_clickthrough();
                self.render_now();
            }
            ControlId::OpenSettings => {
                self.settings
                    .open(&self.cfg, &self.monitors, autostart::is_enabled());
            }
            ControlId::CloseOverlay => {
                self.state.expanded_pinned = false;
                self.set_mode(IslandMode::Compact, true);
            }
            ControlId::NotificationDismiss => {
                self.dismiss_notification();
            }
            ControlId::AudioDeviceSelect(idx) => {
                if let Some(dev) = self.state.audio_devices.get(idx) {
                    let id = dev.id.clone();
                    self.physics.pulse(0.35);
                    self.sensors.handle_command(&UserCommand::SetAudioDevice(id));
                    self.sync_anim_timer();
                }
            }
            ControlId::AppVolumeSlider(idx) => {
                if let Some(reg) = self.frame.hits.iter().find(|r| r.id == id)
                    && let Some(sess) = self.state.app_sessions.get_mut(idx)
                {
                    let norm = layout::normalized_slider_value(reg.rect, pt);
                    sess.volume = norm;
                    let sid = sess.id.clone();
                    self.sensors
                        .handle_command(&UserCommand::SetAppVolume { id: sid, volume: norm });
                    self.render_now();
                }
            }
            ControlId::AppMuteToggle(idx) => {
                if let Some(sess) = self.state.app_sessions.get_mut(idx) {
                    sess.muted = !sess.muted;
                    let sid = sess.id.clone();
                    self.physics.pulse(0.25);
                    self.sensors.handle_command(&UserCommand::ToggleAppMute(sid));
                    self.render_now();
                    self.sync_anim_timer();
                }
            }
            ControlId::ShelfOpen(idx) => {
                if let Some(item) = self.state.shelf_items.get(idx) {
                    let path = item.path.clone();
                    self.sensors.handle_command(&UserCommand::OpenShelfItem(path));
                }
            }
            ControlId::ShelfReveal(idx) => {
                if let Some(item) = self.state.shelf_items.get(idx) {
                    let path = item.path.clone();
                    self.sensors.handle_command(&UserCommand::RevealShelfItem(path));
                }
            }
            ControlId::ShelfRemove(idx) => {
                if idx < self.state.shelf_items.len() {
                    self.state.shelf_items.remove(idx);
                    save_shelf_items(&self.state.shelf_items);
                    self.state.revision = self.state.revision.wrapping_add(1);
                    self.render_now();
                }
            }
            ControlId::ShelfClear => {
                self.state.shelf_items.clear();
                save_shelf_items(&self.state.shelf_items);
                self.state.revision = self.state.revision.wrapping_add(1);
                self.render_now();
            }
            ControlId::UtilLock => {
                self.sensors.handle_command(&UserCommand::SystemLock);
            }
            ControlId::UtilSleep => {
                self.sensors.handle_command(&UserCommand::SystemSleep);
            }
            ControlId::UtilDnd => {
                self.physics.pulse(0.35);
                self.sensors.handle_command(&UserCommand::ToggleDnd);
                self.sync_anim_timer();
            }
            ControlId::UtilColorPicker => {
                self.sensors.handle_command(&UserCommand::StartColorPicker);
            }
            ControlId::UtilOcr => {
                self.sensors.handle_command(&UserCommand::StartRegionOcr);
            }
            ControlId::LyricsToggle => {
                self.lyrics_enabled = !self.lyrics_enabled;
                if self.lyrics_enabled && self.cfg.modules.lyrics && self.state.media.has_media() {
                    let req = UserCommand::FetchLyrics {
                        title: self.state.media.title.clone(),
                        artist: self.state.media.artist.clone(),
                        album: self.state.media.album.clone(),
                        duration_secs: self.state.media.duration_secs,
                    };
                    self.sensors.handle_command(&req);
                } else {
                    self.state.lyrics = crate::model::LyricsState::default();
                }
                self.physics.pulse(0.30);
                self.render_now();
                self.sync_anim_timer();
            }
            ControlId::PomodoroToggle => {
                self.state.pomodoro.enabled = !self.state.pomodoro.enabled;
                if self.state.pomodoro.enabled {
                    self.state.pomodoro.phase = PomodoroPhase::Work;
                    let secs = (self.state.pomodoro.work_mins.max(1) * 60) as f64;
                    self.state.timer.is_stopwatch = false;
                    self.state.timer.running = false;
                    self.state.timer.duration_secs = secs;
                    self.state.timer.remaining_secs = secs;
                    self.state.timer.label = "Focus".to_string();
                }
                self.sync_countdown_timer();
                self.physics.pulse(0.35);
                self.render_now();
                self.sync_anim_timer();
            }
            ControlId::PomodoroSkip => {
                self.advance_pomodoro_phase(false);
            }
            ControlId::ScratchpadInput => {
                if self.notes_editing {
                    self.exit_notes_edit(true);
                } else {
                    self.enter_notes_edit();
                }
            }
            ControlId::ScratchpadCopy => {
                if !self.state.scratchpad_text.is_empty() {
                    let text = self.state.scratchpad_text.clone();
                    self.sensors
                        .handle_command(&UserCommand::CopyToClipboard(text));
                    let id = self.next_notif_id();
                    self.push_notification(NotificationItem {
                        id,
                        kind: NotificationKind::Clipboard,
                        title: "Notes Copied".to_string(),
                        body: format!("{} chars", self.state.scratchpad_text.chars().count()),
                        progress: None,
                        ttl_ms: 1500,
                        created_ms: monotonic_ms(),
                        accent: None,
                    });
                }
            }
            ControlId::ScratchpadClear => {
                self.state.scratchpad_text.clear();
                self.notes_dirty_save = false;
                unsafe {
                    let _ = KillTimer(Some(self.hwnd), TIMER_NOTES_SAVE);
                }
                self.sensors
                    .handle_command(&UserCommand::SaveScratchpad(String::new()));
                self.render_now();
            }
        }
    }

    fn enter_notes_edit(&mut self) {
        if self.notes_editing || self.state.mode != IslandMode::Notes {
            return;
        }
        self.notes_editing = true;
        unsafe {
            let _ = KillTimer(Some(self.hwnd), TIMER_COLLAPSE);
            let ex = GetWindowLongPtrW(self.hwnd, GWL_EXSTYLE);
            if (ex & (WS_EX_NOACTIVATE.0 as isize)) != 0 {
                SetWindowLongPtrW(self.hwnd, GWL_EXSTYLE, ex & !(WS_EX_NOACTIVATE.0 as isize));
            }
            let _ = SetForegroundWindow(self.hwnd);
            let _ = SetFocus(Some(self.hwnd));
        }
        self.physics.pulse(0.22);
        self.render_now();
        self.sync_anim_timer();
    }

    fn exit_notes_edit(&mut self, flush_save: bool) {
        if !self.notes_editing {
            return;
        }
        self.notes_editing = false;
        unsafe {
            let ex = GetWindowLongPtrW(self.hwnd, GWL_EXSTYLE);
            if (ex & (WS_EX_NOACTIVATE.0 as isize)) == 0 {
                SetWindowLongPtrW(self.hwnd, GWL_EXSTYLE, ex | (WS_EX_NOACTIVATE.0 as isize));
            }
        }
        if flush_save && self.notes_dirty_save {
            self.flush_notes_save();
        }
        self.render_now();
        self.sync_anim_timer();
    }

    fn schedule_notes_save(&mut self) {
        self.notes_dirty_save = true;
        unsafe {
            let _ = SetTimer(Some(self.hwnd), TIMER_NOTES_SAVE, 400, None);
        }
    }

    fn flush_notes_save(&mut self) {
        unsafe {
            let _ = KillTimer(Some(self.hwnd), TIMER_NOTES_SAVE);
        }
        self.notes_dirty_save = false;
        let saved = self.state.scratchpad_text.clone();
        self.sensors
            .handle_command(&UserCommand::SaveScratchpad(saved));
    }

    fn on_note_char(&mut self, code_unit: u32) {
        if !self.notes_editing || self.state.mode != IslandMode::Notes {
            return;
        }
        match apply_note_char(&mut self.state.scratchpad_text, code_unit) {
            NoteKeyAction::None => {}
            NoteKeyAction::Changed => {
                self.state.revision = self.state.revision.wrapping_add(1);
                self.schedule_notes_save();
                self.render_now();
            }
            NoteKeyAction::ExitEdit => {
                self.exit_notes_edit(true);
            }
            NoteKeyAction::Paste => {
                let clip = read_live_clipboard_text(self.hwnd)
                    .or_else(|| self.state.clipboard.first().map(|e| e.full_text.clone()));
                if let Some(s) = clip {
                    let normalized = s.replace("\r\n", "\n").replace('\r', "\n");
                    let avail = MAX_NOTE_CHARS.saturating_sub(self.state.scratchpad_text.chars().count());
                    if avail > 0 && !normalized.is_empty() {
                        let snippet: String = normalized.chars().take(avail).collect();
                        self.state.scratchpad_text.push_str(&snippet);
                        self.state.revision = self.state.revision.wrapping_add(1);
                        self.schedule_notes_save();
                        self.render_now();
                    }
                }
            }
            NoteKeyAction::Copy => {
                if !self.state.scratchpad_text.is_empty() {
                    let text = self.state.scratchpad_text.clone();
                    self.sensors
                        .handle_command(&UserCommand::CopyToClipboard(text));
                }
            }
            NoteKeyAction::Cut => {
                if !self.state.scratchpad_text.is_empty() {
                    let text = std::mem::take(&mut self.state.scratchpad_text);
                    self.sensors
                        .handle_command(&UserCommand::CopyToClipboard(text));
                    self.state.revision = self.state.revision.wrapping_add(1);
                    self.flush_notes_save();
                    self.render_now();
                }
            }
        }
    }

    fn on_note_keydown(&mut self, vk: u32) {
        if !self.notes_editing || self.state.mode != IslandMode::Notes {
            return;
        }
        if vk == VK_ESCAPE.0 as u32 {
            self.exit_notes_edit(true);
        }
    }

    fn advance_pomodoro_phase(&mut self, notify: bool) {
        let next_phase = match self.state.pomodoro.phase {
            PomodoroPhase::Work => {
                self.state.pomodoro.completed_sessions =
                    self.state.pomodoro.completed_sessions.saturating_add(1);
                if self.state.pomodoro.completed_sessions.is_multiple_of(4) {
                    PomodoroPhase::LongBreak
                } else {
                    PomodoroPhase::ShortBreak
                }
            }
            PomodoroPhase::ShortBreak | PomodoroPhase::LongBreak => PomodoroPhase::Work,
        };
        let mins = match next_phase {
            PomodoroPhase::Work => self.state.pomodoro.work_mins,
            PomodoroPhase::ShortBreak => self.state.pomodoro.short_break_mins,
            PomodoroPhase::LongBreak => self.state.pomodoro.long_break_mins,
        };
        let secs = (mins.max(1) * 60) as f64;
        self.state.pomodoro.enabled = true;
        self.state.pomodoro.phase = next_phase;
        self.state.timer.running = false;
        self.state.timer.is_stopwatch = false;
        self.state.timer.duration_secs = secs;
        self.state.timer.remaining_secs = secs;
        self.state.timer.label = next_phase.label().to_string();
        self.state.timer.last_tick_ms = monotonic_ms();
        self.sync_countdown_timer();
        self.physics.pulse(0.65);
        if notify {
            let id = self.next_notif_id();
            self.push_notification(NotificationItem {
                id,
                kind: NotificationKind::TimerDone,
                title: format!("{} Ready", next_phase.label()),
                body: format!("{mins} min session queued"),
                progress: Some(1.0),
                ttl_ms: 4000,
                created_ms: monotonic_ms(),
                accent: None,
            });
        } else {
            self.render_now();
            self.sync_anim_timer();
        }
    }

    fn on_drop_files(&mut self, hdrop: HDROP) {
        if !self.cfg.modules.file_shelf {
            unsafe {
                DragFinish(hdrop);
            }
            return;
        }
        let count = unsafe { DragQueryFileW(hdrop, u32::MAX, None) };
        let mut added = false;
        for i in 0..count {
            let len = unsafe { DragQueryFileW(hdrop, i, None) };
            if len == 0 {
                continue;
            }
            let mut buf = vec![0u16; len as usize + 1];
            let copied = unsafe { DragQueryFileW(hdrop, i, Some(&mut buf)) };
            if copied == 0 {
                continue;
            }
            let full = String::from_utf16_lossy(&buf[..copied as usize]);
            if self.state.shelf_items.iter().any(|e| e.path.eq_ignore_ascii_case(&full)) {
                continue;
            }
            let p = std::path::Path::new(&full);
            let name = p
                .file_name()
                .map(|n| n.to_string_lossy().to_string())
                .unwrap_or_else(|| full.clone());
            let is_dir = p.is_dir();
            self.state.shelf_items.insert(
                0,
                ShelfItem {
                    path: full,
                    name,
                    is_dir,
                },
            );
            added = true;
        }
        unsafe {
            DragFinish(hdrop);
        }
        if added {
            self.state.shelf_items.truncate(16);
            save_shelf_items(&self.state.shelf_items);
            self.state.revision = self.state.revision.wrapping_add(1);
            self.physics.pulse(0.45);
            if self.state.mode == IslandMode::Compact {
                self.set_mode(IslandMode::Shelf, true);
            } else {
                self.render_now();
                self.sync_anim_timer();
            }
        }
    }

    fn on_timer(&mut self, id: usize) {
        match id {
            TIMER_ANIM => {
                let now = monotonic_ms();
                let dt = (now.saturating_sub(self.last_anim_ms) as f32 / 1000.0).clamp(0.001, 0.05);
                self.last_anim_ms = now;
                self.state.now_ms = now;
                if self.state.media.is_playing() && !self.state.lyrics.lines.is_empty() {
                    let pos_ms = (self.state.media.interpolated_position_secs(now) * 1000.0) as u64;
                    self.state.lyrics.active_index = self.state.lyrics.active_line_at(pos_ms);
                }
                let _still = self.physics.tick(dt, &self.state);
                self.render_now();
                self.sync_anim_timer();
            }
            TIMER_POINTER_FRAME => {
                unsafe {
                    let _ = KillTimer(Some(self.hwnd), TIMER_POINTER_FRAME);
                }
                self.pointer_frame_timer_on = false;
                if self.pointer_render_pending {
                    self.pointer_render_pending = false;
                    self.render_now();
                    self.sync_anim_timer();
                }
            }
            TIMER_HOVER_EXPAND => {
                unsafe {
                    let _ = KillTimer(Some(self.hwnd), TIMER_HOVER_EXPAND);
                }
                if self.state.hovering
                    && self.cfg.behavior.expand_on_hover
                    && self.state.mode == IslandMode::Compact
                {
                    let target = self.preferred_expand_mode();
                    self.set_mode(target, false);
                }
            }
            TIMER_COLLAPSE => {
                unsafe {
                    let _ = KillTimer(Some(self.hwnd), TIMER_COLLAPSE);
                }
                if !self.state.hovering
                    && !self.state.expanded_pinned
                    && !self.notes_editing
                    && self.state.mode.is_expanded()
                    && self.state.mode != IslandMode::Notification
                {
                    self.set_mode(IslandMode::Compact, false);
                }
            }
            TIMER_NOTES_SAVE => {
                self.flush_notes_save();
            }
            TIMER_AUDIO_HUD => {
                unsafe {
                    let _ = KillTimer(Some(self.hwnd), TIMER_AUDIO_HUD);
                }
                self.state.audio_hud_until_ms = 0;
                self.render_now();
            }
            TIMER_NOTIFICATION => {
                self.dismiss_notification();
            }
            TIMER_CLOCK => {
                let (txt, _) =
                    format_local_clock(self.cfg.behavior.clock_24h, self.cfg.behavior.show_seconds);
                self.state.compact_clock = txt;
                self.sync_clock_timer();
                if self.state.mode == IslandMode::Compact {
                    self.render_now();
                }
            }
            TIMER_COUNTDOWN_DONE => {
                unsafe {
                    let _ = KillTimer(Some(self.hwnd), TIMER_COUNTDOWN_DONE);
                }
                self.state.timer.running = false;
                self.state.timer.remaining_secs = 0.0;
                if self.state.pomodoro.enabled {
                    self.advance_pomodoro_phase(true);
                } else {
                    self.physics.pulse(0.9);
                    let id = self.next_notif_id();
                    let label = self.state.timer.label.clone();
                    self.push_notification(NotificationItem {
                        id,
                        kind: NotificationKind::TimerDone,
                        title: "Timer Complete".to_string(),
                        body: label,
                        progress: Some(1.0),
                        ttl_ms: 4500,
                        created_ms: monotonic_ms(),
                        accent: None,
                    });
                }
            }
            _ => {}
        }
    }

    fn on_mouse_move(&mut self, x: i32, y: i32) {
        let same_cursor = self.last_pointer_px == Some((x, y));
        if same_cursor && self.dragging_slider.is_none() && !self.dragging_pill {
            return;
        }

        let pt = PointF::new(x as f32, y as f32);
        self.state.cursor_local = Some(pt);

        if !self.tracking_leave {
            let mut tme = TRACKMOUSEEVENT {
                cbSize: size_of::<TRACKMOUSEEVENT>() as u32,
                dwFlags: TME_LEAVE,
                hwndTrack: self.hwnd,
                dwHoverTime: 0,
            };
            unsafe {
                let _ = TrackMouseEvent(&mut tme);
            }
            self.tracking_leave = true;
        }

        // Active slider drag scrubbing.
        if let Some(slider_id) = self.dragging_slider {
            self.last_pointer_px = Some((x, y));
            if let Some(reg) = self.frame.hits.iter().find(|r| r.id == slider_id) {
                let norm = layout::normalized_slider_value(reg.rect, pt);
                match slider_id {
                    ControlId::VolumeSlider => {
                        if (norm - self.state.audio.volume).abs() >= 0.002 {
                            self.state.audio.volume = norm;
                            self.sensors.handle_command(&UserCommand::SetVolume(norm));
                            self.request_pointer_render();
                        }
                    }
                    ControlId::MediaSeekBar => {
                        let secs = norm as f64 * self.state.media.duration_secs.max(0.0);
                        if (secs - self.state.media.position_secs).abs() >= 0.05 {
                            self.state.media.position_secs = secs;
                            self.state.media.timeline_updated_ms = monotonic_ms();
                            self.sensors.handle_command(&UserCommand::MediaSeek(secs));
                            self.request_pointer_render();
                        }
                    }
                    ControlId::AppVolumeSlider(idx) => {
                        if let Some(sess) = self.state.app_sessions.get_mut(idx)
                            && (norm - sess.volume).abs() >= 0.005
                        {
                            sess.volume = norm;
                            let sid = sess.id.clone();
                            self.sensors
                                .handle_command(&UserCommand::SetAppVolume { id: sid, volume: norm });
                            self.request_pointer_render();
                        }
                    }
                    _ => {}
                }
            }
            return;
        }

        // Active liquid pull/drag gesture.
        if self.dragging_pill
            && let Some(cur_scr) = current_cursor_px()
        {
            self.last_pointer_px = Some((x, y));
            let dpi_scale = self.state.active_monitor.dpi_scale();
            let dx_l = (cur_scr.x - self.drag_origin_screen.x) / dpi_scale;
            let dy_l = (cur_scr.y - self.drag_origin_screen.y) / dpi_scale;
            if dx_l.hypot(dy_l) > 4.0 {
                self.drag_exceeded = true;
            }
            if self.drag_exceeded {
                self.physics.set_drag(dx_l, dy_l);
                self.sync_anim_timer();
            }
            return;
        }

        let inside = layout::point_in_rounded_rect(self.frame.pill_rect_px, self.frame.corner_radius_px, pt);
        let prev_hover = self.state.hovering;
        let hover_hit = if inside {
            layout::hit_test(&self.frame, pt)
        } else {
            None
        };
        let moved_px = match self.last_pointer_px {
            Some((px, py)) => ((x - px) as f32).hypot((y - py) as f32),
            None => 999.0,
        };
        if inside == prev_hover && hover_hit == self.last_hover_hit && moved_px < 2.0 {
            return;
        }
        self.last_pointer_px = Some((x, y));
        self.last_hover_hit = hover_hit;

        let cursor_norm = if !self.frame.pill_rect_px.is_empty() {
            let c = self.frame.pill_rect_px.center();
            Some(PointF::new(
                (pt.x - c.x) / (self.frame.pill_rect_px.width * 0.5).max(1.0),
                (pt.y - c.y) / (self.frame.pill_rect_px.height * 0.5).max(1.0),
            ))
        } else {
            None
        };

        self.state.hovering = inside;
        self.physics.set_hover(inside, cursor_norm);

        if inside {
            unsafe {
                let _ = KillTimer(Some(self.hwnd), TIMER_COLLAPSE);
            }
            if !prev_hover && self.state.mode == IslandMode::Compact && self.cfg.behavior.expand_on_hover {
                unsafe {
                    let _ = SetTimer(
                        Some(self.hwnd),
                        TIMER_HOVER_EXPAND,
                        self.cfg.physics.hover_expand_delay_ms.max(20),
                        None,
                    );
                }
            }
        } else if prev_hover {
            unsafe {
                let _ = KillTimer(Some(self.hwnd), TIMER_HOVER_EXPAND);
            }
            if !self.state.expanded_pinned
                && self.state.mode.is_expanded()
                && self.state.mode != IslandMode::Notification
            {
                unsafe {
                    let _ = SetTimer(
                        Some(self.hwnd),
                        TIMER_COLLAPSE,
                        self.cfg.physics.collapse_delay_ms.max(60),
                        None,
                    );
                }
            }
        }
        // Coalesced pointer-driven Fresnel redraws paced to configured FPS cap.
        if inside || prev_hover {
            self.request_pointer_render();
            self.sync_anim_timer();
        }
    }

    fn on_mouse_leave(&mut self) {
        let prev_hover = self.state.hovering;
        self.tracking_leave = false;
        self.state.hovering = false;
        self.state.cursor_local = None;
        self.last_pointer_px = None;
        self.last_hover_hit = None;
        self.physics.set_hover(false, None);
        unsafe {
            let _ = KillTimer(Some(self.hwnd), TIMER_HOVER_EXPAND);
        }
        if !self.state.expanded_pinned
            && !self.notes_editing
            && self.state.mode.is_expanded()
            && self.state.mode != IslandMode::Notification
        {
            unsafe {
                let _ = SetTimer(
                    Some(self.hwnd),
                    TIMER_COLLAPSE,
                    self.cfg.physics.collapse_delay_ms.max(60),
                    None,
                );
            }
        }
        self.apply_zorder_and_clickthrough();
        if prev_hover {
            self.request_pointer_render();
        }
        self.sync_anim_timer();
    }

    fn on_lbutton_down(&mut self, x: i32, y: i32) {
        let pt = PointF::new(x as f32, y as f32);
        let hit = layout::hit_test(&self.frame, pt);
        if self.notes_editing
            && !matches!(
                hit,
                Some(ControlId::ScratchpadInput)
                    | Some(ControlId::ScratchpadCopy)
                    | Some(ControlId::ScratchpadClear)
            )
        {
            self.exit_notes_edit(true);
        }
        self.pressed_control = hit;
        self.state.pressed_control = hit;
        if let Some(id) = hit {
            unsafe {
                let _ = SetCapture(self.hwnd);
            }
            self.physics.set_pressed(true);
            match id {
                ControlId::VolumeSlider | ControlId::MediaSeekBar | ControlId::AppVolumeSlider(_) => {
                    self.dragging_slider = Some(id);
                    self.dispatch_control(id, pt);
                }
                ControlId::PillBody => {
                    self.dragging_pill = true;
                    self.drag_exceeded = false;
                    self.drag_origin_screen = current_cursor_px().unwrap_or(pt);
                }
                _ => {}
            }
            self.sync_anim_timer();
        }
    }

    fn on_lbutton_up(&mut self, x: i32, y: i32) {
        unsafe {
            let _ = ReleaseCapture();
        }
        let pt = PointF::new(x as f32, y as f32);
        self.physics.set_pressed(false);
        let pressed = self.pressed_control.take();
        self.state.pressed_control = None;
        self.dragging_slider = None;

        if self.dragging_pill {
            self.dragging_pill = false;
            if self.drag_exceeded {
                self.drag_exceeded = false;
                match self.physics.release_drag(26.0) {
                    DragSnapOutcome::Expand => {
                        let target = self.preferred_expand_mode();
                        self.set_mode(target, true);
                    }
                    DragSnapOutcome::Collapse => {
                        self.state.expanded_pinned = false;
                        self.set_mode(IslandMode::Compact, true);
                    }
                    DragSnapOutcome::Hold => {
                        self.sync_anim_timer();
                    }
                }
                return;
            }
            let _ = self.physics.release_drag(26.0);
        }

        let released = layout::hit_test(&self.frame, pt);
        if let Some(id) = released
            && Some(id) == pressed
            && !matches!(
                id,
                ControlId::VolumeSlider | ControlId::MediaSeekBar | ControlId::AppVolumeSlider(_)
            )
        {
            self.dispatch_control(id, pt);
        }
        self.sync_anim_timer();
    }

    fn on_wheel(&mut self, delta: i16) {
        if !self.cfg.modules.audio {
            return;
        }
        let step = (delta as f32 / 120.0) * 0.05;
        let next = (self.state.audio.volume + step).clamp(0.0, 1.0);
        self.state.audio.volume = next;
        self.physics.on_volume_change(step);
        self.sensors.handle_command(&UserCommand::SetVolume(next));
        let dur = self.cfg.behavior.audio_hud_duration_ms;
        self.state.audio_hud_until_ms = monotonic_ms() + dur as u64;
        unsafe {
            let _ = SetTimer(Some(self.hwnd), TIMER_AUDIO_HUD, dur, None);
        }
        self.render_now();
        self.sync_anim_timer();
    }

    fn shutdown(&mut self) {
        if self.shut_down {
            return;
        }
        self.shut_down = true;
        if self.notes_dirty_save {
            self.flush_notes_save();
        }
        let _ = config::save_clipboard_history(
            &config::clipboard_history_path(),
            &self.state.clipboard,
        );
        unsafe {
            let _ = RemoveClipboardFormatListener(self.hwnd);
            for id in [
                TIMER_ANIM,
                TIMER_HOVER_EXPAND,
                TIMER_COLLAPSE,
                TIMER_AUDIO_HUD,
                TIMER_NOTIFICATION,
                TIMER_CLOCK,
                TIMER_COUNTDOWN_DONE,
                TIMER_POINTER_FRAME,
                TIMER_NOTES_SAVE,
            ] {
                let _ = KillTimer(Some(self.hwnd), id);
            }
        }
        if let Some(mut w) = self.watcher.take() {
            w.stop();
        }
        self.settings.close();
        if let Some(mut t) = self.tray.take() {
            t.shutdown();
        }
        self.sensors.shutdown();
        if !self.backdrop_hwnd.is_invalid() {
            unsafe {
                let _ = DestroyWindow(self.backdrop_hwnd);
            }
            self.backdrop_hwnd = HWND::default();
        }
    }
}

thread_local! {
    static ACTIVE_RUNTIME: RefCell<Option<Box<AppRuntime>>> = const { RefCell::new(None) };
}

static PENDING_EVENTS: AtomicBool = AtomicBool::new(false);
static PENDING_DISPLAY: AtomicBool = AtomicBool::new(false);
static PENDING_OPEN_SETTINGS: AtomicBool = AtomicBool::new(false);
static PENDING_CLIPBOARD: AtomicBool = AtomicBool::new(false);

unsafe extern "system" fn backdrop_wnd_proc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) }
}

#[inline]
fn signed_loword(v: usize) -> i32 {
    (v & 0xFFFF) as u16 as i16 as i32
}

#[inline]
fn signed_hiword(v: usize) -> i32 {
    ((v >> 16) & 0xFFFF) as u16 as i16 as i32
}

unsafe extern "system" fn pill_wnd_proc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    if msg == WM_DESTROY {
        ACTIVE_RUNTIME.with(|cell| {
            if let Ok(mut guard) = cell.try_borrow_mut()
                && let Some(ref mut rt) = *guard
            {
                rt.shutdown();
            }
        });
        unsafe {
            PostQuitMessage(0);
        }
        return LRESULT(0);
    }
    if msg == WM_NCDESTROY {
        unsafe {
            SetWindowLongPtrW(hwnd, GWLP_USERDATA, 0);
        }
        return unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) };
    }

    // Fast path: never touch `ACTIVE_RUNTIME` for messages we do not handle.
    if !matches!(
        msg,
        WM_APP_EVENT
            | WM_APP_TRAY
            | WM_APP_OPEN_SETTINGS
            | WM_TIMER
            | WM_MOUSEMOVE
            | WM_MOUSELEAVE
            | WM_LBUTTONDOWN
            | WM_LBUTTONUP
            | WM_RBUTTONUP
            | WM_MOUSEWHEEL
            | WM_CLIPBOARDUPDATE
            | WM_POWERBROADCAST
            | WM_DISPLAYCHANGE
            | WM_DPICHANGED
            | WM_DROPFILES
            | WM_CHAR
            | WM_KEYDOWN
            | WM_KILLFOCUS
    ) {
        return unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) };
    }

    let mut should_quit = false;
    let mut deferred_open_settings = false;
    let mut handled = false;

    ACTIVE_RUNTIME.with(|cell| {
        let Ok(mut borrow) = cell.try_borrow_mut() else {
            // Re-entrant Win32 dispatch while outer handler holds `ACTIVE_RUNTIME`:
            // coalesce safely via atomics instead of panicking across `extern "system"`.
            match msg {
                WM_APP_EVENT => PENDING_EVENTS.store(true, Ordering::Release),
                WM_DISPLAYCHANGE => PENDING_DISPLAY.store(true, Ordering::Release),
                WM_APP_OPEN_SETTINGS => PENDING_OPEN_SETTINGS.store(true, Ordering::Release),
                WM_CLIPBOARDUPDATE => PENDING_CLIPBOARD.store(true, Ordering::Release),
                _ => {}
            }
            handled = true;
            return;
        };
        let Some(ref mut rt) = *borrow else {
            return;
        };
        handled = match msg {
            WM_APP_EVENT => {
                if rt.drain_events() {
                    should_quit = true;
                }
                true
            }
            WM_APP_TRAY => {
                if let Some(ref mut tray) = rt.tray {
                    tray.handle_message(msg, wparam.0, lparam.0)
                } else {
                    false
                }
            }
            WM_APP_OPEN_SETTINGS => {
                rt.settings
                    .open(&rt.cfg, &rt.monitors, autostart::is_enabled());
                true
            }
            WM_TIMER => {
                rt.on_timer(wparam.0);
                true
            }
            WM_MOUSEMOVE => {
                rt.on_mouse_move(signed_loword(lparam.0 as usize), signed_hiword(lparam.0 as usize));
                true
            }
            WM_MOUSELEAVE => {
                rt.on_mouse_leave();
                true
            }
            WM_LBUTTONDOWN => {
                rt.on_lbutton_down(signed_loword(lparam.0 as usize), signed_hiword(lparam.0 as usize));
                true
            }
            WM_LBUTTONUP => {
                rt.on_lbutton_up(signed_loword(lparam.0 as usize), signed_hiword(lparam.0 as usize));
                true
            }
            WM_RBUTTONUP => {
                rt.settings
                    .open(&rt.cfg, &rt.monitors, autostart::is_enabled());
                true
            }
            WM_MOUSEWHEEL => {
                let delta = ((wparam.0 >> 16) & 0xFFFF) as u16 as i16;
                rt.on_wheel(delta);
                true
            }
            WM_CLIPBOARDUPDATE => {
                rt.sensors.on_clipboard_update();
                true
            }
            WM_POWERBROADCAST => {
                rt.sensors.on_power_broadcast(wparam.0);
                true
            }
            WM_DISPLAYCHANGE => {
                rt.sink.emit(AppEvent::DisplayChanged);
                true
            }
            WM_DPICHANGED => {
                let new_dpi = (wparam.0 & 0xFFFF) as u32;
                if new_dpi >= 48 {
                    rt.state.active_monitor.dpi = new_dpi;
                    rt.renderer.clear_caches();
                    rt.render_now();
                }
                true
            }
            WM_DROPFILES => {
                rt.on_drop_files(HDROP(wparam.0 as *mut c_void));
                true
            }
            WM_CHAR => {
                rt.on_note_char(wparam.0 as u32);
                true
            }
            WM_KEYDOWN => {
                rt.on_note_keydown(wparam.0 as u32);
                true
            }
            WM_KILLFOCUS => {
                if rt.notes_editing {
                    rt.exit_notes_edit(true);
                }
                true
            }
            _ => false,
        };

        // Drain any events that arrived re-entrantly (e.g. during a modal tray menu).
        if !should_quit {
            if PENDING_CLIPBOARD.swap(false, Ordering::AcqRel) {
                rt.sensors.on_clipboard_update();
            }
            if PENDING_DISPLAY.swap(false, Ordering::AcqRel) {
                rt.sink.emit(AppEvent::DisplayChanged);
            }
            while PENDING_EVENTS.swap(false, Ordering::AcqRel) {
                if rt.drain_events() {
                    should_quit = true;
                    break;
                }
            }
            if PENDING_OPEN_SETTINGS.swap(false, Ordering::AcqRel) {
                deferred_open_settings = true;
            }
        }
    });

    if should_quit {
        unsafe {
            let _ = DestroyWindow(hwnd);
        }
        return LRESULT(0);
    }
    if deferred_open_settings {
        unsafe {
            let _ = PostMessageW(Some(hwnd), WM_APP_OPEN_SETTINGS, WPARAM(0), LPARAM(0));
        }
    }

    if handled {
        LRESULT(0)
    } else {
        unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) }
    }
}

/// Full runtime entry point: single-instance guard, Win32 host window, optional acrylic
/// backdrop, sensor hub, tray icon, live config watcher, and zero-idle-CPU message loop.
pub fn run() -> Result<(), String> {
    enable_per_monitor_v2_dpi();

    let Some(cli) = parse_cli() else {
        return Ok(());
    };

    if let Some(dir) = cli.render_previews {
        return render_previews(&dir);
    }

    if cli.reset_config {
        let mut fresh = Config::default();
        fresh.validate();
        let _ = config::save(&fresh);
    }

    // Single-instance guard.
    let _mutex = unsafe { CreateMutexW(None, true, MUTEX_NAME) };
    if unsafe { GetLastError() } == ERROR_ALREADY_EXISTS {
        if cli.open_settings {
            if let Ok(existing) = unsafe { FindWindowW(PILL_CLASS, PCWSTR::null()) }
                && !existing.is_invalid()
            {
                unsafe {
                    let _ = PostMessageW(Some(existing), WM_APP_OPEN_SETTINGS, WPARAM(0), LPARAM(0));
                }
            }
        }
        return Ok(());
    }

    let (cfg, warnings) = config::load();
    for w in warnings {
        eprintln!("[rust-island] config warning: {w}");
    }

    let hinst: HINSTANCE = unsafe { GetModuleHandleW(None) }
        .map_err(|e| format!("GetModuleHandleW failed: {e}"))?
        .into();

    let cursor = unsafe { LoadCursorW(None, IDC_ARROW) }.ok();

    let backdrop_wc = WNDCLASSEXW {
        cbSize: size_of::<WNDCLASSEXW>() as u32,
        lpfnWndProc: Some(backdrop_wnd_proc),
        hInstance: hinst,
        hCursor: cursor.unwrap_or_default(),
        lpszClassName: BACKDROP_CLASS,
        ..Default::default()
    };
    let pill_wc = WNDCLASSEXW {
        cbSize: size_of::<WNDCLASSEXW>() as u32,
        lpfnWndProc: Some(pill_wnd_proc),
        hInstance: hinst,
        hCursor: cursor.unwrap_or_default(),
        lpszClassName: PILL_CLASS,
        ..Default::default()
    };
    unsafe {
        RegisterClassExW(&backdrop_wc);
        RegisterClassExW(&pill_wc);
    }

    let top_flag = if cfg.behavior.always_on_top {
        WS_EX_TOPMOST
    } else {
        windows::Win32::UI::WindowsAndMessaging::WINDOW_EX_STYLE(0)
    };

    let backdrop_hwnd = unsafe {
        CreateWindowExW(
            WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE | WS_EX_TRANSPARENT | top_flag,
            BACKDROP_CLASS,
            w!(""),
            WS_POPUP,
            0,
            0,
            1,
            1,
            None,
            None,
            Some(hinst),
            None,
        )
    }
    .unwrap_or_default();

    let hwnd = unsafe {
        CreateWindowExW(
            WS_EX_LAYERED | WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE | top_flag,
            PILL_CLASS,
            w!("rust-island"),
            WS_POPUP,
            0,
            0,
            1,
            1,
            None,
            None,
            Some(hinst),
            None,
        )
    }
    .map_err(|e| format!("CreateWindowExW failed: {e}"))?;

    if let Err(e) = unsafe { AddClipboardFormatListener(hwnd) } {
        eprintln!("[rust-island] AddClipboardFormatListener failed: {e}");
    }
    unsafe {
        DragAcceptFiles(hwnd, true);
    }

    // Thread-safe wake bridge: push to `mpsc` and wake the UI thread with `PostMessageW`.
    let (tx, rx) = mpsc::channel::<AppEvent>();
    let hwnd_raw = hwnd.0 as isize;
    let sink = EventSink::new(move |event| {
        let _ = tx.send(event);
        if hwnd_raw != 0 {
            let h = HWND(hwnd_raw as *mut c_void);
            unsafe {
                let _ = PostMessageW(Some(h), WM_APP_EVENT, WPARAM(0), LPARAM(0));
            }
        }
    });

    let monitors = enumerate_monitors();
    let active_monitor =
        layout::select_monitor_or_default(&monitors, cfg.layout.monitor, current_cursor_px());
    let start_mode = if cfg.behavior.start_hidden {
        IslandMode::Hidden
    } else {
        IslandMode::Compact
    };
    let (clock_txt, _) = format_local_clock(cfg.behavior.clock_24h, cfg.behavior.show_seconds);
    let mut initial_clipboard = config::load_clipboard_history(&config::clipboard_history_path());
    initial_clipboard.truncate(cfg.modules.clipboard_max_items.max(1));
    let initial_next_clip_id = initial_clipboard
        .iter()
        .map(|e| e.id)
        .max()
        .unwrap_or(0)
        .saturating_add(1)
        .max(1);
    let mut state = IslandState {
        mode: start_mode,
        prev_mode: start_mode,
        active_monitor,
        launcher: cfg.runtime_launcher_items(),
        clipboard: initial_clipboard,
        shelf_items: load_shelf_items(),
        scratchpad_text: load_scratchpad_text(),
        now_ms: monotonic_ms(),
        compact_clock: clock_txt,
        ..IslandState::default()
    };

    let mut physics = PhysicsEngine::new(&cfg);
    let target = layout::target_for_mode(state.mode, &state, &cfg);
    physics.set_target(&target);
    physics.snap_to_target();
    let morph = physics.snapshot();
    let frame = layout::compute_layout(&state, &morph, &cfg, state.active_monitor.dpi);
    let buffer = PixelBuffer::new(
        frame.window_size_px.width.max(1.0) as u32,
        frame.window_size_px.height.max(1.0) as u32,
    );
    let renderer = Renderer::new()?;
    let mut sensors = SensorHub::start(&cfg, sink.clone());
    sensors.set_clipboard_owner_hwnd(hwnd_raw);
    if cfg.modules.clipboard {
        sensors.on_clipboard_update();
    }
    state.power = sensors.poll_power_now();

    let mut tray = if cfg.behavior.show_tray_icon {
        TrayController::new(hwnd_raw, sink.clone(), &cfg).ok()
    } else {
        None
    };
    if let Some(ref mut t) = tray {
        t.update_monitors(&monitors);
        t.update_visible(!cfg.behavior.start_hidden);
        t.update_expanded(start_mode.is_expanded());
    }

    let settings = SettingsWindow::new(sink.clone());
    let watcher = ConfigWatcher::start(config::config_path(), sink.clone()).ok();

    let mut rt = Box::new(AppRuntime {
        hwnd,
        backdrop_hwnd,
        cfg,
        state,
        monitors,
        physics,
        frame,
        buffer,
        renderer,
        surface: LayeredSurface::new(),
        sensors,
        tray,
        settings,
        watcher,
        rx,
        sink,
        visible: !start_mode.eq(&IslandMode::Hidden),
        is_shown: false,
        anim_timer_on: false,
        last_anim_ms: monotonic_ms(),
        tracking_leave: false,
        click_through_active: false,
        last_topmost: None,
        last_window_rect: None,
        last_backdrop_rect: (0, 0, 0, 0, 0, false, false),
        last_backdrop_tint: None,
        last_pointer_px: None,
        last_hover_hit: None,
        last_pointer_render_ms: 0,
        pointer_render_pending: false,
        pointer_frame_timer_on: false,
        pressed_control: None,
        dragging_pill: false,
        drag_origin_screen: PointF::ZERO,
        drag_exceeded: false,
        dragging_slider: None,
        next_notif_id: 1,
        next_clip_id: initial_next_clip_id,
        last_expanded_mode: IslandMode::ExpandedMedia,
        lyrics_enabled: true,
        last_bt_connected: Vec::new(),
        notes_editing: false,
        notes_dirty_save: false,
        shut_down: false,
    });

    rt.apply_zorder_and_clickthrough();
    rt.sync_telemetry_gate();
    rt.sync_clock_timer();
    rt.render_now();
    rt.sync_anim_timer();
    if cli.open_settings {
        rt.settings
            .open(&rt.cfg, &rt.monitors, autostart::is_enabled());
    }

    ACTIVE_RUNTIME.with(|cell| {
        if let Ok(mut guard) = cell.try_borrow_mut() {
            *guard = Some(rt);
        }
    });

    // Zero-idle-CPU event loop: blocks in `GetMessageW` until an event, input, or active timer arrives.
    let mut msg = MSG::default();
    loop {
        let res = unsafe { GetMessageW(&mut msg, None, 0, 0) };
        if res.0 <= 0 {
            break;
        }
        let is_dlg = ACTIVE_RUNTIME.with(|cell| {
            cell.try_borrow()
                .ok()
                .and_then(|g| g.as_ref().map(|rt| rt.settings.is_dialog_message(&msg)))
                .unwrap_or(false)
        });
        if is_dlg {
            continue;
        }
        unsafe {
            let _ = TranslateMessage(&msg);
            DispatchMessageW(&msg);
        }
    }

    ACTIVE_RUNTIME.with(|cell| {
        if let Ok(mut guard) = cell.try_borrow_mut()
            && let Some(mut rt) = guard.take()
        {
            rt.shutdown();
        }
    });
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn preferred_expand_mode_remembers_last_enabled_tab() {
        let cfg = Config::default();
        for mode in [
            IslandMode::ExpandedMedia,
            IslandMode::QuickControls,
            IslandMode::Telemetry,
            IslandMode::Timer,
            IslandMode::Clipboard,
            IslandMode::Launcher,
        ] {
            assert_eq!(resolve_preferred_expand_mode(mode, &cfg), mode);
        }
        // Non-tab modes fall back to first enabled tab.
        assert_eq!(
            resolve_preferred_expand_mode(IslandMode::Compact, &cfg),
            IslandMode::ExpandedMedia
        );
        assert_eq!(
            resolve_preferred_expand_mode(IslandMode::Notification, &cfg),
            IslandMode::ExpandedMedia
        );
    }

    #[test]
    fn preferred_expand_mode_falls_back_when_tab_disabled() {
        let mut cfg = Config::default();
        cfg.modules.media = false;
        cfg.modules.telemetry = false;
        assert_eq!(
            resolve_preferred_expand_mode(IslandMode::Telemetry, &cfg),
            IslandMode::QuickControls
        );
        assert_eq!(
            resolve_preferred_expand_mode(IslandMode::Timer, &cfg),
            IslandMode::Timer
        );
    }

    #[test]
    fn note_char_editing_handles_typing_backspace_enter_and_shortcuts() {
        let mut text = String::new();
        assert_eq!(apply_note_char(&mut text, 'H' as u32), NoteKeyAction::Changed);
        assert_eq!(apply_note_char(&mut text, 'i' as u32), NoteKeyAction::Changed);
        assert_eq!(apply_note_char(&mut text, 0x0D), NoteKeyAction::Changed);
        assert_eq!(apply_note_char(&mut text, '!' as u32), NoteKeyAction::Changed);
        assert_eq!(text, "Hi\n!");
        assert_eq!(apply_note_char(&mut text, 0x08), NoteKeyAction::Changed);
        assert_eq!(text, "Hi\n");
        assert_eq!(apply_note_char(&mut text, 0x16), NoteKeyAction::Paste);
        assert_eq!(apply_note_char(&mut text, 0x03), NoteKeyAction::Copy);
        assert_eq!(apply_note_char(&mut text, 0x18), NoteKeyAction::Cut);
        assert_eq!(apply_note_char(&mut text, 0x1B), NoteKeyAction::ExitEdit);
    }
}
