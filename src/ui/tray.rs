//! System tray icon (`Shell_NotifyIconW`) and dark-mode context menu.
//!
//! Uses a crisp programmatically rasterized high-DPI rust-glass pill icon
//! (no external `.ico` asset dependency).

use windows::Win32::Foundation::{HWND, POINT};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::HiDpi::{GetDpiForWindow, GetSystemMetricsForDpi};
use windows::Win32::UI::Shell::{
    NIF_ICON, NIF_MESSAGE, NIF_TIP, NIM_ADD, NIM_DELETE, NIM_MODIFY, NOTIFYICONDATAW,
    Shell_NotifyIconW, ShellExecuteW,
};
use windows::Win32::UI::WindowsAndMessaging::{
    AppendMenuW, CreatePopupMenu, DestroyIcon, DestroyMenu, GetCursorPos, HICON, MF_CHECKED,
    MF_POPUP, MF_SEPARATOR, MF_STRING, MF_UNCHECKED, SM_CXSMICON, SetForegroundWindow,
    SW_SHOWNORMAL, TPM_BOTTOMALIGN, TPM_LEFTALIGN, TPM_NONOTIFY, TPM_RETURNCMD, TrackPopupMenu,
    WM_CONTEXTMENU, WM_LBUTTONDBLCLK, WM_LBUTTONUP, WM_RBUTTONUP,
};
use windows::core::{PCWSTR, w};

use crate::config::{self, CompactStyle, Config, FpsCap, GlassPreset, MonitorTarget, PillStyle};
use crate::model::{AppEvent, ColorRgba, IslandMode, MonitorInfo};
use crate::sensors::EventSink;
use crate::ui::helpers::{create_tray_icon, enable_dark_menus, hwnd_from_raw, parse_hex_color, to_wide};
use crate::ui::startup;

/// Window message forwarded from `window.rs` to `TrayController::handle_message`.
const WM_APP_TRAY_MSG: u32 = crate::window::WM_APP_TRAY;
const TRAY_ICON_UID: u32 = 0x5255_5354; // "RUST"

// ---------------------------------------------------------------------------
// Menu command IDs & pure mapping (unit-tested)
// ---------------------------------------------------------------------------

pub const IDM_TOGGLE_EXPAND: u32 = 1001;
pub const IDM_TOGGLE_VISIBLE: u32 = 1002;
pub const IDM_OPEN_SETTINGS: u32 = 1003;
pub const IDM_OPEN_CONFIG: u32 = 1004;
pub const IDM_RESET_DEFAULTS: u32 = 1005;
pub const IDM_TOGGLE_AUTOSTART: u32 = 1006;
pub const IDM_EXIT: u32 = 1007;
pub const IDM_OPEN_SKINS: u32 = 1008;

pub const IDM_PRESET_BASE: u32 = 1100; // 1100..1119 (20 curated skins)

pub const IDM_STYLE_FLOATING: u32 = 1200;
pub const IDM_STYLE_NOTCH: u32 = 1201;

pub const IDM_COMPACT_BASE: u32 = 1220; // 1220..1224 (CompactStyle::ALL)

pub const IDM_FPS_ECO: u32 = 1300;
pub const IDM_FPS_BALANCED: u32 = 1301;
pub const IDM_FPS_FLUID: u32 = 1302;
pub const IDM_FPS_ADAPTIVE: u32 = 1303;

pub const IDM_MOD_MEDIA: u32 = 1400;
pub const IDM_MOD_AUDIO: u32 = 1401;
pub const IDM_MOD_TELEMETRY: u32 = 1402;
pub const IDM_MOD_POWER: u32 = 1403;
pub const IDM_MOD_NOTIFICATIONS: u32 = 1404;
pub const IDM_MOD_TIMER: u32 = 1405;
pub const IDM_MOD_CLIPBOARD: u32 = 1406;
pub const IDM_MOD_LAUNCHER: u32 = 1407;
pub const IDM_MOD_PRIVACY_DOTS: u32 = 1408;
pub const IDM_MOD_BT_BATTERY: u32 = 1409;
pub const IDM_MOD_AUDIO_SWITCHER: u32 = 1410;
pub const IDM_MOD_APP_MIXER: u32 = 1411;
pub const IDM_MOD_FILE_SHELF: u32 = 1412;
pub const IDM_MOD_QUICK_UTILS: u32 = 1413;
pub const IDM_MOD_LYRICS: u32 = 1414;
pub const IDM_MOD_POMODORO: u32 = 1415;
pub const IDM_MOD_SCRATCHPAD: u32 = 1416;
pub const IDM_MOD_OCR: u32 = 1417;
pub const IDM_OPT_CLICK_THROUGH: u32 = 1420;
pub const IDM_OPT_FULLSCREEN_HIDE: u32 = 1421;
pub const IDM_OPT_ALWAYS_ON_TOP: u32 = 1422;

pub const IDM_MON_PRIMARY: u32 = 1500;
pub const IDM_MON_CURSOR: u32 = 1501;
pub const IDM_MON_INDEX_BASE: u32 = 1510; // 1510..1525

