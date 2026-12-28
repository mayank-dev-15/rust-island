//! Pure-Rust shared data model for `rust-island`.
//!
//! No Win32/WinRT types leak into this module so physics, layout, and config
//! remain platform-agnostic and straightforward to unit-test.

use std::sync::Arc;

use crate::config::Config;

/// Straight (non-premultiplied) RGBA color in `0.0..=1.0` linear-friendly float space.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ColorRgba {
    pub r: f32,
    pub g: f32,
    pub b: f32,
    pub a: f32,
}

impl Default for ColorRgba {
    fn default() -> Self {
        Self::new(0.0, 0.0, 0.0, 1.0)
    }
}

impl ColorRgba {
    pub const TRANSPARENT: Self = Self::new(0.0, 0.0, 0.0, 0.0);
    pub const WHITE: Self = Self::new(1.0, 1.0, 1.0, 1.0);
    pub const BLACK: Self = Self::new(0.0, 0.0, 0.0, 1.0);

    pub const fn new(r: f32, g: f32, b: f32, a: f32) -> Self {
        Self { r, g, b, a }
    }

    pub const fn from_rgb_u8(r: u8, g: u8, b: u8) -> Self {
        Self {
            r: r as f32 / 255.0,
            g: g as f32 / 255.0,
            b: b as f32 / 255.0,
            a: 1.0,
        }
    }

    pub const fn from_rgba_u8(r: u8, g: u8, b: u8, a: u8) -> Self {
        Self {
            r: r as f32 / 255.0,
            g: g as f32 / 255.0,
            b: b as f32 / 255.0,
            a: a as f32 / 255.0,
        }
    }

    /// Parses `#RRGGBB`, `RRGGBB`, `#RRGGBBAA`, or `RRGGBBAA`.
    pub fn from_hex(s: &str) -> Option<Self> {
        let hex = s.trim().trim_start_matches('#');
        match hex.len() {
            6 => {
                let r = u8::from_str_radix(&hex[0..2], 16).ok()?;
                let g = u8::from_str_radix(&hex[2..4], 16).ok()?;
                let b = u8::from_str_radix(&hex[4..6], 16).ok()?;
                Some(Self::from_rgb_u8(r, g, b))
            }
            8 => {
                let r = u8::from_str_radix(&hex[0..2], 16).ok()?;
                let g = u8::from_str_radix(&hex[2..4], 16).ok()?;
                let b = u8::from_str_radix(&hex[4..6], 16).ok()?;
                let a = u8::from_str_radix(&hex[6..8], 16).ok()?;
                Some(Self::from_rgba_u8(r, g, b, a))
            }
            _ => None,
        }
    }

    pub fn to_hex_rgb(self) -> String {
        let r = (self.r.clamp(0.0, 1.0) * 255.0).round() as u8;
        let g = (self.g.clamp(0.0, 1.0) * 255.0).round() as u8;
        let b = (self.b.clamp(0.0, 1.0) * 255.0).round() as u8;
        format!("#{r:02X}{g:02X}{b:02X}")
    }

    pub fn to_hex_rgba(self) -> String {
        let r = (self.r.clamp(0.0, 1.0) * 255.0).round() as u8;
        let g = (self.g.clamp(0.0, 1.0) * 255.0).round() as u8;
        let b = (self.b.clamp(0.0, 1.0) * 255.0).round() as u8;
        let a = (self.a.clamp(0.0, 1.0) * 255.0).round() as u8;
        format!("#{r:02X}{g:02X}{b:02X}{a:02X}")
    }

    pub fn with_alpha(self, a: f32) -> Self {
        Self { a: a.clamp(0.0, 1.0), ..self }
    }

    pub fn mul_alpha(self, factor: f32) -> Self {
        Self {
            a: (self.a * factor).clamp(0.0, 1.0),
            ..self
        }
    }

    pub fn lerp(self, other: Self, t: f32) -> Self {
        let t = t.clamp(0.0, 1.0);
        Self {
            r: self.r + (other.r - self.r) * t,
            g: self.g + (other.g - self.g) * t,
            b: self.b + (other.b - self.b) * t,
            a: self.a + (other.a - self.a) * t,
        }
    }

