//! On-demand native Win32 dark-mode Settings Window.
//!
//! Zero WebView2, zero HTML, zero idle RAM when closed (destroyed cleanly on close
//! and reconstructed on demand). Uses DWM dark title bar, rounded window corners,
//! crisp Segoe UI typography, DPI scaling, custom owner-drawn flat controls/swatches/
//! tabs/checkboxes, and instant live preview via `AppEvent::ConfigReloaded`.

use std::ffi::c_void;
use std::sync::Once;

use windows::Win32::Foundation::{COLORREF, HINSTANCE, HWND, LPARAM, LRESULT, RECT, WPARAM};
use windows::Win32::Graphics::Dwm::{
    DWMWA_USE_IMMERSIVE_DARK_MODE, DWMWA_WINDOW_CORNER_PREFERENCE, DWMWCP_ROUND,
    DwmSetWindowAttribute,
};
use windows::Win32::Graphics::Gdi::{
    CLEARTYPE_QUALITY, CreateFontW, CreatePen, CreateSolidBrush, DEFAULT_CHARSET, DeleteObject,
    DrawTextW, DT_CENTER, DT_LEFT, DT_SINGLELINE, DT_VCENTER, FONT_CLIP_PRECISION,
    FONT_OUTPUT_PRECISION, FillRect, HBRUSH, HDC, HFONT, HGDIOBJ, HPEN, InvalidateRect, PS_SOLID,
    RoundRect, SelectObject, SetBkColor, SetBkMode, SetTextColor, TRANSPARENT,
};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::Controls::Dialogs::{
    CC_ANYCOLOR, CC_FULLOPEN, CC_RGBINIT, CHOOSECOLORW, ChooseColorW,
};
use windows::Win32::UI::Controls::{
    DRAWITEMSTRUCT, ICC_BAR_CLASSES, ICC_STANDARD_CLASSES, INITCOMMONCONTROLSEX,
    InitCommonControlsEx, ODS_SELECTED, ODT_BUTTON, TBM_SETPOS, TBM_SETRANGE, TBS_AUTOTICKS,
    TBS_HORZ, TBS_NOTICKS, TRACKBAR_CLASSW,
};
use windows::Win32::UI::HiDpi::GetDpiForWindow;
use windows::Win32::UI::WindowsAndMessaging::{
    BS_OWNERDRAW, CB_ADDSTRING, CB_GETCURSEL, CB_RESETCONTENT, CB_SETCURSEL, CBN_SELCHANGE,
    CBS_DROPDOWNLIST, CreateWindowExW, DefWindowProcW, DestroyWindow, EN_CHANGE, ES_AUTOHSCROLL,
    GWLP_USERDATA, GetClientRect, GetDlgCtrlID, GetWindowLongPtrW, GetWindowTextW, HMENU,
    IDC_ARROW, IsDialogMessageW, LoadCursorW, MSG, RegisterClassExW, SW_HIDE, SW_RESTORE, SW_SHOW,
    SendMessageW, SetForegroundWindow, SetWindowLongPtrW, SetWindowTextW, ShowWindow, WM_CLOSE,
    WM_COMMAND, WM_CREATE, WM_CTLCOLORBTN, WM_CTLCOLORDLG, WM_CTLCOLOREDIT, WM_CTLCOLORLISTBOX,
    WM_CTLCOLORSTATIC, WM_DRAWITEM, WM_HSCROLL, WM_NCDESTROY, WM_PAINT, WM_USER, WNDCLASSEXW,
    WS_BORDER, WS_CAPTION, WS_CHILD, WS_MINIMIZEBOX, WS_OVERLAPPED, WS_SYSMENU, WS_TABSTOP,
    WS_VISIBLE, WS_VSCROLL,
};

// `TBM_GETPOS` equals `WM_USER` (0x0400) in commctrl.h; omitted as a separate constant in windows 0.101.0.
const TBM_GETPOS: u32 = WM_USER;
// `SS_LEFT` / `SS_RIGHT` static style flags (avoids enabling Win32_System_SystemServices).
const SS_LEFT: u32 = 0;
const SS_RIGHT: u32 = 2;
use windows::core::{PCWSTR, w};

use crate::config::{
    self, AnchorHorizontal, AnimationStyle, BorderStyle, CompactStyle, Config, CornerStyle,
    EqStyle, FpsCap, GlassPreset, MonitorTarget, PillStyle,
};
use crate::model::{AppEvent, ColorRgba, MonitorInfo};
use crate::sensors::EventSink;
use crate::ui::helpers::{
    CLR_ACCENT, CLR_ACCENT_HOVER, CLR_BG, CLR_BORDER, CLR_CONTROL, CLR_CONTROL_PRESSED,
    CLR_STATUS_OK, CLR_STATUS_WARN, CLR_SURFACE, CLR_TEXT, CLR_TEXT_MUTED, colorref_to_rgba,
    format_hex_rgb, hwnd_from_raw, parse_hex_color, to_wide,
};
use crate::ui::startup;
use crate::ui::tray::{open_config_file, open_skins_dir};

const SETTINGS_CLASS_NAME: PCWSTR = w!("RustIslandSettingsWindow");
static REGISTER_ONCE: Once = Once::new();

// Logical window size (scaled by monitor DPI)
const WIN_W: i32 = 620;
const WIN_H: i32 = 688;

// ---------------------------------------------------------------------------
// Control IDs
// ---------------------------------------------------------------------------

// Tab buttons
const IDC_TAB_BASE: u16 = 200; // 200..203

// Footer buttons
const IDC_BTN_SAVE: u16 = 210;
const IDC_BTN_REVERT: u16 = 211;
const IDC_BTN_DEFAULTS: u16 = 212;
const IDC_BTN_OPEN_TOML: u16 = 213;
const IDC_LBL_STATUS: u16 = 214;
const IDC_LBL_PRESET_BADGE: u16 = 215;

// Tab 0 — Appearance
const IDC_CMB_PRESET: u16 = 300;
const IDC_SL_OPACITY: u16 = 301;
const IDC_SL_BLUR: u16 = 302;
const IDC_SL_PATINA: u16 = 303;
const IDC_SL_FRESNEL: u16 = 304;
const IDC_SL_CAUSTIC: u16 = 305;
const IDC_SL_BLEED: u16 = 306;
const IDC_SL_GRAIN: u16 = 307;
const IDC_SL_SHADOW: u16 = 308;
const IDC_SWATCH_TINT: u16 = 310;
const IDC_EDIT_TINT: u16 = 311;
const IDC_PICK_TINT: u16 = 312;
const IDC_SWATCH_ACCENT: u16 = 313;
const IDC_EDIT_ACCENT: u16 = 314;
const IDC_PICK_ACCENT: u16 = 315;
const IDC_SWATCH_RIM: u16 = 316;
const IDC_EDIT_RIM: u16 = 317;
const IDC_PICK_RIM: u16 = 318;
const IDC_CHK_ACRYLIC: u16 = 319;
const IDC_CMB_CORNER: u16 = 320;
const IDC_CMB_BORDER: u16 = 321;
const IDC_SL_IDLE_OPACITY: u16 = 322;
const IDC_SL_TEX_GRAIN: u16 = 323;
const IDC_CHK_ACCENT_ARTWORK: u16 = 324;
const IDC_BTN_EXPORT_SKIN: u16 = 325;
const IDC_BTN_SKINS_DIR: u16 = 326;
const IDC_CMB_EQ_STYLE: u16 = 327;
const IDC_CHK_BREATHING: u16 = 328;

// Tab 1 — Layout
const IDC_CMB_STYLE: u16 = 400;
const IDC_CMB_MONITOR: u16 = 401;
const IDC_CMB_ANCHOR: u16 = 402;
const IDC_SL_SCALE: u16 = 403;
const IDC_SL_COMPACT_W: u16 = 404;
const IDC_SL_COMPACT_H: u16 = 405;
const IDC_SL_EXPANDED_W: u16 = 406;
const IDC_SL_EXPANDED_H: u16 = 407;
const IDC_SL_RADIUS: u16 = 408;
const IDC_SL_OFFSET_X: u16 = 409;
const IDC_SL_OFFSET_Y: u16 = 410;
const IDC_CMB_COMPACT: u16 = 411;

// Tab 2 — Physics
const IDC_FEEL_SNAPPY: u16 = 500;
const IDC_FEEL_SILKY: u16 = 501;
const IDC_FEEL_VISCOUS: u16 = 502;
const IDC_FEEL_BOUNCY: u16 = 503;
const IDC_SL_STIFFNESS: u16 = 504;
const IDC_SL_DAMPING: u16 = 505;
const IDC_SL_MASS: u16 = 506;
const IDC_SL_STRETCH: u16 = 507;
const IDC_SL_SQUASH: u16 = 508;
const IDC_SL_HOVER_LIFT: u16 = 509;
const IDC_CMB_FPS: u16 = 510;
const IDC_CHK_REDUCE_MOTION: u16 = 511;
const IDC_CHK_ALWAYS_TOP: u16 = 512;
const IDC_CHK_CLICK_THROUGH: u16 = 513;
const IDC_CHK_FS_HIDE: u16 = 514;
const IDC_CMB_ANIM_STYLE: u16 = 515;

// Tab 3 — Modules & Behavior
const IDC_CHK_MOD_MEDIA: u16 = 600;
const IDC_CHK_MOD_AUDIO: u16 = 601;
const IDC_CHK_MOD_POWER: u16 = 602;
const IDC_CHK_MOD_TELEMETRY: u16 = 603;
const IDC_CHK_MOD_NOTIF: u16 = 604;
const IDC_CHK_MOD_TIMER: u16 = 605;
const IDC_CHK_MOD_CLIP: u16 = 606;
const IDC_CHK_MOD_LAUNCH: u16 = 607;
const IDC_CHK_MOD_PRIVACY: u16 = 630;
const IDC_CHK_MOD_BT: u16 = 631;
const IDC_CHK_MOD_AUDIO_SW: u16 = 632;
const IDC_CHK_MOD_APP_MIX: u16 = 633;
const IDC_CHK_MOD_SHELF: u16 = 634;
const IDC_CHK_MOD_UTILS: u16 = 635;
const IDC_CHK_MOD_LYRICS: u16 = 636;
const IDC_CHK_MOD_POMODORO: u16 = 637;
const IDC_CHK_MOD_SCRATCH: u16 = 638;
const IDC_CHK_MOD_OCR: u16 = 639;
const IDC_CHK_SHOW_CLOCK: u16 = 610;
const IDC_CHK_CLOCK_24H: u16 = 611;
const IDC_CHK_SHOW_SECONDS: u16 = 616;
const IDC_CHK_EXP_HOVER: u16 = 612;
const IDC_CHK_EXP_MEDIA: u16 = 613;
const IDC_CHK_EXP_VOL: u16 = 614;
const IDC_CHK_AUTOSTART: u16 = 615;
const IDC_SL_HOVER_DELAY: u16 = 620;
const IDC_SL_COLLAPSE_DELAY: u16 = 621;
const IDC_SL_TELEM_MS: u16 = 622;
const IDC_SL_AUDIO_HUD_MS: u16 = 623;

// Readout label IDs are always `slider_id + 1000`.
const VAL_ID_OFFSET: u16 = 1000;

// Custom notification posted to host when the settings window finishes closing.
const WM_SETTINGS_SYNC_REQ: u32 = WM_USER + 40;

const TAB_NAMES: [&str; 4] = ["Appearance", "Layout", "Physics", "Modules"];

#[derive(Clone, Copy, Debug)]
struct TabWidget {
    tab: usize,
    hwnd: HWND,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum FeelPreset {
    Snappy,
    Silky,
    Viscous,
    Bouncy,
}

fn apply_feel_preset(cfg: &mut Config, feel: FeelPreset) {
    match feel {
        FeelPreset::Snappy => {
            cfg.physics.stiffness = 520.0;
            cfg.physics.damping_ratio = 0.88;
            cfg.physics.mass = 0.90;
            cfg.physics.stretch_amount = 0.16;
            cfg.physics.squash_amount = 0.10;
        }
        FeelPreset::Silky => {
            cfg.physics.stiffness = 300.0;
            cfg.physics.damping_ratio = 0.96;
            cfg.physics.mass = 1.05;
            cfg.physics.stretch_amount = 0.12;
            cfg.physics.squash_amount = 0.08;
        }
        FeelPreset::Viscous => {
            cfg.physics.stiffness = 190.0;
            cfg.physics.damping_ratio = 1.08;
            cfg.physics.mass = 1.45;
            cfg.physics.stretch_amount = 0.24;
            cfg.physics.squash_amount = 0.16;
        }
        FeelPreset::Bouncy => {
            cfg.physics.stiffness = 410.0;
            cfg.physics.damping_ratio = 0.56;
            cfg.physics.mass = 0.95;
            cfg.physics.stretch_amount = 0.34;
            cfg.physics.squash_amount = 0.22;
        }
    }
}

// ---------------------------------------------------------------------------
// Public SettingsWindow wrapper
// ---------------------------------------------------------------------------

/// On-demand native Win32 dark-mode settings window (zero idle memory when closed).
pub struct SettingsWindow {
    sink: EventSink,
    hwnd_raw: isize,
}

impl SettingsWindow {
    pub fn new(sink: EventSink) -> Self {
        Self { sink, hwnd_raw: 0 }
    }