/// Pure semantic representation of every tray menu item.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TrayAction {
    ToggleExpand,
    ToggleVisible,
    SetPreset(GlassPreset),
    SetStyle(PillStyle),
    SetCompactStyle(CompactStyle),
    SetFps(FpsCap),
    ToggleMedia,
    ToggleAudio,
    ToggleTelemetry,
    TogglePower,
    ToggleNotifications,
    ToggleTimer,
    ToggleClipboard,
    ToggleLauncher,
    TogglePrivacyDots,
    ToggleBluetoothBattery,
    ToggleAudioSwitcher,
    ToggleAppMixer,
    ToggleFileShelf,
    ToggleQuickUtils,
    ToggleLyrics,
    TogglePomodoro,
    ToggleScratchpad,
    ToggleOcr,
    ToggleClickThrough,
    ToggleFullscreenHide,
    ToggleAlwaysOnTop,
    SetMonitor(MonitorTarget),
    ToggleAutostart,
    OpenSettings,
    OpenConfigFile,
    OpenSkinsFolder,
    ResetDefaults,
    Exit,
}

pub fn preset_to_menu_id(preset: GlassPreset) -> u32 {
    let idx = GlassPreset::ALL
        .iter()
        .position(|&p| p == preset)
        .unwrap_or(0);
    IDM_PRESET_BASE + idx as u32
}

pub fn compact_style_to_menu_id(style: CompactStyle) -> u32 {
    let idx = CompactStyle::ALL
        .iter()
        .position(|&s| s == style)
        .unwrap_or(0);
    IDM_COMPACT_BASE + idx as u32
}

pub fn fps_to_menu_id(fps: FpsCap) -> u32 {
    match fps {
        FpsCap::Eco30 => IDM_FPS_ECO,
        FpsCap::Balanced60 => IDM_FPS_BALANCED,
        FpsCap::Fluid120 => IDM_FPS_FLUID,
        FpsCap::Adaptive => IDM_FPS_ADAPTIVE,
    }
}

pub fn menu_id_to_action(id: u32) -> Option<TrayAction> {
    match id {
        IDM_TOGGLE_EXPAND => Some(TrayAction::ToggleExpand),
        IDM_TOGGLE_VISIBLE => Some(TrayAction::ToggleVisible),
        IDM_OPEN_SETTINGS => Some(TrayAction::OpenSettings),
        IDM_OPEN_CONFIG => Some(TrayAction::OpenConfigFile),
        IDM_OPEN_SKINS => Some(TrayAction::OpenSkinsFolder),
        IDM_RESET_DEFAULTS => Some(TrayAction::ResetDefaults),
        IDM_TOGGLE_AUTOSTART => Some(TrayAction::ToggleAutostart),
        IDM_EXIT => Some(TrayAction::Exit),

        IDM_STYLE_FLOATING => Some(TrayAction::SetStyle(PillStyle::FloatingPill)),
        IDM_STYLE_NOTCH => Some(TrayAction::SetStyle(PillStyle::NotchAttached)),

        IDM_FPS_ECO => Some(TrayAction::SetFps(FpsCap::Eco30)),
        IDM_FPS_BALANCED => Some(TrayAction::SetFps(FpsCap::Balanced60)),
        IDM_FPS_FLUID => Some(TrayAction::SetFps(FpsCap::Fluid120)),
        IDM_FPS_ADAPTIVE => Some(TrayAction::SetFps(FpsCap::Adaptive)),

        IDM_MOD_MEDIA => Some(TrayAction::ToggleMedia),
        IDM_MOD_AUDIO => Some(TrayAction::ToggleAudio),
        IDM_MOD_TELEMETRY => Some(TrayAction::ToggleTelemetry),
        IDM_MOD_POWER => Some(TrayAction::TogglePower),
        IDM_MOD_NOTIFICATIONS => Some(TrayAction::ToggleNotifications),
        IDM_MOD_TIMER => Some(TrayAction::ToggleTimer),
        IDM_MOD_CLIPBOARD => Some(TrayAction::ToggleClipboard),
        IDM_MOD_LAUNCHER => Some(TrayAction::ToggleLauncher),
        IDM_MOD_PRIVACY_DOTS => Some(TrayAction::TogglePrivacyDots),
        IDM_MOD_BT_BATTERY => Some(TrayAction::ToggleBluetoothBattery),
        IDM_MOD_AUDIO_SWITCHER => Some(TrayAction::ToggleAudioSwitcher),
        IDM_MOD_APP_MIXER => Some(TrayAction::ToggleAppMixer),
        IDM_MOD_FILE_SHELF => Some(TrayAction::ToggleFileShelf),
        IDM_MOD_QUICK_UTILS => Some(TrayAction::ToggleQuickUtils),
        IDM_MOD_LYRICS => Some(TrayAction::ToggleLyrics),
        IDM_MOD_POMODORO => Some(TrayAction::TogglePomodoro),
        IDM_MOD_SCRATCHPAD => Some(TrayAction::ToggleScratchpad),
        IDM_MOD_OCR => Some(TrayAction::ToggleOcr),
        IDM_OPT_CLICK_THROUGH => Some(TrayAction::ToggleClickThrough),
        IDM_OPT_FULLSCREEN_HIDE => Some(TrayAction::ToggleFullscreenHide),
        IDM_OPT_ALWAYS_ON_TOP => Some(TrayAction::ToggleAlwaysOnTop),

        IDM_MON_PRIMARY => Some(TrayAction::SetMonitor(MonitorTarget::Primary)),
        IDM_MON_CURSOR => Some(TrayAction::SetMonitor(MonitorTarget::Cursor)),

        other => {
            if (IDM_PRESET_BASE..IDM_PRESET_BASE + GlassPreset::ALL.len() as u32).contains(&other) {
                let idx = (other - IDM_PRESET_BASE) as usize;
                return GlassPreset::ALL.get(idx).copied().map(TrayAction::SetPreset);
            }
            if (IDM_COMPACT_BASE..IDM_COMPACT_BASE + CompactStyle::ALL.len() as u32).contains(&other)
            {
                let idx = (other - IDM_COMPACT_BASE) as usize;
                return CompactStyle::ALL
                    .get(idx)
                    .copied()
                    .map(TrayAction::SetCompactStyle);
            }
            if (IDM_MON_INDEX_BASE..IDM_MON_INDEX_BASE + 16).contains(&other) {
                let idx = (other - IDM_MON_INDEX_BASE) as usize;
                return Some(TrayAction::SetMonitor(MonitorTarget::Index(idx)));
            }
            None
        }
    }
}