    /// Packs as premultiplied `0xAARRGGBB` (little-endian BGRA bytes in memory).
    #[inline]
    pub fn to_bgra_premul(self) -> u32 {
        let a = self.a.clamp(0.0, 1.0);
        let r = (self.r.clamp(0.0, 1.0) * a * 255.0 + 0.5) as u32;
        let g = (self.g.clamp(0.0, 1.0) * a * 255.0 + 0.5) as u32;
        let b = (self.b.clamp(0.0, 1.0) * a * 255.0 + 0.5) as u32;
        let au = (a * 255.0 + 0.5) as u32;
        (au << 24) | (r << 16) | (g << 8) | b
    }

    /// Packs as Win32 `COLORREF` (`0x00BBGGRR`).
    #[inline]
    pub fn to_colorref(self) -> u32 {
        let r = (self.r.clamp(0.0, 1.0) * 255.0 + 0.5) as u32;
        let g = (self.g.clamp(0.0, 1.0) * 255.0 + 0.5) as u32;
        let b = (self.b.clamp(0.0, 1.0) * 255.0 + 0.5) as u32;
        r | (g << 8) | (b << 16)
    }

    /// Packs as straight `0xAABBGGRR` for `SetWindowCompositionAttribute` `GradientColor`.
    #[inline]
    pub fn to_abgr_u32(self) -> u32 {
        let a = (self.a.clamp(0.0, 1.0) * 255.0 + 0.5) as u32;
        let r = (self.r.clamp(0.0, 1.0) * 255.0 + 0.5) as u32;
        let g = (self.g.clamp(0.0, 1.0) * 255.0 + 0.5) as u32;
        let b = (self.b.clamp(0.0, 1.0) * 255.0 + 0.5) as u32;
        (a << 24) | (b << 16) | (g << 8) | r
    }
}

/// 2D floating-point coordinate.
#[derive(Clone, Copy, Debug, PartialEq, Default)]
pub struct PointF {
    pub x: f32,
    pub y: f32,
}

impl PointF {
    pub const ZERO: Self = Self { x: 0.0, y: 0.0 };

    pub const fn new(x: f32, y: f32) -> Self {
        Self { x, y }
    }
}

/// 2D floating-point size.
#[derive(Clone, Copy, Debug, PartialEq, Default)]
pub struct SizeF {
    pub width: f32,
    pub height: f32,
}

impl SizeF {
    pub const ZERO: Self = Self {
        width: 0.0,
        height: 0.0,
    };

    pub const fn new(width: f32, height: f32) -> Self {
        Self { width, height }
    }
}

/// Axis-aligned rectangle `(x, y, width, height)`.
#[derive(Clone, Copy, Debug, PartialEq, Default)]
pub struct RectF {
    pub x: f32,
    pub y: f32,
    pub width: f32,
    pub height: f32,
}

impl RectF {
    pub const ZERO: Self = Self {
        x: 0.0,
        y: 0.0,
        width: 0.0,
        height: 0.0,
    };

    pub const fn new(x: f32, y: f32, width: f32, height: f32) -> Self {
        Self {
            x,
            y,
            width,
            height,
        }
    }

    pub const fn from_center(cx: f32, cy: f32, width: f32, height: f32) -> Self {
        Self {
            x: cx - width * 0.5,
            y: cy - height * 0.5,
            width,
            height,
        }
    }

    #[inline]
    pub fn right(&self) -> f32 {
        self.x + self.width
    }

    #[inline]
    pub fn bottom(&self) -> f32 {
        self.y + self.height
    }

    #[inline]
    pub fn center(&self) -> PointF {
        PointF::new(self.x + self.width * 0.5, self.y + self.height * 0.5)
    }

    #[inline]
    pub fn size(&self) -> SizeF {
        SizeF::new(self.width, self.height)
    }

    #[inline]
    pub fn is_empty(&self) -> bool {
        self.width <= 0.0 || self.height <= 0.0
    }

    #[inline]
    pub fn contains(&self, p: PointF) -> bool {
        p.x >= self.x && p.x <= self.right() && p.y >= self.y && p.y <= self.bottom()
    }

    #[inline]
    pub fn inset(&self, dx: f32, dy: f32) -> Self {
        Self {
            x: self.x + dx,
            y: self.y + dy,
            width: (self.width - dx * 2.0).max(0.0),
            height: (self.height - dy * 2.0).max(0.0),
        }
    }

    #[inline]
    pub fn expand(&self, pad: f32) -> Self {
        Self {
            x: self.x - pad,
            y: self.y - pad,
            width: (self.width + pad * 2.0).max(0.0),
            height: (self.height + pad * 2.0).max(0.0),
        }
    }