    /// Opens the settings window (or focuses it if already open).
    pub fn open(&mut self, cfg: &Config, monitors: &[MonitorInfo], is_autostart: bool) {
        if self.is_open() {
            let hwnd = hwnd_from_raw(self.hwnd_raw);
            // SAFETY: Existing valid HWND owned by UI thread.
            unsafe {
                let _ = ShowWindow(hwnd, SW_RESTORE);
                let _ = SetForegroundWindow(hwnd);
            }
            self.sync_config(cfg);
            return;
        }

        ensure_window_class();

        let state = Box::new(SettingsState::new(
            self.sink.clone(),
            cfg,
            monitors,
            is_autostart,
        ));
        let state_ptr = Box::into_raw(state);

        // Compute initial placement centered on active monitor work area.
        let active_mon = monitors
            .iter()
            .find(|m| m.is_primary)
            .or_else(|| monitors.first());
        let (dpi, wa_x, wa_y, wa_w, wa_h) = match active_mon {
            Some(m) => (
                m.dpi.max(96),
                m.work_area_px.x.round() as i32,
                m.work_area_px.y.round() as i32,
                m.work_area_px.width.round() as i32,
                m.work_area_px.height.round() as i32,
            ),
            None => (96, 0, 0, 1536, 816),
        };
        let scale = dpi as f32 / 96.0;
        let w = (WIN_W as f32 * scale).round() as i32;
        let h = (WIN_H as f32 * scale).round() as i32;
        let x = wa_x + (wa_w - w) / 2;
        let y = wa_y + (wa_h - h) / 2;

        // SAFETY: Standard CreateWindowExW passing boxed state pointer to WM_CREATE.
        let hwnd_res = unsafe {
            let hinst = GetModuleHandleW(PCWSTR::null()).unwrap_or_default();
            CreateWindowExW(
                Default::default(),
                SETTINGS_CLASS_NAME,
                w!("Rust Island — Settings"),
                WS_OVERLAPPED | WS_CAPTION | WS_SYSMENU | WS_MINIMIZEBOX | WS_VISIBLE,
                x,
                y,
                w,
                h,
                None,
                None,
                Some(HINSTANCE(hinst.0)),
                Some(state_ptr as *const c_void),
            )
        };

        match hwnd_res {
            Ok(hwnd) if !hwnd.is_invalid() => {
                self.hwnd_raw = hwnd.0 as isize;
                // SAFETY: DWM dark title bar and rounded corners for native Win11 look.
                unsafe {
                    let dark: i32 = 1;
                    let _ = DwmSetWindowAttribute(
                        hwnd,
                        DWMWA_USE_IMMERSIVE_DARK_MODE,
                        &dark as *const _ as *const c_void,
                        std::mem::size_of::<i32>() as u32,
                    );
                    let corner = DWMWCP_ROUND.0 as u32;
                    let _ = DwmSetWindowAttribute(
                        hwnd,
                        DWMWA_WINDOW_CORNER_PREFERENCE,
                        &corner as *const _ as *const c_void,
                        std::mem::size_of::<u32>() as u32,
                    );
                    let _ = ShowWindow(hwnd, SW_SHOW);
                    let _ = SetForegroundWindow(hwnd);
                }
            }
            _ => {
                // SAFETY: WM_CREATE never took ownership if CreateWindowExW failed.
                unsafe {
                    drop(Box::from_raw(state_ptr));
                }
                self.hwnd_raw = 0;
            }
        }
    }

    pub fn is_open(&self) -> bool {
        if self.hwnd_raw == 0 {
            return false;
        }
        // SAFETY: IsWindow checks if the OS handle is still alive (handles user closing via X).
        let alive = unsafe {
            windows::Win32::UI::WindowsAndMessaging::IsWindow(Some(hwnd_from_raw(self.hwnd_raw)))
                .as_bool()
        };
        alive
    }

    /// Optional helper for `window.rs` message loop to support Tab/Esc navigation cleanly.
    pub fn is_dialog_message(&self, msg: &MSG) -> bool {
        if !self.is_open() {
            return false;
        }
        // SAFETY: Valid open HWND.
        unsafe { IsDialogMessageW(hwnd_from_raw(self.hwnd_raw), msg).as_bool() }
    }

    /// Syncs external config changes (e.g. from `ConfigWatcher` or tray menu) into open controls.
    pub fn sync_config(&mut self, cfg: &Config) {
        if !self.is_open() {
            return;
        }
        let hwnd = hwnd_from_raw(self.hwnd_raw);
        // SAFETY: Retrieve boxed state attached during WM_CREATE.
        unsafe {
            let ptr = GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *mut SettingsState;
            if let Some(st) = ptr.as_mut() {
                st.saved_cfg = cfg.clone();
                st.working_cfg = cfg.clone();
                st.dirty = false;
                st.autostart_checked = startup::is_enabled();
                st.populate_controls(hwnd);
                let _ = InvalidateRect(Some(hwnd), None, true);
            }
        }
    }

    /// Closes and destroys the settings window, releasing all GDI resources & memory.
    pub fn close(&mut self) {
        if self.is_open() {
            let hwnd = hwnd_from_raw(self.hwnd_raw);
            // SAFETY: Destroys HWND synchronously; WM_NCDESTROY frees boxed SettingsState.
            unsafe {
                let _ = DestroyWindow(hwnd);
            }
        }
        self.hwnd_raw = 0;
    }
}

impl Drop for SettingsWindow {
    fn drop(&mut self) {
        self.close();
    }
}

// ---------------------------------------------------------------------------
// Internal per-window state (freed cleanly in WM_NCDESTROY)
// ---------------------------------------------------------------------------

struct SettingsState {
    sink: EventSink,
    saved_cfg: Config,
    working_cfg: Config,
    monitors: Vec<MonitorInfo>,
    autostart_checked: bool,
    active_tab: usize,
    dirty: bool,
    updating_ui: bool,
    dpi: u32,
    status_text: String,
    status_ok: bool,
    custom_colors: [COLORREF; 16],

    // Cached GDI resources (deleted in Drop)
    bg_brush: HBRUSH,
    surface_brush: HBRUSH,
    control_brush: HBRUSH,
    border_pen: HPEN,
    accent_pen: HPEN,
    font_title: HFONT,
    font_body: HFONT,
    font_small: HFONT,
    font_bold: HFONT,
    font_mono: HFONT,

    // Tab visibility tracking
    tab_widgets: Vec<TabWidget>,
}

impl SettingsState {
    fn new(sink: EventSink, cfg: &Config, monitors: &[MonitorInfo], is_autostart: bool) -> Self {
        let mut custom_colors = [COLORREF(rgb_to_cr(40, 35, 33)); 16];
        custom_colors[0] = COLORREF(rgb_to_cr(28, 17, 14));
        custom_colors[1] = COLORREF(rgb_to_cr(224, 114, 62));
        custom_colors[2] = COLORREF(rgb_to_cr(242, 162, 108));
        custom_colors[3] = COLORREF(rgb_to_cr(130, 174, 255));

        Self {
            sink,
            saved_cfg: cfg.clone(),
            working_cfg: cfg.clone(),
            monitors: monitors.to_vec(),
            autostart_checked: is_autostart,
            active_tab: 0,
            dirty: false,
            updating_ui: false,
            dpi: 96,
            status_text: "Live preview active".to_string(),
            status_ok: true,
            custom_colors,
            bg_brush: HBRUSH::default(),
            surface_brush: HBRUSH::default(),
            control_brush: HBRUSH::default(),
            border_pen: HPEN::default(),
            accent_pen: HPEN::default(),
            font_title: HFONT::default(),
            font_body: HFONT::default(),
            font_small: HFONT::default(),
            font_bold: HFONT::default(),
            font_mono: HFONT::default(),
            tab_widgets: Vec::new(),
        }
    }

    #[inline]
    fn px(&self, logical: i32) -> i32 {
        ((logical as f32) * (self.dpi as f32 / 96.0)).round() as i32
    }

    fn init_gdi(&mut self, hwnd: HWND) {
        // SAFETY: Query window DPI and allocate cached GDI brushes/pens/fonts.
        unsafe {
            let d = GetDpiForWindow(hwnd);
            self.dpi = if d == 0 { 96 } else { d };
            self.bg_brush = CreateSolidBrush(COLORREF(CLR_BG));
            self.surface_brush = CreateSolidBrush(COLORREF(CLR_SURFACE));
            self.control_brush = CreateSolidBrush(COLORREF(CLR_CONTROL));
            self.border_pen = CreatePen(PS_SOLID, 1, COLORREF(CLR_BORDER));
            self.accent_pen = CreatePen(PS_SOLID, 1, COLORREF(CLR_ACCENT));

            self.font_title = make_font(self.px(-20), 600, "Segoe UI Variable Display", "Segoe UI");
            self.font_body = make_font(self.px(-13), 400, "Segoe UI Variable Text", "Segoe UI");
            self.font_bold = make_font(self.px(-13), 600, "Segoe UI Variable Text", "Segoe UI");
            self.font_small = make_font(self.px(-11), 400, "Segoe UI Variable Text", "Segoe UI");
            self.font_mono = make_font(self.px(-12), 400, "Consolas", "Courier New");
        }
    }

    fn build_ui(&mut self, hwnd: HWND) {
        let mut rc = RECT::default();
        // SAFETY: Query actual client area so footer and cards align tightly.
        unsafe {
            let _ = GetClientRect(hwnd, &mut rc);
        }
        let cw = rc.right - rc.left;
        let ch = rc.bottom - rc.top;
        let pad = self.px(20);

        // Header preset badge (right side)
        let badge = self.make_static(
            hwnd,
            IDC_LBL_PRESET_BADGE,
            self.working_cfg.material.preset.label(),
            cw - pad - self.px(150),
            self.px(22),
            self.px(150),
            self.px(22),
            true,
            self.font_bold,
        );
        let _ = badge;

        // Tab strip buttons
        let tab_y = self.px(60);
        let tab_h = self.px(32);
        let tab_total_w = cw - pad * 2;
        let tab_w = tab_total_w / TAB_NAMES.len() as i32;
        for (i, name) in TAB_NAMES.iter().enumerate() {
            self.make_owner_btn(
                hwnd,
                IDC_TAB_BASE + i as u16,
                name,
                pad + (i as i32) * tab_w,
                tab_y,
                tab_w - self.px(4),
                tab_h,
            );
        }

        // Content area bounds inside the elevated card
        let cx = pad + self.px(16);
        let cy = self.px(110);
        let inner_w = cw - pad * 2 - self.px(32);

        self.build_tab_appearance(hwnd, cx, cy, inner_w);
        self.build_tab_layout(hwnd, cx, cy, inner_w);
        self.build_tab_physics(hwnd, cx, cy, inner_w);
        self.build_tab_modules(hwnd, cx, cy, inner_w);

        // Footer bar
        let foot_y = ch - self.px(52);
        let btn_h = self.px(32);
        let status_w = self.px(210);
        self.make_static(
            hwnd,
            IDC_LBL_STATUS,
            &self.status_text.clone(),
            pad,
            foot_y + self.px(6),
            status_w,
            self.px(22),
            false,
            self.font_small,
        );

        let mut bx = cw - pad;
        let save_w = self.px(82);
        bx -= save_w;
        self.make_owner_btn(hwnd, IDC_BTN_SAVE, "Save", bx, foot_y, save_w, btn_h);
        bx -= self.px(8) + self.px(74);
        self.make_owner_btn(hwnd, IDC_BTN_REVERT, "Revert", bx, foot_y, self.px(74), btn_h);
        bx -= self.px(8) + self.px(82);
        self.make_owner_btn(hwnd, IDC_BTN_DEFAULTS, "Defaults", bx, foot_y, self.px(82), btn_h);
        bx -= self.px(8) + self.px(92);
        self.make_owner_btn(hwnd, IDC_BTN_OPEN_TOML, "Open TOML", bx, foot_y, self.px(92), btn_h);

        self.populate_controls(hwnd);
        self.switch_tab(hwnd, 0);
    }