// ---------------------------------------------------------------------------
// TrayController
// ---------------------------------------------------------------------------

/// System tray icon and rich dark-mode context menu controller.
pub struct TrayController {
    hwnd_raw: isize,
    sink: EventSink,
    cfg: Config,
    monitors: Vec<MonitorInfo>,
    hicon: Option<HICON>,
    last_accent: ColorRgba,
    registered: bool,
    expanded_hint: bool,
    visible_hint: bool,
    active: bool,
}

impl TrayController {
    /// Creates and registers the tray icon on `hwnd_raw`.
    /// When `hwnd_raw == 0` (e.g. headless/skeleton initialization), returns `Ok`
    /// without calling `Shell_NotifyIconW`.
    pub fn new(hwnd_raw: isize, sink: EventSink, cfg: &Config) -> Result<Self, String> {
        enable_dark_menus();

        let accent = resolve_accent(cfg);
        let mut controller = Self {
            hwnd_raw,
            sink,
            cfg: cfg.clone(),
            monitors: Vec::new(),
            hicon: None,
            last_accent: accent,
            registered: false,
            expanded_hint: false,
            visible_hint: !cfg.behavior.start_hidden,
            active: true,
        };

        if hwnd_raw != 0 {
            controller.install_icon()?;
        }

        Ok(controller)
    }

    /// Updates cached monitor metadata so the Monitor submenu lists real displays.
    pub fn update_monitors(&mut self, monitors: &[MonitorInfo]) {
        self.monitors = monitors.to_vec();
    }

    /// Syncs the Expand/Collapse menu item label with current island mode.
    pub fn update_expanded(&mut self, expanded: bool) {
        self.expanded_hint = expanded;
    }

    /// Syncs the Show/Hide menu item label with current island visibility.
    pub fn update_visible(&mut self, visible: bool) {
        self.visible_hint = visible;
    }

    /// Processes `WM_APP_TRAY` messages; returns `true` when consumed.
    pub fn handle_message(&mut self, msg: u32, _wparam: usize, lparam: isize) -> bool {
        if !self.active || msg != WM_APP_TRAY_MSG {
            return false;
        }
        // Low word contains the mouse/context event (handles both NOTIFYICON_VERSION_4 and legacy).
        let event = (lparam as u32) & 0xFFFF;
        match event {
            WM_RBUTTONUP | WM_CONTEXTMENU => {
                self.show_context_menu();
                true
            }
            WM_LBUTTONUP => {
                self.dispatch_action(TrayAction::ToggleExpand);
                true
            }
            WM_LBUTTONDBLCLK => {
                self.dispatch_action(TrayAction::OpenSettings);
                true
            }
            _ => false,
        }
    }

    /// Updates cached config and refreshes the tray icon accent/tooltip if changed.
    pub fn update_config(&mut self, cfg: &Config) {
        let new_accent = resolve_accent(cfg);
        let accent_changed = (new_accent.r - self.last_accent.r).abs() > 0.01
            || (new_accent.g - self.last_accent.g).abs() > 0.01
            || (new_accent.b - self.last_accent.b).abs() > 0.01;
        let preset_changed = self.cfg.material.preset != cfg.material.preset;

        self.cfg = cfg.clone();

        if self.registered && (accent_changed || preset_changed) {
            self.last_accent = new_accent;
            let _ = self.refresh_icon();
        }
    }

    /// Removes the tray icon and frees the GDI `HICON` handle.
    pub fn shutdown(&mut self) {
        if !self.active {
            return;
        }
        self.active = false;
        if self.registered && self.hwnd_raw != 0 {
            let nid = self.base_nid();
            // SAFETY: Removing previously registered icon for valid HWND.
            unsafe {
                let _ = Shell_NotifyIconW(NIM_DELETE, &nid);
            }
            self.registered = false;
        }
        if let Some(icon) = self.hicon.take() {
            // SAFETY: We own this HICON created by CreateIconIndirect.
            unsafe {
                let _ = DestroyIcon(icon);
            }
        }
    }