    pub fn union(&self, other: &Self) -> Self {
        if self.is_empty() {
            return *other;
        }
        if other.is_empty() {
            return *self;
        }
        let x0 = self.x.min(other.x);
        let y0 = self.y.min(other.y);
        let x1 = self.right().max(other.right());
        let y1 = self.bottom().max(other.bottom());
        Self::new(x0, y0, x1 - x0, y1 - y0)
    }

    pub fn clamp_to(&self, bounds: &Self) -> Self {
        let x0 = self.x.max(bounds.x);
        let y0 = self.y.max(bounds.y);
        let x1 = self.right().min(bounds.right());
        let y1 = self.bottom().min(bounds.bottom());
        Self::new(x0, y0, (x1 - x0).max(0.0), (y1 - y0).max(0.0))
    }

    pub fn round_to_i32(&self) -> (i32, i32, i32, i32) {
        (
            self.x.round() as i32,
            self.y.round() as i32,
            self.width.round() as i32,
            self.height.round() as i32,
        )
    }
}

/// Active presentation mode of the Dynamic Island.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Default)]
pub enum IslandMode {
    Hidden,
    #[default]
    Compact,
    ExpandedMedia,
    QuickControls,
    Notification,
    Telemetry,
    Timer,
    Clipboard,
    Launcher,
    Shelf,
    Notes,
}

impl IslandMode {
    pub fn is_expanded(self) -> bool {
        !matches!(self, Self::Hidden | Self::Compact)
    }

    pub fn short_label(self) -> &'static str {
        match self {
            Self::Hidden => "Hidden",
            Self::Compact => "Compact",
            Self::ExpandedMedia => "Media",
            Self::QuickControls => "Controls",
            Self::Notification => "Alert",
            Self::Telemetry => "System",
            Self::Timer => "Timer",
            Self::Clipboard => "Clips",
            Self::Launcher => "Launch",
            Self::Shelf => "Shelf",
            Self::Notes => "Notes",
        }
    }
}

/// Visual classification for transient notifications and HUD toasts.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub enum NotificationKind {
    #[default]
    Info,
    Media,
    Volume,
    Battery,
    TimerDone,
    Clipboard,
    System,
    Error,
}

#[derive(Clone, Debug)]
pub struct NotificationItem {
    pub id: u64,
    pub kind: NotificationKind,
    pub title: String,
    pub body: String,
    /// Optional progress indicator `0.0..=1.0` (e.g. volume/battery level).
    pub progress: Option<f32>,
    pub ttl_ms: u32,
    pub created_ms: u64,
    pub accent: Option<ColorRgba>,
}

/// Media playback state mirrored from SMTC.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub enum PlaybackStatus {
    #[default]
    Closed,
    Stopped,
    Playing,
    Paused,
}

/// Decoded premultiplied BGRA artwork shared across snapshots without copies.
#[derive(Clone, Debug)]
pub struct ArtworkData {
    pub width: u32,
    pub height: u32,
    pub bgra_premul: Arc<[u8]>,
}

/// Snapshot of the active Windows SMTC media session.
#[derive(Clone, Debug, Default)]
pub struct MediaInfo {
    pub title: String,
    pub artist: String,
    pub album: String,
    pub app_id: String,
    pub status: PlaybackStatus,
    pub position_secs: f64,
    pub duration_secs: f64,
    pub timeline_updated_ms: u64,
    pub can_play_pause: bool,
    pub can_next: bool,
    pub can_prev: bool,
    pub can_seek: bool,
    pub artwork_version: u64,
    pub artwork: Option<ArtworkData>,
    pub accent_color: Option<ColorRgba>,
}

impl MediaInfo {
    pub fn has_media(&self) -> bool {
        !matches!(self.status, PlaybackStatus::Closed)
            && (!self.title.is_empty() || !self.artist.is_empty())
    }

    pub fn is_playing(&self) -> bool {
        matches!(self.status, PlaybackStatus::Playing)
    }

    /// Interpolates playback position using monotonic `now_ms` only when actively playing.
    pub fn interpolated_position_secs(&self, now_ms: u64) -> f64 {
        if !self.is_playing() || self.timeline_updated_ms == 0 {
            return self.position_secs.max(0.0);
        }
        let elapsed = now_ms.saturating_sub(self.timeline_updated_ms) as f64 / 1000.0;
        let pos = self.position_secs + elapsed;
        if self.duration_secs > 0.0 {
            pos.clamp(0.0, self.duration_secs)
        } else {
            pos.max(0.0)
        }
    }