    fn build_tab_appearance(&mut self, hwnd: HWND, x: i32, y0: i32, w: i32) {
        let mut y = y0;
        let lbl_w = self.px(116);
        let val_w = self.px(54);
        let sl_w = w - lbl_w - val_w - self.px(12);

        // Skin / preset dropdown + Export Skin + Skins Folder buttons
        let exp_w = self.px(92);
        let dir_w = self.px(74);
        let gap = self.px(8);
        let cmb_w = w - lbl_w - exp_w - dir_w - gap * 2;
        self.reg(0, self.make_static(hwnd, 0, "Theme / Skin", x, y + self.px(4), lbl_w, self.px(20), false, self.font_body));
        let cmb = self.make_combo(hwnd, IDC_CMB_PRESET, x + lbl_w, y, cmb_w, self.px(260));
        unsafe {
            for &p in GlassPreset::ALL {
                let s = to_wide(p.label());
                SendMessageW(cmb, CB_ADDSTRING, Some(WPARAM(0)), Some(LPARAM(s.as_ptr() as isize)));
            }
        }
        self.reg(0, cmb);
        let exp_btn = self.make_owner_btn(hwnd, IDC_BTN_EXPORT_SKIN, "Export Skin", x + lbl_w + cmb_w + gap, y, exp_w, self.px(24));
        self.reg(0, exp_btn);
        let dir_btn = self.make_owner_btn(hwnd, IDC_BTN_SKINS_DIR, "Skins Dir", x + lbl_w + cmb_w + gap + exp_w + gap, y, dir_w, self.px(24));
        self.reg(0, dir_btn);
        y += self.px(32);

        // Corner Style & Border Style side-by-side
        let half_w = (w - self.px(16)) / 2;
        let mini_lbl = self.px(84);
        let mini_cmb = half_w - mini_lbl;
        self.reg(0, self.make_static(hwnd, 0, "Corner Style", x, y + self.px(4), mini_lbl, self.px(20), false, self.font_body));
        let cmb_corner = self.make_combo(hwnd, IDC_CMB_CORNER, x + mini_lbl, y, mini_cmb, self.px(140));
        unsafe {
            for &cs in CornerStyle::ALL {
                let s = to_wide(cs.label());
                SendMessageW(cmb_corner, CB_ADDSTRING, Some(WPARAM(0)), Some(LPARAM(s.as_ptr() as isize)));
            }
        }
        self.reg(0, cmb_corner);

        let rx = x + half_w + self.px(16);
        self.reg(0, self.make_static(hwnd, 0, "Border Style", rx, y + self.px(4), mini_lbl, self.px(20), false, self.font_body));
        let cmb_border = self.make_combo(hwnd, IDC_CMB_BORDER, rx + mini_lbl, y, mini_cmb, self.px(140));
        unsafe {
            for &bs in BorderStyle::ALL {
                let s = to_wide(bs.label());
                SendMessageW(cmb_border, CB_ADDSTRING, Some(WPARAM(0)), Some(LPARAM(s.as_ptr() as isize)));
            }
        }
        self.reg(0, cmb_border);
        y += self.px(32);

        let sliders = [
            (IDC_SL_OPACITY, "Glass Opacity", 15, 100),
            (IDC_SL_IDLE_OPACITY, "Idle Opacity", 20, 100),
            (IDC_SL_BLUR, "Blur / Frost", 0, 100),
            (IDC_SL_PATINA, "Rust Patina", 0, 100),
            (IDC_SL_FRESNEL, "Fresnel Rim", 0, 100),
            (IDC_SL_CAUSTIC, "Caustic Sheen", 0, 100),
            (IDC_SL_BLEED, "Album Art Bleed", 0, 100),
            (IDC_SL_TEX_GRAIN, "Texture Grain", 0, 100),
            (IDC_SL_GRAIN, "Film Grain", 0, 250),
            (IDC_SL_SHADOW, "Drop Shadow", 0, 100),
        ];
        let row_h = self.px(24);
        for (id, label, min, max) in sliders {
            self.add_slider_row(hwnd, 0, id, label, x, y, lbl_w, sl_w, val_w, min, max);
            y += row_h;
        }

        y += self.px(8);
        // Color pickers (Tint, Accent, Rim)
        for (label, sw_id, ed_id, pk_id) in [
            ("Tint Color", IDC_SWATCH_TINT, IDC_EDIT_TINT, IDC_PICK_TINT),
            ("Accent Color", IDC_SWATCH_ACCENT, IDC_EDIT_ACCENT, IDC_PICK_ACCENT),
            ("Rim Specular", IDC_SWATCH_RIM, IDC_EDIT_RIM, IDC_PICK_RIM),
        ] {
            self.reg(0, self.make_static(hwnd, 0, label, x, y + self.px(4), lbl_w, self.px(20), false, self.font_body));
            let sw = self.make_owner_btn(hwnd, sw_id, "", x + lbl_w, y + self.px(1), self.px(36), self.px(22));
            self.reg(0, sw);
            let ed = self.make_edit(hwnd, ed_id, x + lbl_w + self.px(44), y, self.px(92), self.px(23));
            self.reg(0, ed);
            let pk = self.make_owner_btn(hwnd, pk_id, "Choose…", x + lbl_w + self.px(144), y, self.px(78), self.px(23));
            self.reg(0, pk);
            y += self.px(28);
        }

        y += self.px(6);
        self.reg(0, self.make_static(hwnd, 0, "EQ Style", x, y + self.px(4), mini_lbl, self.px(20), false, self.font_body));
        let cmb_eq = self.make_combo(hwnd, IDC_CMB_EQ_STYLE, x + mini_lbl, y, mini_cmb, self.px(140));
        unsafe {
            for &es in EqStyle::ALL {
                let s = to_wide(es.label());
                SendMessageW(cmb_eq, CB_ADDSTRING, Some(WPARAM(0)), Some(LPARAM(s.as_ptr() as isize)));
            }
        }
        self.reg(0, cmb_eq);
        let chk_breath = self.make_owner_btn(hwnd, IDC_CHK_BREATHING, "Ambient Breathing Glow", rx, y, half_w, self.px(24));
        self.reg(0, chk_breath);
        y += self.px(32);

        let chk_acrylic = self.make_owner_btn(hwnd, IDC_CHK_ACRYLIC, "System Acrylic Backdrop", x, y, half_w, self.px(24));
        self.reg(0, chk_acrylic);
        let chk_art = self.make_owner_btn(hwnd, IDC_CHK_ACCENT_ARTWORK, "Accent from Album Art", rx, y, half_w, self.px(24));
        self.reg(0, chk_art);
    }

    fn build_tab_layout(&mut self, hwnd: HWND, x: i32, y0: i32, w: i32) {
        let mut y = y0;
        let lbl_w = self.px(138);
        let val_w = self.px(62);
        let sl_w = w - lbl_w - val_w - self.px(12);
        let ctrl_w = sl_w + val_w + self.px(6);

        // Pill style
        self.reg(1, self.make_static(hwnd, 0, "Pill Style", x, y + self.px(4), lbl_w, self.px(20), false, self.font_body));
        let cmb_style = self.make_combo(hwnd, IDC_CMB_STYLE, x + lbl_w, y, ctrl_w, self.px(120));
        unsafe {
            for s in ["Floating Pill", "Edge Notch"] {
                let ws = to_wide(s);
                SendMessageW(cmb_style, CB_ADDSTRING, Some(WPARAM(0)), Some(LPARAM(ws.as_ptr() as isize)));
            }
        }
        self.reg(1, cmb_style);
        y += self.px(34);

        // Compact style
        self.reg(1, self.make_static(hwnd, 0, "Compact Style", x, y + self.px(4), lbl_w, self.px(20), false, self.font_body));
        let cmb_compact = self.make_combo(hwnd, IDC_CMB_COMPACT, x + lbl_w, y, ctrl_w, self.px(150));
        unsafe {
            for &cs in CompactStyle::ALL {
                let ws = to_wide(cs.label());
                SendMessageW(cmb_compact, CB_ADDSTRING, Some(WPARAM(0)), Some(LPARAM(ws.as_ptr() as isize)));
            }
        }
        self.reg(1, cmb_compact);
        y += self.px(34);

        // Monitor selector
        self.reg(1, self.make_static(hwnd, 0, "Target Monitor", x, y + self.px(4), lbl_w, self.px(20), false, self.font_body));
        let cmb_mon = self.make_combo(hwnd, IDC_CMB_MONITOR, x + lbl_w, y, ctrl_w, self.px(180));
        self.fill_monitor_combo(cmb_mon);
        self.reg(1, cmb_mon);
        y += self.px(34);

        // Anchor selector
        self.reg(1, self.make_static(hwnd, 0, "Horizontal Anchor", x, y + self.px(4), lbl_w, self.px(20), false, self.font_body));
        let cmb_anc = self.make_combo(hwnd, IDC_CMB_ANCHOR, x + lbl_w, y, ctrl_w, self.px(120));
        unsafe {
            for s in ["Left", "Center", "Right"] {
                let ws = to_wide(s);
                SendMessageW(cmb_anc, CB_ADDSTRING, Some(WPARAM(0)), Some(LPARAM(ws.as_ptr() as isize)));
            }
        }
        self.reg(1, cmb_anc);
        y += self.px(38);

        // Animation style selector
        self.reg(2, self.make_static(hwnd, 0, "Animation Style", x, y + self.px(4), lbl_w, self.px(20), false, self.font_body));
        let cmb_anim = self.make_combo(hwnd, IDC_CMB_ANIM_STYLE, x + lbl_w, y, sl_w + val_w + self.px(6), self.px(160));
        unsafe {
            for &ast in AnimationStyle::ALL {
                let ws = to_wide(ast.label());
                SendMessageW(cmb_anim, CB_ADDSTRING, Some(WPARAM(0)), Some(LPARAM(ws.as_ptr() as isize)));
            }
        }
        self.reg(2, cmb_anim);
        y += self.px(36);

        let sliders = [
            (IDC_SL_SCALE, "Global Scale", 75, 200),
            (IDC_SL_COMPACT_W, "Compact Width", 110, 420),
            (IDC_SL_COMPACT_H, "Compact Height", 26, 64),
            (IDC_SL_EXPANDED_W, "Expanded Width", 280, 760),
            (IDC_SL_EXPANDED_H, "Expanded Height", 92, 340),
            (IDC_SL_RADIUS, "Corner Radius", 0, 48),
            (IDC_SL_OFFSET_X, "Horizontal Offset", -600, 600),
            (IDC_SL_OFFSET_Y, "Vertical Offset", -40, 240),
        ];
        let row_h = self.px(32);
        for (id, label, min, max) in sliders {
            self.add_slider_row(hwnd, 1, id, label, x, y, lbl_w, sl_w, val_w, min, max);
            y += row_h;
        }
    }

    fn build_tab_physics(&mut self, hwnd: HWND, x: i32, y0: i32, w: i32) {
        let mut y = y0;
        let lbl_w = self.px(138);
        let val_w = self.px(62);
        let sl_w = w - lbl_w - val_w - self.px(12);

        // Quick Feel preset row
        self.reg(2, self.make_static(hwnd, 0, "Animation Feel", x, y + self.px(5), lbl_w, self.px(20), false, self.font_body));
        let feel_w = (w - lbl_w - self.px(18)) / 4;
        for (i, (id, name)) in [
            (IDC_FEEL_SNAPPY, "Snappy"),
            (IDC_FEEL_SILKY, "Silky"),
            (IDC_FEEL_VISCOUS, "Viscous"),
            (IDC_FEEL_BOUNCY, "Bouncy"),
        ]
        .iter()
        .enumerate()
        {
            let bx = x + lbl_w + (i as i32) * (feel_w + self.px(6));
            let b = self.make_owner_btn(hwnd, *id, name, bx, y, feel_w, self.px(26));
            self.reg(2, b);
        }
        y += self.px(38);

        // Animation style selector
        self.reg(2, self.make_static(hwnd, 0, "Animation Style", x, y + self.px(4), lbl_w, self.px(20), false, self.font_body));
        let cmb_anim = self.make_combo(hwnd, IDC_CMB_ANIM_STYLE, x + lbl_w, y, sl_w + val_w + self.px(6), self.px(160));
        unsafe {
            for &ast in AnimationStyle::ALL {
                let ws = to_wide(ast.label());
                SendMessageW(cmb_anim, CB_ADDSTRING, Some(WPARAM(0)), Some(LPARAM(ws.as_ptr() as isize)));
            }
        }
        self.reg(2, cmb_anim);
        y += self.px(36);

        let sliders = [
            (IDC_SL_STIFFNESS, "Spring Stiffness", 60, 1200),
            (IDC_SL_DAMPING, "Damping Ratio", 35, 160),
            (IDC_SL_MASS, "Spring Mass", 30, 400),
            (IDC_SL_STRETCH, "Velocity Stretch", 0, 60),
            (IDC_SL_SQUASH, "Impact Squash", 0, 45),
            (IDC_SL_HOVER_LIFT, "Hover Lift", 0, 80),
        ];
        let row_h = self.px(32);
        for (id, label, min, max) in sliders {
            self.add_slider_row(hwnd, 2, id, label, x, y, lbl_w, sl_w, val_w, min, max);
            y += row_h;
        }

        y += self.px(8);
        self.reg(2, self.make_static(hwnd, 0, "Performance Profile", x, y + self.px(4), lbl_w, self.px(20), false, self.font_body));
        let cmb_fps = self.make_combo(hwnd, IDC_CMB_FPS, x + lbl_w, y, sl_w + val_w + self.px(6), self.px(140));
        unsafe {
            for fps in [
                FpsCap::Eco30,
                FpsCap::Balanced60,
                FpsCap::Fluid120,
                FpsCap::Adaptive,
            ] {
                let ws = to_wide(fps.label());
                SendMessageW(cmb_fps, CB_ADDSTRING, Some(WPARAM(0)), Some(LPARAM(ws.as_ptr() as isize)));
            }
        }
        self.reg(2, cmb_fps);
        y += self.px(44);

        // 2x2 toggles
        let col_w = (w - self.px(16)) / 2;
        for (idx, (id, label)) in [
            (IDC_CHK_ALWAYS_TOP, "Always on Top"),
            (IDC_CHK_FS_HIDE, "Auto-Hide in Fullscreen"),
            (IDC_CHK_CLICK_THROUGH, "Click-Through When Idle"),
            (IDC_CHK_REDUCE_MOTION, "Reduce Motion"),
        ]
        .iter()
        .enumerate()
        {
            let col = (idx % 2) as i32;
            let row = (idx / 2) as i32;
            let chk = self.make_owner_btn(
                hwnd,
                *id,
                label,
                x + col * (col_w + self.px(16)),
                y + row * self.px(30),
                col_w,
                self.px(24),
            );
            self.reg(2, chk);
        }
    }