    fn base_nid(&self) -> NOTIFYICONDATAW {
        let mut nid = NOTIFYICONDATAW::default();
        nid.cbSize = std::mem::size_of::<NOTIFYICONDATAW>() as u32;
        nid.hWnd = hwnd_from_raw(self.hwnd_raw);
        nid.uID = TRAY_ICON_UID;
        nid
    }

    fn icon_size_px(&self) -> u32 {
        if self.hwnd_raw == 0 {
            return 32;
        }
        // SAFETY: Querying system small icon metric scaled to window DPI.
        unsafe {
            let dpi = GetDpiForWindow(hwnd_from_raw(self.hwnd_raw));
            let dpi = if dpi == 0 { 96 } else { dpi };
            let sm = GetSystemMetricsForDpi(SM_CXSMICON, dpi);
            // Render at least 32px for crisp downsampling on high-DPI trays.
            (sm.max(16) as u32).max(32)
        }
    }

    fn write_tooltip(&self, nid: &mut NOTIFYICONDATAW) {
        let tip = format!("Rust Island — {}", self.cfg.material.preset.label());
        let wide = to_wide(&tip);
        let len = wide.len().min(nid.szTip.len());
        nid.szTip[..len].copy_from_slice(&wide[..len]);
        if let Some(last) = nid.szTip.last_mut() {
            *last = 0;
        }
    }

    fn install_icon(&mut self) -> Result<(), String> {
        let size = self.icon_size_px();
        let icon = create_tray_icon(size, self.last_accent)?;

        let mut nid = self.base_nid();
        nid.uFlags = NIF_MESSAGE | NIF_ICON | NIF_TIP;
        nid.uCallbackMessage = WM_APP_TRAY_MSG;
        nid.hIcon = icon;
        self.write_tooltip(&mut nid);

        // SAFETY: Adding tray icon for live HWND owned by UI thread.
        let added = unsafe { Shell_NotifyIconW(NIM_ADD, &nid) };
        if !added.as_bool() {
            unsafe {
                let _ = DestroyIcon(icon);
            }
            return Err("Shell_NotifyIconW(NIM_ADD) failed".to_string());
        }

        self.hicon = Some(icon);
        self.registered = true;
        Ok(())
    }

    fn refresh_icon(&mut self) -> Result<(), String> {
        let size = self.icon_size_px();
        let new_icon = create_tray_icon(size, self.last_accent)?;

        let mut nid = self.base_nid();
        nid.uFlags = NIF_ICON | NIF_TIP;
        nid.hIcon = new_icon;
        self.write_tooltip(&mut nid);

        // SAFETY: Updating already-registered tray icon.
        let ok = unsafe { Shell_NotifyIconW(NIM_MODIFY, &nid) };
        if ok.as_bool() {
            if let Some(old) = self.hicon.replace(new_icon) {
                unsafe {
                    let _ = DestroyIcon(old);
                }
            }
            Ok(())
        } else {
            unsafe {
                let _ = DestroyIcon(new_icon);
            }
            Err("Shell_NotifyIconW(NIM_MODIFY) failed".to_string())
        }
    }