    pub fn progress(&self, now_ms: u64) -> f32 {
        if self.duration_secs <= 0.0 {
            return 0.0;
        }
        (self.interpolated_position_secs(now_ms) / self.duration_secs).clamp(0.0, 1.0) as f32
    }
}

/// Event-driven Core Audio endpoint state.
#[derive(Clone, Debug)]
pub struct AudioState {
    /// Master scalar volume `0.0..=1.0`.
    pub volume: f32,
    pub muted: bool,
    pub device_name: String,
}

impl Default for AudioState {
    fn default() -> Self {
        Self {
            volume: 0.5,
            muted: false,
            device_name: "Default Output".to_string(),
        }
    }
}

/// Battery / AC power status.
#[derive(Clone, Debug, Default)]
pub struct PowerState {
    pub on_battery: bool,
    pub charging: bool,
    pub percent: Option<u8>,
    pub battery_saver: bool,
    pub seconds_remaining: Option<u32>,
}

/// Adaptive low-overhead system telemetry snapshot.
#[derive(Clone, Debug, Default)]
pub struct SystemMetrics {
    pub cpu_percent: f32,
    pub ram_used_gb: f32,
    pub ram_total_gb: f32,
    pub ram_percent: f32,
    pub net_rx_kbps: f32,
    pub net_tx_kbps: f32,
    pub sampled_ms: u64,
}

/// Pure-Rust countdown timer / stopwatch state.
#[derive(Clone, Debug)]
pub struct TimerState {
    pub running: bool,
    pub is_stopwatch: bool,
    pub duration_secs: f64,
    pub remaining_secs: f64,
    pub elapsed_secs: f64,
    pub label: String,
    pub last_tick_ms: u64,
}

impl Default for TimerState {
    fn default() -> Self {
        Self {
            running: false,
            is_stopwatch: false,
            duration_secs: 300.0,
            remaining_secs: 300.0,
            elapsed_secs: 0.0,
            label: "Focus".to_string(),
            last_tick_ms: 0,
        }
    }
}

impl TimerState {
    /// Computes the live display value in seconds without mutating state.
    pub fn display_secs(&self, now_ms: u64) -> f64 {
        let delta = if self.running && self.last_tick_ms > 0 {
            now_ms.saturating_sub(self.last_tick_ms) as f64 / 1000.0
        } else {
            0.0
        };
        if self.is_stopwatch {
            (self.elapsed_secs + delta).max(0.0)
        } else {
            (self.remaining_secs - delta).max(0.0)
        }
    }

    pub fn progress(&self, now_ms: u64) -> f32 {
        if self.is_stopwatch || self.duration_secs <= 0.0 {
            return 0.0;
        }
        (1.0 - self.display_secs(now_ms) / self.duration_secs).clamp(0.0, 1.0) as f32
    }
}

#[derive(Clone, Debug)]
pub struct ClipboardEntry {
    pub id: u64,
    pub preview: String,
    pub full_text: String,
    pub copied_ms: u64,
    pub pinned: bool,
}

#[derive(Clone, Debug)]
pub struct LauncherItem {
    pub id: String,
    pub label: String,
    pub command: String,
    pub icon_key: String,
}

/// Live microphone & camera activity state derived from Windows CapabilityAccessManager registry.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub struct PrivacyState {
    pub mic_active: bool,
    pub camera_active: bool,
}

/// Bluetooth peripheral battery/connection snapshot.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct BluetoothDeviceInfo {
    pub name: String,
    pub battery_percent: Option<u8>,
    pub connected: bool,
}

/// Audio render endpoint exposed by the output device switcher.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AudioDeviceInfo {
    pub id: String,
    pub name: String,
    pub is_default: bool,
}

/// Per-application audio session row exposed in the volume mixer.
#[derive(Clone, Debug, PartialEq)]
pub struct AppAudioSession {
    pub id: String,
    pub name: String,
    pub volume: f32,
    pub muted: bool,
}

/// Drag-and-drop shelf item referencing a file or directory on disk.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ShelfItem {
    pub path: String,
    pub name: String,
    pub is_dir: bool,
}

/// Single timestamped line parsed from LRC synced lyrics.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LyricLine {
    pub time_ms: u64,
    pub text: String,
}