    fn build_tab_modules(&mut self, hwnd: HWND, x: i32, y0: i32, w: i32) {
        let mut y = y0;
        let col2_w = (w - self.px(16)) / 2;
        let col3_w = (w - self.px(24)) / 3;

        self.reg(3, self.make_static(hwnd, 0, "Enabled Modules", x, y, w, self.px(20), false, self.font_bold));
        y += self.px(22);
        for (idx, (id, label)) in [
            (IDC_CHK_MOD_MEDIA, "Media (SMTC)"),
            (IDC_CHK_MOD_AUDIO, "Audio Controls"),
            (IDC_CHK_MOD_TELEMETRY, "System Telemetry"),
            (IDC_CHK_MOD_POWER, "Power & Battery"),
            (IDC_CHK_MOD_NOTIF, "Notifications"),
            (IDC_CHK_MOD_TIMER, "Timer / Stopwatch"),
            (IDC_CHK_MOD_CLIP, "Clipboard History"),
            (IDC_CHK_MOD_LAUNCH, "Quick Launcher"),
            (IDC_CHK_MOD_PRIVACY, "Privacy Dots"),
            (IDC_CHK_MOD_BT, "Bluetooth Battery"),
            (IDC_CHK_MOD_AUDIO_SW, "Output Switcher"),
            (IDC_CHK_MOD_APP_MIX, "Per-App Mixer"),
            (IDC_CHK_MOD_SHELF, "File Shelf"),
            (IDC_CHK_MOD_UTILS, "Quick Utilities"),
            (IDC_CHK_MOD_LYRICS, "Synced Lyrics"),
            (IDC_CHK_MOD_POMODORO, "Pomodoro Cycles"),
            (IDC_CHK_MOD_SCRATCH, "Scratchpad Notes"),
            (IDC_CHK_MOD_OCR, "Region OCR"),
        ]
        .iter()
        .enumerate()
        {
            let col = (idx % 3) as i32;
            let row = (idx / 3) as i32;
            let chk = self.make_owner_btn(
                hwnd,
                *id,
                label,
                x + col * (col3_w + self.px(12)),
                y + row * self.px(24),
                col3_w,
                self.px(22),
            );
            self.reg(3, chk);
        }
        y += 6 * self.px(24) + self.px(12);

        self.reg(3, self.make_static(hwnd, 0, "Behavior & Startup", x, y, w, self.px(20), false, self.font_bold));
        y += self.px(22);
        for (idx, (id, label)) in [
            (IDC_CHK_SHOW_CLOCK, "Show Clock When Idle"),
            (IDC_CHK_CLOCK_24H, "24-Hour Clock Format"),
            (IDC_CHK_SHOW_SECONDS, "Show Seconds in Clock"),
            (IDC_CHK_EXP_HOVER, "Expand on Hover"),
            (IDC_CHK_EXP_MEDIA, "Expand on Track Change"),
            (IDC_CHK_EXP_VOL, "Show HUD on Volume Change"),
            (IDC_CHK_AUTOSTART, "Launch at Windows Startup"),
        ]
        .iter()
        .enumerate()
        {
            let col = (idx % 2) as i32;
            let row = (idx / 2) as i32;
            let chk = self.make_owner_btn(
                hwnd,
                *id,
                label,
                x + col * (col2_w + self.px(16)),
                y + row * self.px(24),
                col2_w,
                self.px(22),
            );
            self.reg(3, chk);
        }
        y += 4 * self.px(24) + self.px(12);

        let lbl_w = self.px(152);
        let val_w = self.px(66);
        let sl_w = w - lbl_w - val_w - self.px(12);
        for (id, label, min, max) in [
            (IDC_SL_HOVER_DELAY, "Hover Expand Delay", 0, 1500),
            (IDC_SL_COLLAPSE_DELAY, "Collapse Delay", 50, 3000),
            (IDC_SL_TELEM_MS, "Telemetry Interval", 250, 10000),
            (IDC_SL_AUDIO_HUD_MS, "Audio HUD Duration", 600, 8000),
        ] {
            self.add_slider_row(hwnd, 3, id, label, x, y, lbl_w, sl_w, val_w, min, max);
            y += self.px(29);
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn add_slider_row(
        &mut self,
        hwnd: HWND,
        tab: usize,
        id: u16,
        label: &str,
        x: i32,
        y: i32,
        lbl_w: i32,
        sl_w: i32,
        val_w: i32,
        min: i32,
        max: i32,
    ) {
        let lbl = self.make_static(hwnd, 0, label, x, y + self.px(4), lbl_w, self.px(20), false, self.font_body);
        self.reg(tab, lbl);

        let tb = self.make_trackbar(hwnd, id, x + lbl_w, y + self.px(2), sl_w, self.px(22), min, max);
        self.reg(tab, tb);

        let val = self.make_static(
            hwnd,
            id + VAL_ID_OFFSET,
            "",
            x + lbl_w + sl_w + self.px(8),
            y + self.px(4),
            val_w,
            self.px(20),
            true,
            self.font_mono,
        );
        self.reg(tab, val);
    }

    fn fill_monitor_combo(&self, cmb: HWND) {
        unsafe {
            SendMessageW(cmb, CB_RESETCONTENT, Some(WPARAM(0)), Some(LPARAM(0)));
            for s in ["Primary Monitor", "Follow Cursor"] {
                let ws = to_wide(s);
                SendMessageW(cmb, CB_ADDSTRING, Some(WPARAM(0)), Some(LPARAM(ws.as_ptr() as isize)));
            }
            for mon in &self.monitors {
                let s = format!(
                    "Monitor {} ({}×{})",
                    mon.index + 1,
                    mon.bounds_px.width.round() as i32,
                    mon.bounds_px.height.round() as i32
                );
                let ws = to_wide(&s);
                SendMessageW(cmb, CB_ADDSTRING, Some(WPARAM(0)), Some(LPARAM(ws.as_ptr() as isize)));
            }
        }
    }

    fn reg(&mut self, tab: usize, hwnd: HWND) {
        self.tab_widgets.push(TabWidget { tab, hwnd });
    }

    fn switch_tab(&mut self, hwnd: HWND, tab: usize) {
        self.active_tab = tab.min(TAB_NAMES.len() - 1);
        for w in &self.tab_widgets {
            let cmd = if w.tab == self.active_tab { SW_SHOW } else { SW_HIDE };
            unsafe {
                let _ = ShowWindow(w.hwnd, cmd);
            }
        }
        for i in 0..TAB_NAMES.len() {
            if let Some(btn) = dlg_item(hwnd, IDC_TAB_BASE + i as u16) {
                unsafe {
                    let _ = InvalidateRect(Some(btn), None, true);
                }
            }
        }
    }

    fn populate_controls(&mut self, hwnd: HWND) {
        self.updating_ui = true;
        let c = self.working_cfg.clone();

        // Preset badge & combo
        set_text(hwnd, IDC_LBL_PRESET_BADGE, c.material.preset.label());
        let preset_idx = GlassPreset::ALL
            .iter()
            .position(|&p| p == c.material.preset)
            .unwrap_or(0);
        set_combo_sel(hwnd, IDC_CMB_PRESET, preset_idx);
        let corner_idx = CornerStyle::ALL
            .iter()
            .position(|&cs| cs == c.material.corner_style)
            .unwrap_or(0);
        set_combo_sel(hwnd, IDC_CMB_CORNER, corner_idx);
        let border_idx = BorderStyle::ALL
            .iter()
            .position(|&bs| bs == c.material.border_style)
            .unwrap_or(0);
        set_combo_sel(hwnd, IDC_CMB_BORDER, border_idx);
        let eq_idx = EqStyle::ALL
            .iter()
            .position(|&es| es == c.material.eq_style)
            .unwrap_or(0);
        set_combo_sel(hwnd, IDC_CMB_EQ_STYLE, eq_idx);

        // Appearance sliders
        set_slider(hwnd, IDC_SL_OPACITY, (c.material.opacity * 100.0).round() as i32);
        set_slider(hwnd, IDC_SL_IDLE_OPACITY, (c.material.idle_opacity * 100.0).round() as i32);
        set_slider(hwnd, IDC_SL_BLUR, (c.material.blur_strength * 100.0).round() as i32);
        set_slider(hwnd, IDC_SL_PATINA, (c.material.rust_patina * 100.0).round() as i32);
        set_slider(hwnd, IDC_SL_FRESNEL, (c.material.fresnel_strength * 100.0).round() as i32);
        set_slider(hwnd, IDC_SL_CAUSTIC, (c.material.caustic_intensity * 100.0).round() as i32);
        set_slider(hwnd, IDC_SL_BLEED, (c.material.album_art_bleed * 100.0).round() as i32);
        set_slider(hwnd, IDC_SL_TEX_GRAIN, (c.material.texture_grain * 100.0).round() as i32);
        set_slider(hwnd, IDC_SL_GRAIN, (c.material.noise_grain * 1000.0).round() as i32);
        set_slider(hwnd, IDC_SL_SHADOW, (c.material.shadow_strength * 100.0).round() as i32);

        set_text(hwnd, IDC_EDIT_TINT, &c.material.tint_hex);
        set_text(hwnd, IDC_EDIT_ACCENT, &c.material.accent_hex);
        set_text(hwnd, IDC_EDIT_RIM, &c.material.rim_hex);
        for sw in [IDC_SWATCH_TINT, IDC_SWATCH_ACCENT, IDC_SWATCH_RIM] {
            if let Some(h) = dlg_item(hwnd, sw) {
                unsafe {
                    let _ = InvalidateRect(Some(h), None, true);
                }
            }
        }

        // Layout
        set_combo_sel(
            hwnd,
            IDC_CMB_STYLE,
            match c.layout.style {
                PillStyle::FloatingPill => 0,
                PillStyle::NotchAttached => 1,
            },
        );
        let compact_idx = CompactStyle::ALL
            .iter()
            .position(|&cs| cs == c.layout.compact_style)
            .unwrap_or(0);
        set_combo_sel(hwnd, IDC_CMB_COMPACT, compact_idx);
        let mon_sel = match c.layout.monitor {
            MonitorTarget::Primary => 0,
            MonitorTarget::Cursor => 1,
            MonitorTarget::Index(idx) => 2 + self.monitors.iter().position(|m| m.index == idx).unwrap_or(0),
        };
        set_combo_sel(hwnd, IDC_CMB_MONITOR, mon_sel);
        set_combo_sel(
            hwnd,
            IDC_CMB_ANCHOR,
            match c.layout.anchor {
                AnchorHorizontal::Left => 0,
                AnchorHorizontal::Center => 1,
                AnchorHorizontal::Right => 2,
            },
        );
        set_slider(hwnd, IDC_SL_SCALE, (c.layout.scale * 100.0).round() as i32);
        set_slider(hwnd, IDC_SL_COMPACT_W, c.layout.compact_width.round() as i32);
        set_slider(hwnd, IDC_SL_COMPACT_H, c.layout.compact_height.round() as i32);
        set_slider(hwnd, IDC_SL_EXPANDED_W, c.layout.expanded_width.round() as i32);
        set_slider(hwnd, IDC_SL_EXPANDED_H, c.layout.expanded_height.round() as i32);
        set_slider(hwnd, IDC_SL_RADIUS, c.layout.corner_radius.round() as i32);
        set_slider(hwnd, IDC_SL_OFFSET_X, c.layout.offset_x.round() as i32);
        set_slider(hwnd, IDC_SL_OFFSET_Y, c.layout.offset_y.round() as i32);

        // Physics
        let anim_idx = AnimationStyle::ALL
            .iter()
            .position(|&ast| ast == c.physics.animation_style)
            .unwrap_or(0);
        set_combo_sel(hwnd, IDC_CMB_ANIM_STYLE, anim_idx);
        set_slider(hwnd, IDC_SL_STIFFNESS, c.physics.stiffness.round() as i32);
        set_slider(hwnd, IDC_SL_DAMPING, (c.physics.damping_ratio * 100.0).round() as i32);
        set_slider(hwnd, IDC_SL_MASS, (c.physics.mass * 100.0).round() as i32);
        set_slider(hwnd, IDC_SL_STRETCH, (c.physics.stretch_amount * 100.0).round() as i32);
        set_slider(hwnd, IDC_SL_SQUASH, (c.physics.squash_amount * 100.0).round() as i32);
        set_slider(hwnd, IDC_SL_HOVER_LIFT, (c.physics.hover_lift * 10.0).round() as i32);
        set_combo_sel(
            hwnd,
            IDC_CMB_FPS,
            match c.physics.fps_cap {
                FpsCap::Eco30 => 0,
                FpsCap::Balanced60 => 1,
                FpsCap::Fluid120 => 2,
                FpsCap::Adaptive => 3,
            },
        );

        // Modules timing
        set_slider(hwnd, IDC_SL_HOVER_DELAY, c.physics.hover_expand_delay_ms as i32);
        set_slider(hwnd, IDC_SL_COLLAPSE_DELAY, c.physics.collapse_delay_ms as i32);
        set_slider(hwnd, IDC_SL_TELEM_MS, c.behavior.telemetry_interval_ms as i32);
        set_slider(hwnd, IDC_SL_AUDIO_HUD_MS, c.behavior.audio_hud_duration_ms as i32);

        self.refresh_readouts(hwnd);
        self.invalidate_all_checkboxes(hwnd);
        self.update_status_label(hwnd);
        self.updating_ui = false;
    }

    fn refresh_readouts(&self, hwnd: HWND) {
        let c = &self.working_cfg;
        set_text(hwnd, IDC_SL_OPACITY + VAL_ID_OFFSET, &format!("{}%", (c.material.opacity * 100.0).round() as i32));
        set_text(hwnd, IDC_SL_IDLE_OPACITY + VAL_ID_OFFSET, &format!("{}%", (c.material.idle_opacity * 100.0).round() as i32));
        set_text(hwnd, IDC_SL_BLUR + VAL_ID_OFFSET, &format!("{}%", (c.material.blur_strength * 100.0).round() as i32));
        set_text(hwnd, IDC_SL_PATINA + VAL_ID_OFFSET, &format!("{}%", (c.material.rust_patina * 100.0).round() as i32));
        set_text(hwnd, IDC_SL_FRESNEL + VAL_ID_OFFSET, &format!("{}%", (c.material.fresnel_strength * 100.0).round() as i32));
        set_text(hwnd, IDC_SL_CAUSTIC + VAL_ID_OFFSET, &format!("{}%", (c.material.caustic_intensity * 100.0).round() as i32));
        set_text(hwnd, IDC_SL_BLEED + VAL_ID_OFFSET, &format!("{}%", (c.material.album_art_bleed * 100.0).round() as i32));
        set_text(hwnd, IDC_SL_TEX_GRAIN + VAL_ID_OFFSET, &format!("{}%", (c.material.texture_grain * 100.0).round() as i32));
        set_text(hwnd, IDC_SL_GRAIN + VAL_ID_OFFSET, &format!("{:.1}%", c.material.noise_grain * 100.0));
        set_text(hwnd, IDC_SL_SHADOW + VAL_ID_OFFSET, &format!("{}%", (c.material.shadow_strength * 100.0).round() as i32));

        set_text(hwnd, IDC_SL_SCALE + VAL_ID_OFFSET, &format!("{:.2}x", c.layout.scale));
        set_text(hwnd, IDC_SL_COMPACT_W + VAL_ID_OFFSET, &format!("{}px", c.layout.compact_width.round() as i32));
        set_text(hwnd, IDC_SL_COMPACT_H + VAL_ID_OFFSET, &format!("{}px", c.layout.compact_height.round() as i32));
        set_text(hwnd, IDC_SL_EXPANDED_W + VAL_ID_OFFSET, &format!("{}px", c.layout.expanded_width.round() as i32));
        set_text(hwnd, IDC_SL_EXPANDED_H + VAL_ID_OFFSET, &format!("{}px", c.layout.expanded_height.round() as i32));
        set_text(hwnd, IDC_SL_RADIUS + VAL_ID_OFFSET, &format!("{}px", c.layout.corner_radius.round() as i32));
        set_text(hwnd, IDC_SL_OFFSET_X + VAL_ID_OFFSET, &format!("{:+}px", c.layout.offset_x.round() as i32));
        set_text(hwnd, IDC_SL_OFFSET_Y + VAL_ID_OFFSET, &format!("{:+}px", c.layout.offset_y.round() as i32));

        set_text(hwnd, IDC_SL_STIFFNESS + VAL_ID_OFFSET, &format!("{}", c.physics.stiffness.round() as i32));
        set_text(hwnd, IDC_SL_DAMPING + VAL_ID_OFFSET, &format!("{:.2}", c.physics.damping_ratio));
        set_text(hwnd, IDC_SL_MASS + VAL_ID_OFFSET, &format!("{:.2}", c.physics.mass));
        set_text(hwnd, IDC_SL_STRETCH + VAL_ID_OFFSET, &format!("{}%", (c.physics.stretch_amount * 100.0).round() as i32));
        set_text(hwnd, IDC_SL_SQUASH + VAL_ID_OFFSET, &format!("{}%", (c.physics.squash_amount * 100.0).round() as i32));
        set_text(hwnd, IDC_SL_HOVER_LIFT + VAL_ID_OFFSET, &format!("{:.1}px", c.physics.hover_lift));

        set_text(hwnd, IDC_SL_HOVER_DELAY + VAL_ID_OFFSET, &format!("{}ms", c.physics.hover_expand_delay_ms));
        set_text(hwnd, IDC_SL_COLLAPSE_DELAY + VAL_ID_OFFSET, &format!("{}ms", c.physics.collapse_delay_ms));
        set_text(hwnd, IDC_SL_TELEM_MS + VAL_ID_OFFSET, &format!("{}ms", c.behavior.telemetry_interval_ms));
        set_text(hwnd, IDC_SL_AUDIO_HUD_MS + VAL_ID_OFFSET, &format!("{}ms", c.behavior.audio_hud_duration_ms));
    }

    fn checkbox_value(&self, id: u16) -> Option<bool> {
        let c = &self.working_cfg;
        Some(match id {
            IDC_CHK_ACRYLIC => c.material.use_system_acrylic,
            IDC_CHK_BREATHING => c.material.ambient_breathing,
            IDC_CHK_ACCENT_ARTWORK => c.material.accent_from_artwork,
            IDC_CHK_REDUCE_MOTION => c.physics.reduce_motion,
            IDC_CHK_ALWAYS_TOP => c.behavior.always_on_top,
            IDC_CHK_CLICK_THROUGH => c.behavior.click_through_when_idle,
            IDC_CHK_FS_HIDE => c.behavior.fullscreen_auto_hide,
            IDC_CHK_MOD_MEDIA => c.modules.media,
            IDC_CHK_MOD_AUDIO => c.modules.audio,
            IDC_CHK_MOD_POWER => c.modules.power,
            IDC_CHK_MOD_TELEMETRY => c.modules.telemetry,
            IDC_CHK_MOD_NOTIF => c.modules.notifications,
            IDC_CHK_MOD_TIMER => c.modules.timer,
            IDC_CHK_MOD_CLIP => c.modules.clipboard,
            IDC_CHK_MOD_LAUNCH => c.modules.launcher,
            IDC_CHK_MOD_PRIVACY => c.modules.privacy_dots,
            IDC_CHK_MOD_BT => c.modules.bluetooth_battery,
            IDC_CHK_MOD_AUDIO_SW => c.modules.audio_switcher,
            IDC_CHK_MOD_APP_MIX => c.modules.app_mixer,
            IDC_CHK_MOD_SHELF => c.modules.file_shelf,
            IDC_CHK_MOD_UTILS => c.modules.quick_utils,
            IDC_CHK_MOD_LYRICS => c.modules.lyrics,
            IDC_CHK_MOD_POMODORO => c.modules.pomodoro,
            IDC_CHK_MOD_SCRATCH => c.modules.scratchpad,
            IDC_CHK_MOD_OCR => c.modules.ocr,
            IDC_CHK_SHOW_CLOCK => c.behavior.show_clock_when_idle,
            IDC_CHK_CLOCK_24H => c.behavior.clock_24h,
            IDC_CHK_SHOW_SECONDS => c.behavior.show_seconds,
            IDC_CHK_EXP_HOVER => c.behavior.expand_on_hover,
            IDC_CHK_EXP_MEDIA => c.behavior.expand_on_media_change,
            IDC_CHK_EXP_VOL => c.behavior.expand_on_volume_change,
            IDC_CHK_AUTOSTART => self.autostart_checked,
            _ => return None,
        })
    }

    fn invalidate_all_checkboxes(&self, hwnd: HWND) {
        for id in [
            IDC_CHK_ACRYLIC,
            IDC_CHK_BREATHING,
            IDC_CHK_ACCENT_ARTWORK,
            IDC_CHK_REDUCE_MOTION,
            IDC_CHK_ALWAYS_TOP,
            IDC_CHK_CLICK_THROUGH,
            IDC_CHK_FS_HIDE,
            IDC_CHK_MOD_MEDIA,
            IDC_CHK_MOD_AUDIO,
            IDC_CHK_MOD_POWER,
            IDC_CHK_MOD_TELEMETRY,
            IDC_CHK_MOD_NOTIF,
            IDC_CHK_MOD_TIMER,
            IDC_CHK_MOD_CLIP,
            IDC_CHK_MOD_LAUNCH,
            IDC_CHK_MOD_PRIVACY,
            IDC_CHK_MOD_BT,
            IDC_CHK_MOD_AUDIO_SW,
            IDC_CHK_MOD_APP_MIX,
            IDC_CHK_MOD_SHELF,
            IDC_CHK_MOD_UTILS,
            IDC_CHK_MOD_LYRICS,
            IDC_CHK_MOD_POMODORO,
            IDC_CHK_MOD_SCRATCH,
            IDC_CHK_MOD_OCR,
            IDC_CHK_SHOW_CLOCK,
            IDC_CHK_CLOCK_24H,
            IDC_CHK_SHOW_SECONDS,
            IDC_CHK_EXP_HOVER,
            IDC_CHK_EXP_MEDIA,
            IDC_CHK_EXP_VOL,
            IDC_CHK_AUTOSTART,
        ] {
            if let Some(h) = dlg_item(hwnd, id) {
                unsafe {
                    let _ = InvalidateRect(Some(h), None, true);
                }
            }
        }
    }

    fn emit_preview(&mut self, hwnd: HWND) {
        self.working_cfg.validate();
        self.dirty = true;
        self.status_text = "Live preview — unsaved changes".to_string();
        self.status_ok = false;
        self.refresh_readouts(hwnd);
        self.update_status_label(hwnd);
        self.sink
            .emit(AppEvent::ConfigReloaded(Box::new(self.working_cfg.clone())));
    }

    fn update_status_label(&self, hwnd: HWND) {
        set_text(hwnd, IDC_LBL_STATUS, &self.status_text);
        if let Some(h) = dlg_item(hwnd, IDC_LBL_STATUS) {
            unsafe {
                let _ = InvalidateRect(Some(h), None, true);
            }
        }
    }

    fn handle_slider(&mut self, hwnd: HWND, tb: HWND) {
        if self.updating_ui {
            return;
        }
        let id = unsafe { GetDlgCtrlID(tb) } as u16;
        let pos = unsafe { SendMessageW(tb, TBM_GETPOS, Some(WPARAM(0)), Some(LPARAM(0))).0 } as i32;
        let c = &mut self.working_cfg;
        let mut touched = true;
        match id {
            IDC_SL_OPACITY => c.material.opacity = pos as f32 / 100.0,
            IDC_SL_IDLE_OPACITY => c.material.idle_opacity = pos as f32 / 100.0,
            IDC_SL_BLUR => c.material.blur_strength = pos as f32 / 100.0,
            IDC_SL_PATINA => c.material.rust_patina = pos as f32 / 100.0,
            IDC_SL_FRESNEL => c.material.fresnel_strength = pos as f32 / 100.0,
            IDC_SL_CAUSTIC => c.material.caustic_intensity = pos as f32 / 100.0,
            IDC_SL_BLEED => c.material.album_art_bleed = pos as f32 / 100.0,
            IDC_SL_TEX_GRAIN => c.material.texture_grain = pos as f32 / 100.0,
            IDC_SL_GRAIN => c.material.noise_grain = pos as f32 / 1000.0,
            IDC_SL_SHADOW => c.material.shadow_strength = pos as f32 / 100.0,

            IDC_SL_SCALE => c.layout.scale = pos as f32 / 100.0,
            IDC_SL_COMPACT_W => c.layout.compact_width = pos as f32,
            IDC_SL_COMPACT_H => c.layout.compact_height = pos as f32,
            IDC_SL_EXPANDED_W => c.layout.expanded_width = pos as f32,
            IDC_SL_EXPANDED_H => c.layout.expanded_height = pos as f32,
            IDC_SL_RADIUS => c.layout.corner_radius = pos as f32,
            IDC_SL_OFFSET_X => c.layout.offset_x = pos as f32,
            IDC_SL_OFFSET_Y => c.layout.offset_y = pos as f32,

            IDC_SL_STIFFNESS => c.physics.stiffness = pos as f32,
            IDC_SL_DAMPING => c.physics.damping_ratio = pos as f32 / 100.0,
            IDC_SL_MASS => c.physics.mass = pos as f32 / 100.0,
            IDC_SL_STRETCH => c.physics.stretch_amount = pos as f32 / 100.0,
            IDC_SL_SQUASH => c.physics.squash_amount = pos as f32 / 100.0,
            IDC_SL_HOVER_LIFT => c.physics.hover_lift = pos as f32 / 10.0,

            IDC_SL_HOVER_DELAY => c.physics.hover_expand_delay_ms = pos.max(0) as u32,
            IDC_SL_COLLAPSE_DELAY => c.physics.collapse_delay_ms = pos.max(50) as u32,
            IDC_SL_TELEM_MS => c.behavior.telemetry_interval_ms = pos.max(250) as u32,
            IDC_SL_AUDIO_HUD_MS => c.behavior.audio_hud_duration_ms = pos.max(600) as u32,
            _ => touched = false,
        }
        if touched {
            self.emit_preview(hwnd);
        }
    }

    fn handle_command(&mut self, hwnd: HWND, id: u16, code: u16) {
        if self.updating_ui {
            return;
        }

        // Tab buttons
        if (IDC_TAB_BASE..IDC_TAB_BASE + TAB_NAMES.len() as u16).contains(&id) {
            self.switch_tab(hwnd, (id - IDC_TAB_BASE) as usize);
            return;
        }

        // Hex color live edits
        if code == EN_CHANGE as u16 && matches!(id, IDC_EDIT_TINT | IDC_EDIT_ACCENT | IDC_EDIT_RIM) {
            let txt = get_text(hwnd, id);
            if let Some(rgba) = parse_hex_color(&txt) {
                let norm = format_hex_rgb(rgba);
                let sw_id = match id {
                    IDC_EDIT_TINT => {
                        self.working_cfg.material.tint_hex = norm;
                        IDC_SWATCH_TINT
                    }
                    IDC_EDIT_ACCENT => {
                        self.working_cfg.material.accent_hex = norm;
                        IDC_SWATCH_ACCENT
                    }
                    _ => {
                        self.working_cfg.material.rim_hex = norm;
                        IDC_SWATCH_RIM
                    }
                };
                if let Some(sw) = dlg_item(hwnd, sw_id) {
                    unsafe {
                        let _ = InvalidateRect(Some(sw), None, true);
                    }
                }
                self.emit_preview(hwnd);
            }
            return;
        }

        // Combobox selections
        if code == CBN_SELCHANGE as u16 {
            let sel = get_combo_sel(hwnd, id);
            match id {
                IDC_CMB_PRESET => {
                    if let Some(&preset) = GlassPreset::ALL.get(sel) {
                        self.working_cfg.material.apply_preset(preset);
                        self.populate_controls(hwnd);
                        self.emit_preview(hwnd);
                    }
                }
                IDC_CMB_CORNER => {
                    if let Some(&cs) = CornerStyle::ALL.get(sel) {
                        self.working_cfg.material.corner_style = cs;
                        self.emit_preview(hwnd);
                    }
                }
                IDC_CMB_BORDER => {
                    if let Some(&bs) = BorderStyle::ALL.get(sel) {
                        self.working_cfg.material.border_style = bs;
                        self.emit_preview(hwnd);
                    }
                }
                IDC_CMB_EQ_STYLE => {
                    if let Some(&es) = EqStyle::ALL.get(sel) {
                        self.working_cfg.material.eq_style = es;
                        self.emit_preview(hwnd);
                    }
                }
                IDC_CMB_ANIM_STYLE => {
                    if let Some(&ast) = AnimationStyle::ALL.get(sel) {
                        ast.apply_to(&mut self.working_cfg.physics);
                        self.populate_controls(hwnd);
                        self.emit_preview(hwnd);
                    }
                }
                IDC_CMB_STYLE => {
                    self.working_cfg.layout.style = if sel == 1 {
                        PillStyle::NotchAttached
                    } else {
                        PillStyle::FloatingPill
                    };
                    self.emit_preview(hwnd);
                }
                IDC_CMB_COMPACT => {
                    if let Some(&cs) = CompactStyle::ALL.get(sel) {
                        self.working_cfg.layout.compact_style = cs;
                        self.emit_preview(hwnd);
                    }
                }
                IDC_CMB_MONITOR => {
                    self.working_cfg.layout.monitor = match sel {
                        0 => MonitorTarget::Primary,
                        1 => MonitorTarget::Cursor,
                        n => {
                            let idx = self
                                .monitors
                                .get(n.saturating_sub(2))
                                .map(|m| m.index)
                                .unwrap_or(0);
                            MonitorTarget::Index(idx)
                        }
                    };
                    self.emit_preview(hwnd);
                }
                IDC_CMB_ANCHOR => {
                    self.working_cfg.layout.anchor = match sel {
                        0 => AnchorHorizontal::Left,
                        2 => AnchorHorizontal::Right,
                        _ => AnchorHorizontal::Center,
                    };
                    self.emit_preview(hwnd);
                }
                IDC_CMB_FPS => {
                    self.working_cfg.physics.fps_cap = match sel {
                        0 => FpsCap::Eco30,
                        2 => FpsCap::Fluid120,
                        3 => FpsCap::Adaptive,
                        _ => FpsCap::Balanced60,
                    };
                    self.emit_preview(hwnd);
                }
                _ => {}
            }
            return;
        }

        // Buttons & owner-drawn checkboxes
        match id {
            IDC_BTN_SAVE => {
                self.working_cfg.validate();
                match config::save(&self.working_cfg) {
                    Ok(_) => {
                        self.saved_cfg = self.working_cfg.clone();
                        self.dirty = false;
                        self.status_text = "Saved to config.toml".to_string();
                        self.status_ok = true;
                        self.update_status_label(hwnd);
                        self.sink
                            .emit(AppEvent::ConfigReloaded(Box::new(self.working_cfg.clone())));
                    }
                    Err(e) => {
                        self.status_text = format!("Save error: {e}");
                        self.status_ok = false;
                        self.update_status_label(hwnd);
                    }
                }
            }
            IDC_BTN_REVERT => {
                self.working_cfg = self.saved_cfg.clone();
                self.dirty = false;
                self.status_text = "Reverted to saved config".to_string();
                self.status_ok = true;
                self.populate_controls(hwnd);
                self.sink
                    .emit(AppEvent::ConfigReloaded(Box::new(self.working_cfg.clone())));
            }
            IDC_BTN_DEFAULTS => {
                let keep_auto = self.autostart_checked;
                self.working_cfg = Config::default();
                self.working_cfg.behavior.auto_start = keep_auto;
                self.populate_controls(hwnd);
                self.emit_preview(hwnd);
            }
            IDC_BTN_OPEN_TOML => {
                open_config_file(&self.working_cfg);
            }
            IDC_BTN_EXPORT_SKIN => {
                let skin_name = self.working_cfg.material.preset.label().to_string();
                match self.working_cfg.export_skin_toml(&skin_name) {
                    Ok(path) => {
                        let fname = path
                            .file_name()
                            .map(|n| n.to_string_lossy().into_owned())
                            .unwrap_or_else(|| "skin.toml".to_string());
                        self.status_text = format!("Exported {fname}");
                        self.status_ok = true;
                        self.update_status_label(hwnd);
                    }
                    Err(e) => {
                        self.status_text = format!("Export error: {e}");
                        self.status_ok = false;
                        self.update_status_label(hwnd);
                    }
                }
            }
            IDC_BTN_SKINS_DIR => {
                open_skins_dir();
            }

            IDC_SWATCH_TINT | IDC_PICK_TINT => self.pick_color(hwnd, IDC_EDIT_TINT, IDC_SWATCH_TINT),
            IDC_SWATCH_ACCENT | IDC_PICK_ACCENT => self.pick_color(hwnd, IDC_EDIT_ACCENT, IDC_SWATCH_ACCENT),
            IDC_SWATCH_RIM | IDC_PICK_RIM => self.pick_color(hwnd, IDC_EDIT_RIM, IDC_SWATCH_RIM),

            IDC_FEEL_SNAPPY => {
                apply_feel_preset(&mut self.working_cfg, FeelPreset::Snappy);
                self.populate_controls(hwnd);
                self.emit_preview(hwnd);
            }
            IDC_FEEL_SILKY => {
                apply_feel_preset(&mut self.working_cfg, FeelPreset::Silky);
                self.populate_controls(hwnd);
                self.emit_preview(hwnd);
            }
            IDC_FEEL_VISCOUS => {
                apply_feel_preset(&mut self.working_cfg, FeelPreset::Viscous);
                self.populate_controls(hwnd);
                self.emit_preview(hwnd);
            }
            IDC_FEEL_BOUNCY => {
                apply_feel_preset(&mut self.working_cfg, FeelPreset::Bouncy);
                self.populate_controls(hwnd);
                self.emit_preview(hwnd);
            }

            IDC_CHK_AUTOSTART => {
                let next = !self.autostart_checked;
                match startup::set_enabled(next) {
                    Ok(()) => {
                        self.autostart_checked = next;
                        self.working_cfg.behavior.auto_start = next;
                        if let Some(h) = dlg_item(hwnd, IDC_CHK_AUTOSTART) {
                            unsafe {
                                let _ = InvalidateRect(Some(h), None, true);
                            }
                        }
                        self.emit_preview(hwnd);
                    }
                    Err(e) => {
                        self.status_text = format!("Startup error: {e}");
                        self.status_ok = false;
                        self.update_status_label(hwnd);
                    }
                }
            }

            IDC_CHK_ACRYLIC => {
                self.working_cfg.material.use_system_acrylic = !self.working_cfg.material.use_system_acrylic;
                self.toggle_done(hwnd, id);
            }
            IDC_CHK_BREATHING => {
                self.working_cfg.material.ambient_breathing = !self.working_cfg.material.ambient_breathing;
                self.toggle_done(hwnd, id);
            }
            IDC_CHK_ACCENT_ARTWORK => {
                self.working_cfg.material.accent_from_artwork = !self.working_cfg.material.accent_from_artwork;
                self.toggle_done(hwnd, id);
            }
            IDC_CHK_REDUCE_MOTION => {
                self.working_cfg.physics.reduce_motion = !self.working_cfg.physics.reduce_motion;
                self.toggle_done(hwnd, id);
            }
            IDC_CHK_ALWAYS_TOP => {
                self.working_cfg.behavior.always_on_top = !self.working_cfg.behavior.always_on_top;
                self.toggle_done(hwnd, id);
            }
            IDC_CHK_CLICK_THROUGH => {
                self.working_cfg.behavior.click_through_when_idle = !self.working_cfg.behavior.click_through_when_idle;
                self.toggle_done(hwnd, id);
            }
            IDC_CHK_FS_HIDE => {
                self.working_cfg.behavior.fullscreen_auto_hide = !self.working_cfg.behavior.fullscreen_auto_hide;
                self.toggle_done(hwnd, id);
            }
            IDC_CHK_MOD_MEDIA => {
                self.working_cfg.modules.media = !self.working_cfg.modules.media;
                self.toggle_done(hwnd, id);
            }
            IDC_CHK_MOD_AUDIO => {
                self.working_cfg.modules.audio = !self.working_cfg.modules.audio;
                self.toggle_done(hwnd, id);
            }
            IDC_CHK_MOD_POWER => {
                self.working_cfg.modules.power = !self.working_cfg.modules.power;
                self.toggle_done(hwnd, id);
            }
            IDC_CHK_MOD_TELEMETRY => {
                self.working_cfg.modules.telemetry = !self.working_cfg.modules.telemetry;
                self.toggle_done(hwnd, id);
            }
            IDC_CHK_MOD_NOTIF => {
                self.working_cfg.modules.notifications = !self.working_cfg.modules.notifications;
                self.toggle_done(hwnd, id);
            }
            IDC_CHK_MOD_TIMER => {
                self.working_cfg.modules.timer = !self.working_cfg.modules.timer;
                self.toggle_done(hwnd, id);
            }
            IDC_CHK_MOD_CLIP => {
                self.working_cfg.modules.clipboard = !self.working_cfg.modules.clipboard;
                self.toggle_done(hwnd, id);
            }
            IDC_CHK_MOD_LAUNCH => {
                self.working_cfg.modules.launcher = !self.working_cfg.modules.launcher;
                self.toggle_done(hwnd, id);
            }
            IDC_CHK_MOD_PRIVACY => {
                self.working_cfg.modules.privacy_dots = !self.working_cfg.modules.privacy_dots;
                self.toggle_done(hwnd, id);
            }
            IDC_CHK_MOD_BT => {
                self.working_cfg.modules.bluetooth_battery = !self.working_cfg.modules.bluetooth_battery;
                self.toggle_done(hwnd, id);
            }
            IDC_CHK_MOD_AUDIO_SW => {
                self.working_cfg.modules.audio_switcher = !self.working_cfg.modules.audio_switcher;
                self.toggle_done(hwnd, id);
            }
            IDC_CHK_MOD_APP_MIX => {
                self.working_cfg.modules.app_mixer = !self.working_cfg.modules.app_mixer;
                self.toggle_done(hwnd, id);
            }
            IDC_CHK_MOD_SHELF => {
                self.working_cfg.modules.file_shelf = !self.working_cfg.modules.file_shelf;
                self.toggle_done(hwnd, id);
            }
            IDC_CHK_MOD_UTILS => {
                self.working_cfg.modules.quick_utils = !self.working_cfg.modules.quick_utils;
                self.toggle_done(hwnd, id);
            }
            IDC_CHK_MOD_LYRICS => {
                self.working_cfg.modules.lyrics = !self.working_cfg.modules.lyrics;
                self.toggle_done(hwnd, id);
            }
            IDC_CHK_MOD_POMODORO => {
                self.working_cfg.modules.pomodoro = !self.working_cfg.modules.pomodoro;
                self.toggle_done(hwnd, id);
            }
            IDC_CHK_MOD_SCRATCH => {
                self.working_cfg.modules.scratchpad = !self.working_cfg.modules.scratchpad;
                self.toggle_done(hwnd, id);
            }
            IDC_CHK_MOD_OCR => {
                self.working_cfg.modules.ocr = !self.working_cfg.modules.ocr;
                self.toggle_done(hwnd, id);
            }
            IDC_CHK_SHOW_CLOCK => {
                self.working_cfg.behavior.show_clock_when_idle = !self.working_cfg.behavior.show_clock_when_idle;
                self.toggle_done(hwnd, id);
            }
            IDC_CHK_CLOCK_24H => {
                self.working_cfg.behavior.clock_24h = !self.working_cfg.behavior.clock_24h;
                self.toggle_done(hwnd, id);
            }
            IDC_CHK_SHOW_SECONDS => {
                self.working_cfg.behavior.show_seconds = !self.working_cfg.behavior.show_seconds;
                self.toggle_done(hwnd, id);
            }
            IDC_CHK_EXP_HOVER => {
                self.working_cfg.behavior.expand_on_hover = !self.working_cfg.behavior.expand_on_hover;
                self.toggle_done(hwnd, id);
            }
            IDC_CHK_EXP_MEDIA => {
                self.working_cfg.behavior.expand_on_media_change = !self.working_cfg.behavior.expand_on_media_change;
                self.toggle_done(hwnd, id);
            }
            IDC_CHK_EXP_VOL => {
                self.working_cfg.behavior.expand_on_volume_change = !self.working_cfg.behavior.expand_on_volume_change;
                self.toggle_done(hwnd, id);
            }
            _ => {}
        }
    }

    fn toggle_done(&mut self, hwnd: HWND, id: u16) {
        if let Some(h) = dlg_item(hwnd, id) {
            unsafe {
                let _ = InvalidateRect(Some(h), None, true);
            }
        }
        self.emit_preview(hwnd);
    }

    fn pick_color(&mut self, hwnd: HWND, edit_id: u16, swatch_id: u16) {
        let current_hex = match edit_id {
            IDC_EDIT_TINT => self.working_cfg.material.tint_hex.as_str(),
            IDC_EDIT_ACCENT => self.working_cfg.material.accent_hex.as_str(),
            _ => self.working_cfg.material.rim_hex.as_str(),
        };
        let initial = parse_hex_color(current_hex).unwrap_or(ColorRgba::WHITE);

        let mut cc = CHOOSECOLORW {
            lStructSize: std::mem::size_of::<CHOOSECOLORW>() as u32,
            hwndOwner: hwnd,
            rgbResult: COLORREF(initial.to_colorref()),
            lpCustColors: self.custom_colors.as_mut_ptr(),
            Flags: CC_FULLOPEN | CC_RGBINIT | CC_ANYCOLOR,
            ..Default::default()
        };

        // SAFETY: Standard Win32 common color dialog modal to settings window.
        let picked = unsafe { ChooseColorW(&mut cc).as_bool() };
        if picked {
            let hex = format_hex_rgb(colorref_to_rgba(cc.rgbResult.0));
            match edit_id {
                IDC_EDIT_TINT => self.working_cfg.material.tint_hex = hex.clone(),
                IDC_EDIT_ACCENT => self.working_cfg.material.accent_hex = hex.clone(),
                _ => self.working_cfg.material.rim_hex = hex.clone(),
            }
            self.updating_ui = true;
            set_text(hwnd, edit_id, &hex);
            self.updating_ui = false;
            if let Some(sw) = dlg_item(hwnd, swatch_id) {
                unsafe {
                    let _ = InvalidateRect(Some(sw), None, true);
                }
            }
            self.emit_preview(hwnd);
        }
    }

    fn draw_owner_item(&self, dis: &DRAWITEMSTRUCT) {
        if dis.CtlType != ODT_BUTTON {
            return;
        }
        let id = dis.CtlID as u16;
        let hdc = dis.hDC;
        let rc = dis.rcItem;
        let pressed = (dis.itemState.0 & ODS_SELECTED.0) != 0;

        // Color swatch buttons
        if matches!(id, IDC_SWATCH_TINT | IDC_SWATCH_ACCENT | IDC_SWATCH_RIM) {
            let hex = match id {
                IDC_SWATCH_TINT => &self.working_cfg.material.tint_hex,
                IDC_SWATCH_ACCENT => &self.working_cfg.material.accent_hex,
                _ => &self.working_cfg.material.rim_hex,
            };
            let cr = parse_hex_color(hex)
                .unwrap_or(ColorRgba::BLACK)
                .to_colorref();
            unsafe {
                let b = CreateSolidBrush(COLORREF(cr));
                let old_b = SelectObject(hdc, HGDIOBJ(b.0));
                let old_p = SelectObject(hdc, HGDIOBJ(self.border_pen.0));
                let r = self.px(6);
                let _ = RoundRect(hdc, rc.left, rc.top, rc.right, rc.bottom, r, r);
                SelectObject(hdc, old_b);
                SelectObject(hdc, old_p);
                let _ = DeleteObject(HGDIOBJ(b.0));
            }
            return;
        }

        // Custom sleek dark checkboxes
        if let Some(checked) = self.checkbox_value(id) {
            let text = get_window_text(dis.hwndItem);
            unsafe {
                FillRect(hdc, &rc, self.surface_brush);
                let box_sz = self.px(16);
                let bx = rc.left + self.px(1);
                let by = rc.top + (rc.bottom - rc.top - box_sz) / 2;

                let fill_cr = if checked { CLR_ACCENT } else { CLR_CONTROL };
                let border_cr = if checked { CLR_ACCENT_HOVER } else { CLR_BORDER };
                let fill_b = CreateSolidBrush(COLORREF(fill_cr));
                let pen = CreatePen(PS_SOLID, 1, COLORREF(border_cr));
                let old_b = SelectObject(hdc, HGDIOBJ(fill_b.0));
                let old_p = SelectObject(hdc, HGDIOBJ(pen.0));
                let _ = RoundRect(hdc, bx, by, bx + box_sz, by + box_sz, self.px(5), self.px(5));
                SelectObject(hdc, old_b);
                SelectObject(hdc, old_p);
                let _ = DeleteObject(HGDIOBJ(fill_b.0));
                let _ = DeleteObject(HGDIOBJ(pen.0));

                if checked {
                    let old_f = SelectObject(hdc, HGDIOBJ(self.font_bold.0));
                    SetBkMode(hdc, TRANSPARENT);
                    SetTextColor(hdc, COLORREF(rgb_to_cr(255, 250, 245)));
                    let mut chk_rc = RECT {
                        left: bx,
                        top: by - self.px(1),
                        right: bx + box_sz,
                        bottom: by + box_sz,
                    };
                    let mut glyph = to_wide("✓");
                    let glen = glyph.len().saturating_sub(1);
                    DrawTextW(hdc, &mut glyph[..glen], &mut chk_rc, DT_CENTER | DT_VCENTER | DT_SINGLELINE);
                    SelectObject(hdc, old_f);
                }

                let old_f = SelectObject(hdc, HGDIOBJ(self.font_body.0));
                SetBkMode(hdc, TRANSPARENT);
                SetTextColor(hdc, COLORREF(CLR_TEXT));
                let mut trc = RECT {
                    left: bx + box_sz + self.px(8),
                    top: rc.top,
                    right: rc.right,
                    bottom: rc.bottom,
                };
                let mut wtxt = to_wide(&text);
                let len = wtxt.len().saturating_sub(1);
                DrawTextW(hdc, &mut wtxt[..len], &mut trc, DT_LEFT | DT_VCENTER | DT_SINGLELINE);
                SelectObject(hdc, old_f);
            }
            return;
        }

        // Tab buttons
        if (IDC_TAB_BASE..IDC_TAB_BASE + TAB_NAMES.len() as u16).contains(&id) {
            let idx = (id - IDC_TAB_BASE) as usize;
            let active = idx == self.active_tab;
            let text = TAB_NAMES[idx];
            unsafe {
                let bg = if active { CLR_SURFACE } else if pressed { CLR_CONTROL_PRESSED } else { CLR_BG };
                let b = CreateSolidBrush(COLORREF(bg));
                let pen = CreatePen(PS_SOLID, 1, COLORREF(if active { CLR_BORDER } else { CLR_BG }));
                let old_b = SelectObject(hdc, HGDIOBJ(b.0));
                let old_p = SelectObject(hdc, HGDIOBJ(pen.0));
                let r = self.px(6);
                let _ = RoundRect(hdc, rc.left, rc.top, rc.right, rc.bottom, r, r);
                SelectObject(hdc, old_b);
                SelectObject(hdc, old_p);
                let _ = DeleteObject(HGDIOBJ(b.0));
                let _ = DeleteObject(HGDIOBJ(pen.0));

                if active {
                    let bar_rc = RECT {
                        left: rc.left + self.px(16),
                        top: rc.bottom - self.px(3),
                        right: rc.right - self.px(16),
                        bottom: rc.bottom,
                    };
                    let ab = CreateSolidBrush(COLORREF(CLR_ACCENT));
                    FillRect(hdc, &bar_rc, ab);
                    let _ = DeleteObject(HGDIOBJ(ab.0));
                }

                let font = if active { self.font_bold } else { self.font_body };
                let old_f = SelectObject(hdc, HGDIOBJ(font.0));
                SetBkMode(hdc, TRANSPARENT);
                SetTextColor(hdc, COLORREF(if active { CLR_TEXT } else { CLR_TEXT_MUTED }));
                let mut trc = rc;
                let mut wtxt = to_wide(text);
                let len = wtxt.len().saturating_sub(1);
                DrawTextW(hdc, &mut wtxt[..len], &mut trc, DT_CENTER | DT_VCENTER | DT_SINGLELINE);
                SelectObject(hdc, old_f);
            }
            return;
        }

        // Flat dark push buttons (primary accent fill for Save)
        let is_primary = id == IDC_BTN_SAVE;
        let fill_cr = if is_primary {
            if pressed { rgb_to_cr(192, 92, 46) } else { CLR_ACCENT }
        } else if pressed {
            CLR_CONTROL_PRESSED
        } else {
            CLR_CONTROL
        };
        let border_cr = if is_primary { CLR_ACCENT_HOVER } else { CLR_BORDER };
        let text = get_window_text(dis.hwndItem);

        unsafe {
            let b = CreateSolidBrush(COLORREF(fill_cr));
            let p = CreatePen(PS_SOLID, 1, COLORREF(border_cr));
            let old_b = SelectObject(hdc, HGDIOBJ(b.0));
            let old_p = SelectObject(hdc, HGDIOBJ(p.0));
            let r = self.px(6);
            let _ = RoundRect(hdc, rc.left, rc.top, rc.right, rc.bottom, r, r);
            SelectObject(hdc, old_b);
            SelectObject(hdc, old_p);
            let _ = DeleteObject(HGDIOBJ(b.0));
            let _ = DeleteObject(HGDIOBJ(p.0));

            let font = if is_primary { self.font_bold } else { self.font_body };
            let old_f = SelectObject(hdc, HGDIOBJ(font.0));
            SetBkMode(hdc, TRANSPARENT);
            SetTextColor(hdc, COLORREF(if is_primary { rgb_to_cr(255, 249, 244) } else { CLR_TEXT }));
            let mut trc = rc;
            let mut wtxt = to_wide(&text);
            let len = wtxt.len().saturating_sub(1);
            DrawTextW(hdc, &mut wtxt[..len], &mut trc, DT_CENTER | DT_VCENTER | DT_SINGLELINE);
            SelectObject(hdc, old_f);
        }
    }

    fn paint_backdrop(&self, hwnd: HWND, hdc: HDC) {
        let mut rc = RECT::default();
        unsafe {
            let _ = GetClientRect(hwnd, &mut rc);
            FillRect(hdc, &rc, self.bg_brush);

            // Title & subtitle
            SetBkMode(hdc, TRANSPARENT);
            let old_f = SelectObject(hdc, HGDIOBJ(self.font_title.0));
            SetTextColor(hdc, COLORREF(CLR_TEXT));
            let mut trc = RECT {
                left: self.px(20),
                top: self.px(12),
                right: rc.right - self.px(180),
                bottom: self.px(38),
            };
            let mut title = to_wide("Rust Island");
            let tlen = title.len() - 1;
            DrawTextW(hdc, &mut title[..tlen], &mut trc, DT_LEFT | DT_VCENTER | DT_SINGLELINE);

            SelectObject(hdc, HGDIOBJ(self.font_small.0));
            SetTextColor(hdc, COLORREF(CLR_TEXT_MUTED));
            let mut src = RECT {
                left: self.px(20),
                top: self.px(36),
                right: rc.right - self.px(180),
                bottom: self.px(54),
            };
            let mut sub = to_wide("Liquid Glass  •  Physics  •  Adaptive Modules");
            let slen = sub.len() - 1;
            DrawTextW(hdc, &mut sub[..slen], &mut src, DT_LEFT | DT_VCENTER | DT_SINGLELINE);
            SelectObject(hdc, old_f);

            // Elevated surface card holding active tab content
            let pad = self.px(20);
            let card_top = self.px(96);
            let card_bot = rc.bottom - self.px(64);
            let old_b = SelectObject(hdc, HGDIOBJ(self.surface_brush.0));
            let old_p = SelectObject(hdc, HGDIOBJ(self.border_pen.0));
            let r = self.px(10);
            let _ = RoundRect(hdc, pad, card_top, rc.right - pad, card_bot, r, r);
            SelectObject(hdc, old_b);
            SelectObject(hdc, old_p);
        }
    }

    fn make_static(
        &self,
        parent: HWND,
        id: u16,
        text: &str,
        x: i32,
        y: i32,
        w: i32,
        h: i32,
        right_align: bool,
        font: HFONT,
    ) -> HWND {
        let wt = to_wide(text);
        let align = if right_align { SS_RIGHT } else { SS_LEFT };
        unsafe {
            let child = CreateWindowExW(
                Default::default(),
                w!("STATIC"),
                PCWSTR(wt.as_ptr()),
                WS_CHILD | WS_VISIBLE | windows::Win32::UI::WindowsAndMessaging::WINDOW_STYLE(align),
                x,
                y,
                w,
                h,
                Some(parent),
                Some(HMENU(id as usize as *mut c_void)),
                None,
                None,
            )
            .unwrap_or_default();
            SendMessageW(
                child,
                windows::Win32::UI::WindowsAndMessaging::WM_SETFONT,
                Some(WPARAM(font.0 as usize)),
                Some(LPARAM(1)),
            );
            child
        }
    }

    fn make_owner_btn(&self, parent: HWND, id: u16, text: &str, x: i32, y: i32, w: i32, h: i32) -> HWND {
        let wt = to_wide(text);
        unsafe {
            let child = CreateWindowExW(
                Default::default(),
                w!("BUTTON"),
                PCWSTR(wt.as_ptr()),
                WS_CHILD | WS_VISIBLE | WS_TABSTOP | windows::Win32::UI::WindowsAndMessaging::WINDOW_STYLE(BS_OWNERDRAW as u32),
                x,
                y,
                w,
                h,
                Some(parent),
                Some(HMENU(id as usize as *mut c_void)),
                None,
                None,
            )
            .unwrap_or_default();
            SendMessageW(
                child,
                windows::Win32::UI::WindowsAndMessaging::WM_SETFONT,
                Some(WPARAM(self.font_body.0 as usize)),
                Some(LPARAM(1)),
            );
            child
        }
    }

    fn make_edit(&self, parent: HWND, id: u16, x: i32, y: i32, w: i32, h: i32) -> HWND {
        unsafe {
            let child = CreateWindowExW(
                Default::default(),
                w!("EDIT"),
                w!(""),
                WS_CHILD | WS_VISIBLE | WS_TABSTOP | WS_BORDER | windows::Win32::UI::WindowsAndMessaging::WINDOW_STYLE(ES_AUTOHSCROLL as u32),
                x,
                y,
                w,
                h,
                Some(parent),
                Some(HMENU(id as usize as *mut c_void)),
                None,
                None,
            )
            .unwrap_or_default();
            SendMessageW(
                child,
                windows::Win32::UI::WindowsAndMessaging::WM_SETFONT,
                Some(WPARAM(self.font_mono.0 as usize)),
                Some(LPARAM(1)),
            );
            child
        }
    }

    fn make_combo(&self, parent: HWND, id: u16, x: i32, y: i32, w: i32, h: i32) -> HWND {
        unsafe {
            let child = CreateWindowExW(
                Default::default(),
                w!("COMBOBOX"),
                w!(""),
                WS_CHILD | WS_VISIBLE | WS_TABSTOP | WS_VSCROLL | windows::Win32::UI::WindowsAndMessaging::WINDOW_STYLE(CBS_DROPDOWNLIST as u32),
                x,
                y,
                w,
                h,
                Some(parent),
                Some(HMENU(id as usize as *mut c_void)),
                None,
                None,
            )
            .unwrap_or_default();
            SendMessageW(
                child,
                windows::Win32::UI::WindowsAndMessaging::WM_SETFONT,
                Some(WPARAM(self.font_body.0 as usize)),
                Some(LPARAM(1)),
            );
            child
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn make_trackbar(&self, parent: HWND, id: u16, x: i32, y: i32, w: i32, h: i32, min: i32, max: i32) -> HWND {
        unsafe {
            let style = WS_CHILD
                | WS_VISIBLE
                | WS_TABSTOP
                | windows::Win32::UI::WindowsAndMessaging::WINDOW_STYLE(TBS_HORZ | TBS_NOTICKS);
            let _ = TBS_AUTOTICKS;
            let child = CreateWindowExW(
                Default::default(),
                TRACKBAR_CLASSW,
                w!(""),
                style,
                x,
                y,
                w,
                h,
                Some(parent),
                Some(HMENU(id as usize as *mut c_void)),
                None,
                None,
            )
            .unwrap_or_default();
            let packed = ((max as u16) as usize) << 16 | ((min as u16) as usize);
            SendMessageW(child, TBM_SETRANGE, Some(WPARAM(1)), Some(LPARAM(packed as isize)));
            child
        }
    }
}

impl Drop for SettingsState {
    fn drop(&mut self) {
        unsafe {
            for h in [
                HGDIOBJ(self.bg_brush.0),
                HGDIOBJ(self.surface_brush.0),
                HGDIOBJ(self.control_brush.0),
                HGDIOBJ(self.border_pen.0),
                HGDIOBJ(self.accent_pen.0),
                HGDIOBJ(self.font_title.0),
                HGDIOBJ(self.font_body.0),
                HGDIOBJ(self.font_small.0),
                HGDIOBJ(self.font_bold.0),
                HGDIOBJ(self.font_mono.0),
            ] {
                if !h.0.is_null() {
                    let _ = DeleteObject(h);
                }
            }
        }
    }
}

// ---------------------------------------------------------------------------
// Win32 Window Class & Procedure
// ---------------------------------------------------------------------------

fn ensure_window_class() {
    REGISTER_ONCE.call_once(|| unsafe {
        let icc = INITCOMMONCONTROLSEX {
            dwSize: std::mem::size_of::<INITCOMMONCONTROLSEX>() as u32,
            dwICC: ICC_BAR_CLASSES | ICC_STANDARD_CLASSES,
        };
        let _ = InitCommonControlsEx(&icc);

        let hinst = GetModuleHandleW(PCWSTR::null()).unwrap_or_default();
        let cursor = LoadCursorW(None, IDC_ARROW).unwrap_or_default();
        let wc = WNDCLASSEXW {
            cbSize: std::mem::size_of::<WNDCLASSEXW>() as u32,
            lpfnWndProc: Some(settings_wndproc),
            hInstance: HINSTANCE(hinst.0),
            hCursor: cursor,
            hbrBackground: HBRUSH::default(),
            lpszClassName: SETTINGS_CLASS_NAME,
            ..Default::default()
        };
        let _ = RegisterClassExW(&wc);
    });
}

unsafe extern "system" fn settings_wndproc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    if msg == WM_CREATE {
        let cs = unsafe {
            &*(lparam.0 as *const windows::Win32::UI::WindowsAndMessaging::CREATESTRUCTW)
        };
        let ptr = cs.lpCreateParams as *mut SettingsState;
        unsafe {
            SetWindowLongPtrW(hwnd, GWLP_USERDATA, ptr as isize);
            if let Some(st) = ptr.as_mut() {
                st.init_gdi(hwnd);
                st.build_ui(hwnd);
            }
        }
        return LRESULT(0);
    }

    let ptr = unsafe { GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *mut SettingsState };
    let Some(st) = (unsafe { ptr.as_mut() }) else {
        return unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) };
    };

    match msg {
        WM_PAINT => {
            let mut ps = windows::Win32::Graphics::Gdi::PAINTSTRUCT::default();
            unsafe {
                let hdc = windows::Win32::Graphics::Gdi::BeginPaint(hwnd, &mut ps);
                st.paint_backdrop(hwnd, hdc);
                let _ = windows::Win32::Graphics::Gdi::EndPaint(hwnd, &ps);
            }
            LRESULT(0)
        }
        WM_CTLCOLORDLG => LRESULT(st.bg_brush.0 as isize),
        WM_CTLCOLORSTATIC => {
            let hdc = HDC(wparam.0 as *mut c_void);
            let child = HWND(lparam.0 as *mut c_void);
            let id = unsafe { GetDlgCtrlID(child) } as u16;
            unsafe {
                SetBkMode(hdc, TRANSPARENT);
                if id == IDC_LBL_PRESET_BADGE {
                    SetTextColor(hdc, COLORREF(CLR_ACCENT_HOVER));
                    return LRESULT(st.bg_brush.0 as isize);
                }
                if id == IDC_LBL_STATUS {
                    let clr = if st.status_ok {
                        CLR_STATUS_OK
                    } else {
                        CLR_STATUS_WARN
                    };
                    SetTextColor(hdc, COLORREF(clr));
                    return LRESULT(st.bg_brush.0 as isize);
                }
                if id >= VAL_ID_OFFSET {
                    SetTextColor(hdc, COLORREF(CLR_TEXT_MUTED));
                } else {
                    SetTextColor(hdc, COLORREF(CLR_TEXT));
                }
                SetBkColor(hdc, COLORREF(CLR_SURFACE));
            }
            LRESULT(st.surface_brush.0 as isize)
        }
        WM_CTLCOLOREDIT | WM_CTLCOLORLISTBOX => {
            let hdc = HDC(wparam.0 as *mut c_void);
            unsafe {
                SetTextColor(hdc, COLORREF(CLR_TEXT));
                SetBkColor(hdc, COLORREF(CLR_CONTROL));
            }
            LRESULT(st.control_brush.0 as isize)
        }
        WM_CTLCOLORBTN => LRESULT(st.surface_brush.0 as isize),
        WM_DRAWITEM => {
            let dis = unsafe { &*(lparam.0 as *const DRAWITEMSTRUCT) };
            st.draw_owner_item(dis);
            LRESULT(1)
        }
        WM_HSCROLL => {
            if lparam.0 != 0 {
                st.handle_slider(hwnd, HWND(lparam.0 as *mut c_void));
            }
            LRESULT(0)
        }
        WM_COMMAND => {
            let id = (wparam.0 & 0xFFFF) as u16;
            let code = ((wparam.0 >> 16) & 0xFFFF) as u16;
            st.handle_command(hwnd, id, code);
            LRESULT(0)
        }
        WM_SETTINGS_SYNC_REQ => {
            st.populate_controls(hwnd);
            LRESULT(0)
        }
        WM_CLOSE => {
            unsafe {
                let _ = DestroyWindow(hwnd);
            }
            LRESULT(0)
        }
        WM_NCDESTROY => {
            unsafe {
                SetWindowLongPtrW(hwnd, GWLP_USERDATA, 0);
                drop(Box::from_raw(ptr));
            }
            LRESULT(0)
        }
        _ => unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) },
    }
}