    fn show_context_menu(&mut self) {
        if self.hwnd_raw == 0 {
            return;
        }
        let hwnd: HWND = hwnd_from_raw(self.hwnd_raw);
        let autostart_checked = startup::is_enabled();

        // SAFETY: Standard Win32 popup menu construction, display, and cleanup.
        unsafe {
            let Ok(menu) = CreatePopupMenu() else {
                return;
            };

            let toggle_label = if self.expanded_hint {
                "Collapse Island"
            } else {
                "Expand Island"
            };
            append_item(menu, IDM_TOGGLE_EXPAND, toggle_label, false);

            let vis_label = if self.visible_hint {
                "Hide Island"
            } else {
                "Show Island"
            };
            append_item(menu, IDM_TOGGLE_VISIBLE, vis_label, false);
            let _ = AppendMenuW(menu, MF_SEPARATOR, 0, PCWSTR::null());

            // Curated Skin / Theme submenu (all 20 presets in 3 grouped sections)
            if let Ok(sub) = CreatePopupMenu() {
                let glass_and_metal = [
                    GlassPreset::RustGlass,
                    GlassPreset::LiquidObsidian,
                    GlassPreset::CopperFrost,
                    GlassPreset::FrostedClear,
                    GlassPreset::TitaniumBrushed,
                    GlassPreset::SapphireDepth,
                ];
                let palettes = [
                    GlassPreset::CatppuccinMocha,
                    GlassPreset::NordFrost,
                    GlassPreset::TokyoNight,
                    GlassPreset::GruvboxWarm,
                    GlassPreset::RosePine,
                    GlassPreset::EmeraldForest,
                    GlassPreset::DraculaGlass,
                    GlassPreset::SolarizedDark,
                    GlassPreset::MonokaiPro,
                ];
                let specialty = [
                    GlassPreset::AmberCrt,
                    GlassPreset::InkPaper,
                    GlassPreset::SakuraFrost,
                    GlassPreset::MinimalDark,
                    GlassPreset::MidnightOled,
                ];

                for &preset in &glass_and_metal {
                    append_item(
                        sub,
                        preset_to_menu_id(preset),
                        tray_preset_label(preset),
                        self.cfg.material.preset == preset,
                    );
                }
                let _ = AppendMenuW(sub, MF_SEPARATOR, 0, PCWSTR::null());
                for &preset in &palettes {
                    append_item(
                        sub,
                        preset_to_menu_id(preset),
                        tray_preset_label(preset),
                        self.cfg.material.preset == preset,
                    );
                }
                let _ = AppendMenuW(sub, MF_SEPARATOR, 0, PCWSTR::null());
                for &preset in &specialty {
                    append_item(
                        sub,
                        preset_to_menu_id(preset),
                        tray_preset_label(preset),
                        self.cfg.material.preset == preset,
                    );
                }
                let label = to_wide("Theme / Skin");
                let _ = AppendMenuW(menu, MF_POPUP, sub.0 as usize, PCWSTR(label.as_ptr()));
            }

            // Layout mode submenu
            if let Ok(sub) = CreatePopupMenu() {
                append_item(
                    sub,
                    IDM_STYLE_FLOATING,
                    "Floating Pill",
                    self.cfg.layout.style == PillStyle::FloatingPill,
                );
                append_item(
                    sub,
                    IDM_STYLE_NOTCH,
                    "Edge Notch",
                    self.cfg.layout.style == PillStyle::NotchAttached,
                );
                let label = to_wide("Layout Style");
                let _ = AppendMenuW(menu, MF_POPUP, sub.0 as usize, PCWSTR(label.as_ptr()));
            }

            // Compact style submenu
            if let Ok(sub) = CreatePopupMenu() {
                for &cs in CompactStyle::ALL {
                    append_item(
                        sub,
                        compact_style_to_menu_id(cs),
                        cs.label(),
                        self.cfg.layout.compact_style == cs,
                    );
                }
                let label = to_wide("Compact Style");
                let _ = AppendMenuW(menu, MF_POPUP, sub.0 as usize, PCWSTR(label.as_ptr()));
            }

            // Performance profile submenu
            if let Ok(sub) = CreatePopupMenu() {
                for fps in [
                    FpsCap::Eco30,
                    FpsCap::Balanced60,
                    FpsCap::Fluid120,
                    FpsCap::Adaptive,
                ] {
                    append_item(
                        sub,
                        fps_to_menu_id(fps),
                        fps.label(),
                        self.cfg.physics.fps_cap == fps,
                    );
                }
                let label = to_wide("Performance Profile");
                let _ = AppendMenuW(menu, MF_POPUP, sub.0 as usize, PCWSTR(label.as_ptr()));
            }

            // Monitor submenu
            if let Ok(sub) = CreatePopupMenu() {
                append_item(
                    sub,
                    IDM_MON_PRIMARY,
                    "Primary Monitor",
                    self.cfg.layout.monitor == MonitorTarget::Primary,
                );
                append_item(
                    sub,
                    IDM_MON_CURSOR,
                    "Follow Cursor",
                    self.cfg.layout.monitor == MonitorTarget::Cursor,
                );
                if !self.monitors.is_empty() {
                    let _ = AppendMenuW(sub, MF_SEPARATOR, 0, PCWSTR::null());
                    for mon in self.monitors.iter().take(16) {
                        let name = format!(
                            "Monitor {} ({}×{}{})",
                            mon.index + 1,
                            mon.bounds_px.width.round() as i32,
                            mon.bounds_px.height.round() as i32,
                            if mon.is_primary { ", Primary" } else { "" }
                        );
                        append_item(
                            sub,
                            IDM_MON_INDEX_BASE + mon.index as u32,
                            &name,
                            self.cfg.layout.monitor == MonitorTarget::Index(mon.index),
                        );
                    }
                }
                let label = to_wide("Monitor");
                let _ = AppendMenuW(menu, MF_POPUP, sub.0 as usize, PCWSTR(label.as_ptr()));
            }

            // Modules & behavior toggles submenu
            if let Ok(sub) = CreatePopupMenu() {
                append_item(sub, IDM_MOD_MEDIA, "Media (SMTC)", self.cfg.modules.media);
                append_item(
                    sub,
                    IDM_MOD_AUDIO,
                    "Quick Controls / Audio",
                    self.cfg.modules.audio,
                );
                append_item(
                    sub,
                    IDM_MOD_TELEMETRY,
                    "System Telemetry",
                    self.cfg.modules.telemetry,
                );
                append_item(
                    sub,
                    IDM_MOD_POWER,
                    "Battery / Power",
                    self.cfg.modules.power,
                );
                append_item(
                    sub,
                    IDM_MOD_NOTIFICATIONS,
                    "Notifications",
                    self.cfg.modules.notifications,
                );
                append_item(sub, IDM_MOD_TIMER, "Timer / Stopwatch", self.cfg.modules.timer);
                append_item(
                    sub,
                    IDM_MOD_CLIPBOARD,
                    "Clipboard History",
                    self.cfg.modules.clipboard,
                );
                append_item(sub, IDM_MOD_LAUNCHER, "Launcher", self.cfg.modules.launcher);
                let _ = AppendMenuW(sub, MF_SEPARATOR, 0, PCWSTR::null());
                append_item(
                    sub,
                    IDM_MOD_PRIVACY_DOTS,
                    "Privacy Dots (Mic/Cam)",
                    self.cfg.modules.privacy_dots,
                );
                append_item(
                    sub,
                    IDM_MOD_BT_BATTERY,
                    "Bluetooth Battery",
                    self.cfg.modules.bluetooth_battery,
                );
                append_item(
                    sub,
                    IDM_MOD_AUDIO_SWITCHER,
                    "Output Switcher",
                    self.cfg.modules.audio_switcher,
                );
                append_item(
                    sub,
                    IDM_MOD_APP_MIXER,
                    "Per-App Mixer",
                    self.cfg.modules.app_mixer,
                );
                append_item(
                    sub,
                    IDM_MOD_FILE_SHELF,
                    "File Shelf",
                    self.cfg.modules.file_shelf,
                );
                append_item(
                    sub,
                    IDM_MOD_QUICK_UTILS,
                    "Quick Utilities",
                    self.cfg.modules.quick_utils,
                );
                append_item(sub, IDM_MOD_LYRICS, "Synced Lyrics", self.cfg.modules.lyrics);
                append_item(
                    sub,
                    IDM_MOD_POMODORO,
                    "Pomodoro Cycles",
                    self.cfg.modules.pomodoro,
                );
                append_item(
                    sub,
                    IDM_MOD_SCRATCHPAD,
                    "Scratchpad Notes",
                    self.cfg.modules.scratchpad,
                );
                append_item(sub, IDM_MOD_OCR, "Region OCR", self.cfg.modules.ocr);
                let _ = AppendMenuW(sub, MF_SEPARATOR, 0, PCWSTR::null());
                append_item(
                    sub,
                    IDM_OPT_CLICK_THROUGH,
                    "Click-Through When Idle",
                    self.cfg.behavior.click_through_when_idle,
                );
                append_item(
                    sub,
                    IDM_OPT_FULLSCREEN_HIDE,
                    "Fullscreen Auto-Hide",
                    self.cfg.behavior.fullscreen_auto_hide,
                );
                append_item(
                    sub,
                    IDM_OPT_ALWAYS_ON_TOP,
                    "Always on Top",
                    self.cfg.behavior.always_on_top,
                );
                let label = to_wide("Modules && Behavior");
                let _ = AppendMenuW(menu, MF_POPUP, sub.0 as usize, PCWSTR(label.as_ptr()));
            }

            let _ = AppendMenuW(menu, MF_SEPARATOR, 0, PCWSTR::null());
            append_item(
                menu,
                IDM_TOGGLE_AUTOSTART,
                "Launch at Windows Startup",
                autostart_checked,
            );
            append_item(menu, IDM_OPEN_SETTINGS, "Settings…", false);
            append_item(menu, IDM_OPEN_CONFIG, "Open Config File (config.toml)", false);
            append_item(menu, IDM_OPEN_SKINS, "Open Skins Folder", false);
            append_item(menu, IDM_RESET_DEFAULTS, "Reset Defaults", false);
            let _ = AppendMenuW(menu, MF_SEPARATOR, 0, PCWSTR::null());
            append_item(menu, IDM_EXIT, "Exit", false);

            let mut pt = POINT::default();
            let _ = GetCursorPos(&mut pt);
            let _ = SetForegroundWindow(hwnd);
            let selected = TrackPopupMenu(
                menu,
                TPM_LEFTALIGN | TPM_BOTTOMALIGN | TPM_RETURNCMD | TPM_NONOTIFY,
                pt.x,
                pt.y,
                Some(0),
                hwnd,
                None,
            );
            let _ = DestroyMenu(menu);

            // Standard Win32 notification area dismissal quirk.
            let _ = windows::Win32::UI::WindowsAndMessaging::PostMessageW(
                Some(hwnd),
                windows::Win32::UI::WindowsAndMessaging::WM_NULL,
                windows::Win32::Foundation::WPARAM(0),
                windows::Win32::Foundation::LPARAM(0),
            );

            if selected.0 > 0 {
                if let Some(action) = menu_id_to_action(selected.0 as u32) {
                    self.dispatch_action(action);
                }
            }
        }
    }