/// Synced lyrics state fetched on demand from LRCLIB.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct LyricsState {
    pub track_key: String,
    pub lines: Vec<LyricLine>,
    pub active_index: Option<usize>,
    pub loading: bool,
}

impl LyricsState {
    /// Returns the index of the active lyric line for playback position `pos_ms`.
    pub fn active_line_at(&self, pos_ms: u64) -> Option<usize> {
        if self.lines.is_empty() {
            return None;
        }
        let mut idx = None;
        for (i, line) in self.lines.iter().enumerate() {
            if line.time_ms <= pos_ms {
                idx = Some(i);
            } else {
                break;
            }
        }
        idx
    }
}

/// Active focus phase in a Pomodoro cycle.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub enum PomodoroPhase {
    #[default]
    Work,
    ShortBreak,
    LongBreak,
}

impl PomodoroPhase {
    pub fn label(self) -> &'static str {
        match self {
            Self::Work => "Focus",
            Self::ShortBreak => "Short Break",
            Self::LongBreak => "Long Break",
        }
    }
}

/// Pomodoro focus cycle state layered alongside `TimerState`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PomodoroState {
    pub enabled: bool,
    pub phase: PomodoroPhase,
    pub completed_sessions: u32,
    pub work_mins: u32,
    pub short_break_mins: u32,
    pub long_break_mins: u32,
}

impl Default for PomodoroState {
    fn default() -> Self {
        Self {
            enabled: false,
            phase: PomodoroPhase::Work,
            completed_sessions: 0,
            work_mins: 25,
            short_break_mins: 5,
            long_break_mins: 15,
        }
    }
}

/// Physical-pixel display metadata for multi-monitor & DPI-aware placement.
#[derive(Clone, Debug)]
pub struct MonitorInfo {
    pub index: usize,
    pub device_name: String,
    pub bounds_px: RectF,
    pub work_area_px: RectF,
    pub dpi: u32,
    pub refresh_hz: u32,
    pub is_primary: bool,
}

impl Default for MonitorInfo {
    fn default() -> Self {
        Self {
            index: 0,
            device_name: "DISPLAY1".to_string(),
            bounds_px: RectF::new(0.0, 0.0, 1920.0, 1080.0),
            work_area_px: RectF::new(0.0, 0.0, 1920.0, 1032.0),
            dpi: 96,
            refresh_hz: 60,
            is_primary: true,
        }
    }
}

impl MonitorInfo {
    #[inline]
    pub fn dpi_scale(&self) -> f32 {
        (self.dpi.max(48) as f32) / 96.0
    }
}

/// Unified island snapshot passed into physics, layout, and rendering.
#[derive(Clone, Debug)]
pub struct IslandState {
    pub mode: IslandMode,
    pub prev_mode: IslandMode,
    pub hovering: bool,
    pub expanded_pinned: bool,
    pub fullscreen_occluded: bool,
    /// Cursor position in window-local physical pixels (when hovering).
    pub cursor_local: Option<PointF>,
    pub pressed_control: Option<ControlId>,
    pub media: MediaInfo,
    pub audio: AudioState,
    pub power: PowerState,
    pub metrics: SystemMetrics,
    pub timer: TimerState,
    pub notification: Option<NotificationItem>,
    pub clipboard: Vec<ClipboardEntry>,
    pub launcher: Vec<LauncherItem>,
    pub privacy: PrivacyState,
    pub bluetooth_devices: Vec<BluetoothDeviceInfo>,
    pub audio_devices: Vec<AudioDeviceInfo>,
    pub app_sessions: Vec<AppAudioSession>,
    pub shelf_items: Vec<ShelfItem>,
    pub lyrics: LyricsState,
    pub scratchpad_text: String,
    pub pomodoro: PomodoroState,
    pub dnd_active: bool,
    pub last_picked_color: Option<String>,
    pub active_monitor: MonitorInfo,
    pub now_ms: u64,
    pub revision: u64,
    /// Show inline compact audio HUD bar until this monotonic timestamp.
    pub audio_hud_until_ms: u64,
    pub compact_clock: String,
    pub toast_count: u32,
}