// ---------------------------------------------------------------------------
// Small Win32 control utilities
// ---------------------------------------------------------------------------

#[inline]
const fn rgb_to_cr(r: u8, g: u8, b: u8) -> u32 {
    (r as u32) | ((g as u32) << 8) | ((b as u32) << 16)
}

unsafe fn make_font(height: i32, weight: i32, primary: &str, _fallback: &str) -> HFONT {
    let face = to_wide(primary);
    unsafe {
        CreateFontW(
            height,
            0,
            0,
            0,
            weight,
            0,
            0,
            0,
            DEFAULT_CHARSET,
            FONT_OUTPUT_PRECISION(0),
            FONT_CLIP_PRECISION(0),
            CLEARTYPE_QUALITY,
            0,
            PCWSTR(face.as_ptr()),
        )
    }
}

fn dlg_item(parent: HWND, id: u16) -> Option<HWND> {
    let h = unsafe {
        windows::Win32::UI::WindowsAndMessaging::GetDlgItem(Some(parent), id as i32)
    }
    .ok()?;
    if h.is_invalid() { None } else { Some(h) }
}

fn set_text(parent: HWND, id: u16, text: &str) {
    if let Some(h) = dlg_item(parent, id) {
        let w = to_wide(text);
        unsafe {
            let _ = SetWindowTextW(h, PCWSTR(w.as_ptr()));
        }
    }
}