    fn dispatch_action(&mut self, action: TrayAction) {
        let mut config_changed = false;

        match action {
            TrayAction::ToggleExpand => {
                self.expanded_hint = !self.expanded_hint;
                let next_mode = if self.expanded_hint {
                    IslandMode::ExpandedMedia
                } else {
                    IslandMode::Compact
                };
                self.sink.emit(AppEvent::ModeRequested(next_mode));
            }
            TrayAction::ToggleVisible => {
                self.visible_hint = !self.visible_hint;
                self.sink.emit(AppEvent::ToggleVisibility);
            }
            TrayAction::SetPreset(preset) => {
                self.cfg.material.apply_preset(preset);
                config_changed = true;
            }
            TrayAction::SetStyle(style) => {
                self.cfg.layout.style = style;
                config_changed = true;
            }
            TrayAction::SetCompactStyle(compact_style) => {
                self.cfg.layout.compact_style = compact_style;
                config_changed = true;
            }
            TrayAction::SetFps(fps) => {
                self.cfg.physics.fps_cap = fps;
                config_changed = true;
            }
            TrayAction::ToggleMedia => {
                self.cfg.modules.media = !self.cfg.modules.media;
                config_changed = true;
            }
            TrayAction::ToggleAudio => {
                self.cfg.modules.audio = !self.cfg.modules.audio;
                config_changed = true;
            }
            TrayAction::ToggleTelemetry => {
                self.cfg.modules.telemetry = !self.cfg.modules.telemetry;
                config_changed = true;
            }
            TrayAction::TogglePower => {
                self.cfg.modules.power = !self.cfg.modules.power;
                config_changed = true;
            }
            TrayAction::ToggleNotifications => {
                self.cfg.modules.notifications = !self.cfg.modules.notifications;
                config_changed = true;
            }
            TrayAction::ToggleTimer => {
                self.cfg.modules.timer = !self.cfg.modules.timer;
                config_changed = true;
            }
            TrayAction::ToggleClipboard => {
                self.cfg.modules.clipboard = !self.cfg.modules.clipboard;
                config_changed = true;
            }
            TrayAction::ToggleLauncher => {
                self.cfg.modules.launcher = !self.cfg.modules.launcher;
                config_changed = true;
            }
            TrayAction::TogglePrivacyDots => {
                self.cfg.modules.privacy_dots = !self.cfg.modules.privacy_dots;
                config_changed = true;
            }
            TrayAction::ToggleBluetoothBattery => {
                self.cfg.modules.bluetooth_battery = !self.cfg.modules.bluetooth_battery;
                config_changed = true;
            }
            TrayAction::ToggleAudioSwitcher => {
                self.cfg.modules.audio_switcher = !self.cfg.modules.audio_switcher;
                config_changed = true;
            }
            TrayAction::ToggleAppMixer => {
                self.cfg.modules.app_mixer = !self.cfg.modules.app_mixer;
                config_changed = true;
            }
            TrayAction::ToggleFileShelf => {
                self.cfg.modules.file_shelf = !self.cfg.modules.file_shelf;
                config_changed = true;
            }
            TrayAction::ToggleQuickUtils => {
                self.cfg.modules.quick_utils = !self.cfg.modules.quick_utils;
                config_changed = true;
            }
            TrayAction::ToggleLyrics => {
                self.cfg.modules.lyrics = !self.cfg.modules.lyrics;
                config_changed = true;
            }
            TrayAction::TogglePomodoro => {
                self.cfg.modules.pomodoro = !self.cfg.modules.pomodoro;
                config_changed = true;
            }
            TrayAction::ToggleScratchpad => {
                self.cfg.modules.scratchpad = !self.cfg.modules.scratchpad;
                config_changed = true;
            }
            TrayAction::ToggleOcr => {
                self.cfg.modules.ocr = !self.cfg.modules.ocr;
                config_changed = true;
            }
            TrayAction::ToggleClickThrough => {
                self.cfg.behavior.click_through_when_idle =
                    !self.cfg.behavior.click_through_when_idle;
                config_changed = true;
            }
            TrayAction::ToggleFullscreenHide => {
                self.cfg.behavior.fullscreen_auto_hide = !self.cfg.behavior.fullscreen_auto_hide;
                config_changed = true;
            }
            TrayAction::ToggleAlwaysOnTop => {
                self.cfg.behavior.always_on_top = !self.cfg.behavior.always_on_top;
                config_changed = true;
            }
            TrayAction::SetMonitor(target) => {
                self.cfg.layout.monitor = target;
                config_changed = true;
            }
            TrayAction::ToggleAutostart => {
                let next = !startup::is_enabled();
                if let Err(err) = startup::set_enabled(next) {
                    eprintln!("[rust-island] failed to toggle startup registry: {err}");
                } else {
                    self.cfg.behavior.auto_start = next;
                    config_changed = true;
                }
            }
            TrayAction::OpenSettings => {
                self.sink.emit(AppEvent::OpenSettings);
            }
            TrayAction::OpenConfigFile => {
                open_config_file(&self.cfg);
            }
            TrayAction::OpenSkinsFolder => {
                open_skins_dir();
            }
            TrayAction::ResetDefaults => {
                let keep_autostart = startup::is_enabled();
                self.cfg = Config::default();
                self.cfg.behavior.auto_start = keep_autostart;
                config_changed = true;
                self.sink.emit(AppEvent::ResetPosition);
            }
            TrayAction::Exit => {
                self.sink.emit(AppEvent::Quit);
            }
        }

        if config_changed {
            self.cfg.validate();
            let new_accent = resolve_accent(&self.cfg);
            self.last_accent = new_accent;
            if self.registered {
                let _ = self.refresh_icon();
            }
            if let Err(err) = config::save(&self.cfg) {
                eprintln!("[rust-island] failed to save config from tray: {err}");
            }
            self.sink
                .emit(AppEvent::ConfigReloaded(Box::new(self.cfg.clone())));
        }
    }
}