impl Default for IslandState {
    fn default() -> Self {
        Self {
            mode: IslandMode::Compact,
            prev_mode: IslandMode::Compact,
            hovering: false,
            expanded_pinned: false,
            fullscreen_occluded: false,
            cursor_local: None,
            pressed_control: None,
            media: MediaInfo::default(),
            audio: AudioState::default(),
            power: PowerState::default(),
            metrics: SystemMetrics::default(),
            timer: TimerState::default(),
            notification: None,
            clipboard: Vec::new(),
            launcher: Vec::new(),
            privacy: PrivacyState::default(),
            bluetooth_devices: Vec::new(),
            audio_devices: Vec::new(),
            app_sessions: Vec::new(),
            shelf_items: Vec::new(),
            lyrics: LyricsState::default(),
            scratchpad_text: String::new(),
            pomodoro: PomodoroState::default(),
            dnd_active: false,
            last_picked_color: None,
            active_monitor: MonitorInfo::default(),
            now_ms: 0,
            revision: 1,
            audio_hud_until_ms: 0,
            compact_clock: String::new(),
            toast_count: 0,
        }
    }
}

/// Interactive hit-test control identifiers.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum ControlId {
    PillBody,
    Tab(IslandMode),
    MediaPrev,
    MediaPlayPause,
    MediaNext,
    MediaSeekBar,
    VolumeMute,
    VolumeSlider,
    TimerStartPause,
    TimerReset,
    TimerPreset(u32),
    ClipboardCopy(usize),
    ClipboardClear,
    LauncherRun(usize),
    CloseOverlay,
    OpenSettings,
    PinToggle,
    NotificationDismiss,
    AudioDeviceSelect(usize),
    AppVolumeSlider(usize),
    AppMuteToggle(usize),
    ShelfOpen(usize),
    ShelfReveal(usize),
    ShelfRemove(usize),
    ShelfClear,
    UtilLock,
    UtilSleep,
    UtilDnd,
    UtilColorPicker,
    UtilOcr,
    LyricsToggle,
    PomodoroToggle,
    PomodoroSkip,
    ScratchpadInput,
    ScratchpadCopy,
    ScratchpadClear,
}

/// Screen/window-local hit region emitted by `layout::compute_layout`.
#[derive(Clone, Debug)]
pub struct HitRegion {
    pub id: ControlId,
    pub rect: RectF,
    pub tooltip: Option<&'static str>,
}

/// Events sent from sensor workers, tray, settings UI, and config watcher to the UI thread.
#[derive(Clone, Debug)]
pub enum AppEvent {
    MediaUpdated(MediaInfo),
    AudioUpdated(AudioState),
    PowerUpdated(PowerState),
    MetricsUpdated(SystemMetrics),
    FullscreenChanged(bool),
    ClipboardUpdated(ClipboardEntry),
    NotificationPush(NotificationItem),
    ConfigReloaded(Box<Config>),
    ModeRequested(IslandMode),
    ToggleVisibility,
    OpenSettings,
    ResetPosition,
    Quit,
    DisplayChanged,
    Wakeup,
    PrivacyUpdated(PrivacyState),
    BluetoothUpdated(Vec<BluetoothDeviceInfo>),
    AudioDevicesUpdated(Vec<AudioDeviceInfo>),
    AppSessionsUpdated(Vec<AppAudioSession>),
    LyricsUpdated(LyricsState),
    ShelfUpdated(Vec<ShelfItem>),
    OcrResult(String),
    PickedColor(String),
    ScratchpadUpdated(String),
    DndChanged(bool),
}

/// Commands dispatched from UI hit-tests, tray actions, or settings back to subsystems.
#[derive(Clone, Debug)]
pub enum UserCommand {
    MediaPlayPause,
    MediaNext,
    MediaPrev,
    MediaSeek(f64),
    SetVolume(f32),
    ToggleMute,
    TimerToggle,
    TimerReset,
    TimerSetCountdown(u32),
    CopyToClipboard(String),
    ClearClipboard,
    LaunchCommand(String),
    SwitchMode(IslandMode),
    TogglePinExpanded,
    DismissNotification,
    OpenSettings,
    SaveConfig(Box<Config>),
    SetAutoStart(bool),
    Quit,
    SetAudioDevice(String),
    SetAppVolume { id: String, volume: f32 },
    ToggleAppMute(String),
    OpenShelfItem(String),
    RevealShelfItem(String),
    SystemLock,
    SystemSleep,
    ToggleDnd,
    StartColorPicker,
    StartRegionOcr,
    SaveScratchpad(String),
    FetchLyrics {
        title: String,
        artist: String,
        album: String,
        duration_secs: f64,
    },
    RefreshAudioSessions,
}