fn get_text(parent: HWND, id: u16) -> String {
    dlg_item(parent, id).map(get_window_text).unwrap_or_default()
}

fn get_window_text(hwnd: HWND) -> String {
    let mut buf = [0u16; 256];
    let len = unsafe { GetWindowTextW(hwnd, &mut buf) };
    if len <= 0 {
        return String::new();
    }
    String::from_utf16_lossy(&buf[..len as usize])
}

fn set_slider(parent: HWND, id: u16, value: i32) {
    if let Some(h) = dlg_item(parent, id) {
        unsafe {
            SendMessageW(h, TBM_SETPOS, Some(WPARAM(1)), Some(LPARAM(value as isize)));
        }
    }
}

fn set_combo_sel(parent: HWND, id: u16, index: usize) {
    if let Some(h) = dlg_item(parent, id) {
        unsafe {
            SendMessageW(h, CB_SETCURSEL, Some(WPARAM(index)), Some(LPARAM(0)));
        }
    }
}

fn get_combo_sel(parent: HWND, id: u16) -> usize {
    dlg_item(parent, id)
        .map(|h| unsafe {
            let r = SendMessageW(h, CB_GETCURSEL, Some(WPARAM(0)), Some(LPARAM(0))).0;
            r.max(0) as usize
        })
        .unwrap_or(0)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn feel_presets_validate_cleanly() {
        for feel in [
            FeelPreset::Snappy,
            FeelPreset::Silky,
            FeelPreset::Viscous,
            FeelPreset::Bouncy,
        ] {
            let mut cfg = Config::default();
            apply_feel_preset(&mut cfg, feel);
            let before = cfg.physics.clone();
            cfg.validate();
            assert_eq!(cfg.physics, before, "feel preset {feel:?} exceeded valid range");
        }
    }

    #[test]
    fn settings_window_initial_state_is_closed() {
        let sink = EventSink::new(|_| {});
        let mut win = SettingsWindow::new(sink);
        assert!(!win.is_open());
        win.sync_config(&Config::default());
        win.close();
        assert!(!win.is_open());
    }
}