impl Drop for TrayController {
    fn drop(&mut self) {
        self.shutdown();
    }
}

unsafe fn append_item(
    menu: windows::Win32::UI::WindowsAndMessaging::HMENU,
    id: u32,
    text: &str,
    checked: bool,
) {
    let wide = to_wide(text);
    let flags = MF_STRING | if checked { MF_CHECKED } else { MF_UNCHECKED };
    unsafe {
        let _ = AppendMenuW(menu, flags, id as usize, PCWSTR(wide.as_ptr()));
    }
}

fn tray_preset_label(preset: GlassPreset) -> &'static str {
    match preset {
        GlassPreset::InkPaper => "Ink Paper (Light)",
        GlassPreset::SakuraFrost => "Sakura Frost (Light)",
        other => other.label(),
    }
}

fn resolve_accent(cfg: &Config) -> ColorRgba {
    parse_hex_color(&cfg.material.accent_hex)
        .unwrap_or_else(|| cfg.material.preset.material_params().accent)
}

/// Ensures `config.toml` exists on disk and opens it in the user's default editor.
pub fn open_config_file(cfg: &Config) {
    let path = config::config_path();
    if !path.exists() {
        let _ = config::save_to_path(cfg, &path);
    }
    let wide_path = to_wide(&path.to_string_lossy());
    // SAFETY: Standard ShellExecuteW opening the config TOML file.
    unsafe {
        let _ = ShellExecuteW(
            None,
            w!("open"),
            PCWSTR(wide_path.as_ptr()),
            PCWSTR::null(),
            PCWSTR::null(),
            SW_SHOWNORMAL,
        );
        let _ = GetModuleHandleW(PCWSTR::null());
    }
}

/// Ensures `%APPDATA%\rust-island\skins` exists and opens it in File Explorer.
pub fn open_skins_dir() {
    let dir = config::skins_dir();
    if !dir.exists() {
        let _ = std::fs::create_dir_all(&dir);
    }
    let wide_dir = to_wide(&dir.to_string_lossy());
    // SAFETY: Standard ShellExecuteW opening the skins directory.
    unsafe {
        let _ = ShellExecuteW(
            None,
            w!("open"),
            PCWSTR(wide_dir.as_ptr()),
            PCWSTR::null(),
            PCWSTR::null(),
            SW_SHOWNORMAL,
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn menu_id_mapping_roundtrips_presets_fps_and_monitors() {
        for &preset in GlassPreset::ALL {
            let id = preset_to_menu_id(preset);
            assert_eq!(menu_id_to_action(id), Some(TrayAction::SetPreset(preset)));
        }
        assert_eq!(GlassPreset::ALL.len(), 20);
        assert_eq!(tray_preset_label(GlassPreset::InkPaper), "Ink Paper (Light)");
        assert_eq!(
            tray_preset_label(GlassPreset::SakuraFrost),
            "Sakura Frost (Light)"
        );
        for &cs in CompactStyle::ALL {
            let id = compact_style_to_menu_id(cs);
            assert_eq!(
                menu_id_to_action(id),
                Some(TrayAction::SetCompactStyle(cs))
            );
        }
        assert_eq!(
            menu_id_to_action(IDM_OPEN_SKINS),
            Some(TrayAction::OpenSkinsFolder)
        );
        for (id, expected) in [
            (IDM_MOD_PRIVACY_DOTS, TrayAction::TogglePrivacyDots),
            (IDM_MOD_BT_BATTERY, TrayAction::ToggleBluetoothBattery),
            (IDM_MOD_AUDIO_SWITCHER, TrayAction::ToggleAudioSwitcher),
            (IDM_MOD_APP_MIXER, TrayAction::ToggleAppMixer),
            (IDM_MOD_FILE_SHELF, TrayAction::ToggleFileShelf),
            (IDM_MOD_QUICK_UTILS, TrayAction::ToggleQuickUtils),
            (IDM_MOD_LYRICS, TrayAction::ToggleLyrics),
            (IDM_MOD_POMODORO, TrayAction::TogglePomodoro),
            (IDM_MOD_SCRATCHPAD, TrayAction::ToggleScratchpad),
            (IDM_MOD_OCR, TrayAction::ToggleOcr),
        ] {
            assert_eq!(menu_id_to_action(id), Some(expected));
        }
        for fps in [
            FpsCap::Eco30,
            FpsCap::Balanced60,
            FpsCap::Fluid120,
            FpsCap::Adaptive,
        ] {
            let id = fps_to_menu_id(fps);
            assert_eq!(menu_id_to_action(id), Some(TrayAction::SetFps(fps)));
        }
        assert_eq!(
            menu_id_to_action(IDM_STYLE_FLOATING),
            Some(TrayAction::SetStyle(PillStyle::FloatingPill))
        );
        assert_eq!(
            menu_id_to_action(IDM_STYLE_NOTCH),
            Some(TrayAction::SetStyle(PillStyle::NotchAttached))
        );
        assert_eq!(
            menu_id_to_action(IDM_MON_PRIMARY),
            Some(TrayAction::SetMonitor(MonitorTarget::Primary))
        );
        assert_eq!(
            menu_id_to_action(IDM_MON_CURSOR),
            Some(TrayAction::SetMonitor(MonitorTarget::Cursor))
        );
        assert_eq!(
            menu_id_to_action(IDM_MON_INDEX_BASE + 2),
            Some(TrayAction::SetMonitor(MonitorTarget::Index(2)))
        );
        assert_eq!(menu_id_to_action(IDM_EXIT), Some(TrayAction::Exit));
        assert_eq!(menu_id_to_action(9999), None);
    }

    #[test]
    fn headless_tray_controller_accepts_zero_hwnd() {
        let sink = EventSink::new(|_| {});
        let cfg = Config::default();
        let mut tray = TrayController::new(0, sink, &cfg).expect("zero hwnd should succeed");
        assert!(!tray.handle_message(0, 0, 0));
        tray.update_config(&cfg);
        tray.shutdown();
    }
}
