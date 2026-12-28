//! Native Windows event-driven sensor hub (owned by `sensors`).
//!
//! Subsystems:
//! - `media.rs`: WinRT SMTC (`GlobalSystemMediaTransportControlsSessionManager`) + mpv/VLC/WMP/media-key fallback
//! - `audio.rs`: Core Audio volume/mute callbacks, output device switcher, per-app volume mixer
//! - `power.rs`: `GetSystemPowerStatus` + `WM_POWERBROADCAST`
//! - `telemetry.rs`: Adaptive CPU/RAM/network sampler (parked on `Condvar` when idle)
//! - `fullscreen.rs`: Event-driven `SetWinEventHook` + `SHQueryUserNotificationState`
//! - `clipboard.rs`: `WM_CLIPBOARDUPDATE` listener + safe bounded text read/write with retry
//! - `brightness.rs`: Optional DDC/CI monitor brightness read/set helper
//! - `privacy.rs`: Mic & camera ConsentStore privacy dots monitor
//! - `bluetooth.rs`: Paired/connected Bluetooth audio device monitor
//! - `lyrics.rs`: Zero-crate WinHTTP LRCLIB synced lyrics fetcher & LRC parser
//! - `utils.rs`: Lock/Sleep/DND/Shelf open+reveal/Scratchpad save/Color Picker/Native OCR

mod audio;
mod bluetooth;
mod brightness;
mod clipboard;
mod fullscreen;
mod lyrics;
mod media;
mod power;
mod privacy;
mod telemetry;
mod utils;

use std::sync::Arc;

use windows::Win32::Foundation::HWND;
use windows::Win32::System::SystemInformation::GetTickCount64;
use windows::Win32::UI::Shell::ShellExecuteW;
use windows::Win32::UI::WindowsAndMessaging::SW_SHOWNORMAL;
use windows::core::PCWSTR;

use crate::config::Config;
use crate::model::{AppEvent, PowerState, SystemMetrics, UserCommand};

/// Returns a monotonic timestamp in milliseconds (`GetTickCount64`).
#[inline]
pub fn monotonic_ms() -> u64 {
    // SAFETY: `GetTickCount64` has no preconditions and never fails.
    unsafe { GetTickCount64() }
}

/// Thread-safe event delivery handle waking the UI message loop without polling.
#[derive(Clone)]
pub struct EventSink {
    sender: Arc<dyn Fn(AppEvent) + Send + Sync>,
}

impl EventSink {
    pub fn new<F>(f: F) -> Self
    where
        F: Fn(AppEvent) + Send + Sync + 'static,
    {
        Self {
            sender: Arc::new(f),
        }
    }

    #[inline]
    pub fn emit(&self, event: AppEvent) {
        (self.sender)(event);
    }
}

/// Splits a launcher command line into `(program_or_uri, optional_args)`.
pub fn split_launch_command(cmd: &str) -> Option<(String, String)> {
    let trimmed = cmd.trim();
    if trimmed.is_empty() {
        return None;
    }
    if let Some(rest) = trimmed.strip_prefix('"') {
        if let Some(end) = rest.find('"') {
            let exe = rest[..end].trim().to_string();
            let args = rest[end + 1..].trim().to_string();
            return (!exe.is_empty()).then_some((exe, args));
        }
        return Some((rest.to_string(), String::new()));
    }
    match trimmed.split_once(char::is_whitespace) {
        Some((exe, args)) => Some((exe.to_string(), args.trim().to_string())),
        None => Some((trimmed.to_string(), String::new())),
    }
}

fn launch_shell_command(cmd: &str) -> bool {
    let Some((exe, args)) = split_launch_command(cmd) else {
        return false;
    };
    let exe_w: Vec<u16> = exe.encode_utf16().chain(std::iter::once(0)).collect();
    let args_w: Vec<u16> = args.encode_utf16().chain(std::iter::once(0)).collect();
    let open_w: Vec<u16> = "open".encode_utf16().chain(std::iter::once(0)).collect();
    let params = if args.is_empty() {
        PCWSTR::null()
    } else {
        PCWSTR(args_w.as_ptr())
    };

    // SAFETY: Null-terminated UTF-16 strings passed to `ShellExecuteW`.
    let res = unsafe {
        ShellExecuteW(
            None,
            PCWSTR(open_w.as_ptr()),
            PCWSTR(exe_w.as_ptr()),
            params,
            PCWSTR::null(),
            SW_SHOWNORMAL,
        )
    };
    // Per Win32 contract, return value > 32 indicates success.
    (res.0 as isize) > 32
}

/// Coordinates all always-on Windows sensors and media/audio/utility command dispatch.
pub struct SensorHub {
    sink: EventSink,
    media: Option<media::MediaMonitor>,
    audio: Option<audio::AudioMonitor>,
    power: power::PowerMonitor,
    telemetry: telemetry::TelemetryMonitor,
    fullscreen: fullscreen::FullscreenMonitor,
    clipboard: clipboard::ClipboardMonitor,
    privacy: privacy::PrivacyMonitor,
    bluetooth: bluetooth::BluetoothMonitor,
    lyrics: lyrics::LyricsMonitor,
    owner_hwnd: Option<HWND>,
    dnd_active: bool,
    telemetry_active: bool,
    stopped: bool,
}

impl SensorHub {
    /// Starts enabled event-driven Windows sensors.
    pub fn start(cfg: &Config, sink: EventSink) -> Self {
        let media = Some(media::MediaMonitor::start(cfg.modules.media, sink.clone()));
        let audio = Some(audio::AudioMonitor::start(cfg.modules.audio, sink.clone()));
        let power = power::PowerMonitor::new(cfg.modules.power, sink.clone());
        let telemetry = telemetry::TelemetryMonitor::start(
            cfg.modules.telemetry,
            cfg.behavior.telemetry_interval_ms,
            sink.clone(),
        );
        let fullscreen =
            fullscreen::FullscreenMonitor::start(cfg.behavior.fullscreen_auto_hide, sink.clone());
        let clipboard = clipboard::ClipboardMonitor::new(cfg.modules.clipboard, sink.clone());
        let privacy = privacy::PrivacyMonitor::start(cfg.modules.privacy_dots, sink.clone());
        let bluetooth =
            bluetooth::BluetoothMonitor::start(cfg.modules.bluetooth_battery, sink.clone());
        let lyrics = lyrics::LyricsMonitor::start(cfg.modules.lyrics, sink.clone());

        Self {
            sink,
            media,
            audio,
            power,
            telemetry,
            fullscreen,
            clipboard,
            privacy,
            bluetooth,
            lyrics,
            owner_hwnd: None,
            dnd_active: false,
            telemetry_active: false,
            stopped: false,
        }
    }

    /// Applies updated module toggles and sampling intervals live.
    pub fn update_config(&mut self, cfg: &Config) {
        if let Some(ref mut m) = self.media {
            m.set_enabled(cfg.modules.media);
        }
        if let Some(ref mut a) = self.audio {
            a.set_enabled(cfg.modules.audio);
        }
        self.power.set_enabled(cfg.modules.power);
        self.telemetry
            .update_config(cfg.modules.telemetry, cfg.behavior.telemetry_interval_ms);
        self.fullscreen
            .set_enabled(cfg.behavior.fullscreen_auto_hide);
        self.clipboard.set_enabled(cfg.modules.clipboard);
        self.privacy.set_enabled(cfg.modules.privacy_dots);
        self.bluetooth.set_enabled(cfg.modules.bluetooth_battery);
        self.lyrics.set_enabled(cfg.modules.lyrics);
    }

    /// Pauses or resumes CPU/RAM/network telemetry sampling dynamically.
    /// When `false`, the telemetry worker blocks silently on a `Condvar` (0.00% CPU).
    pub fn set_telemetry_active(&mut self, active: bool) {
        self.telemetry_active = active;
        self.telemetry.set_active(active);
    }

    pub fn is_telemetry_active(&self) -> bool {
        self.telemetry_active && self.telemetry.is_active()
    }

    /// Returns compact telemetry history (up to 60 samples, oldest to newest).
    #[allow(dead_code)]
    pub fn telemetry_history(&self) -> Vec<SystemMetrics> {
        self.telemetry.history()
    }

    /// Returns whether the machine has a physical system battery.
    #[allow(dead_code)]
    pub fn has_battery(&self) -> bool {
        self.power.has_battery()
    }

    /// Returns cached fullscreen occlusion state from the foreground WinEvent hook.
    #[allow(dead_code)]
    pub fn is_fullscreen(&self) -> bool {
        self.fullscreen.is_fullscreen()
    }

    /// Optional safe DDC/CI brightness reader (`None` if unsupported by monitor).
    #[allow(dead_code)]
    pub fn brightness_percent(&self) -> Option<u8> {
        brightness::get_brightness_percent().ok()
    }

    /// Optional safe DDC/CI brightness setter (`false` if unsupported or failed).
    #[allow(dead_code)]
    pub fn set_brightness_percent(&self, percent: u8) -> bool {
        brightness::set_brightness_percent(percent).is_ok()
    }

    /// Executes sensor-owned commands (media playback, audio switcher/mixer, clipboard,
    /// lyrics, quick utilities, shelf open/reveal, scratchpad save, color picker, OCR, launcher).
    /// Returns `true` if handled.
    pub fn handle_command(&mut self, cmd: &UserCommand) -> bool {
        match cmd {
            UserCommand::MediaPlayPause => {
                if let Some(ref m) = self.media {
                    m.play_pause();
                }
                true
            }
            UserCommand::MediaNext => {
                if let Some(ref m) = self.media {
                    m.next();
                }
                true
            }
            UserCommand::MediaPrev => {
                if let Some(ref m) = self.media {
                    m.previous();
                }
                true
            }
            UserCommand::MediaSeek(secs) => {
                if let Some(ref m) = self.media {
                    m.seek_secs(*secs);
                }
                true
            }
            UserCommand::SetVolume(vol) => {
                if let Some(ref a) = self.audio {
                    a.set_volume(*vol);
                }
                true
            }
            UserCommand::ToggleMute => {
                if let Some(ref a) = self.audio {
                    a.toggle_mute();
                }
                true
            }
            UserCommand::SetAudioDevice(id) => {
                if let Some(ref a) = self.audio {
                    a.set_default_device(id.clone());
                }
                true
            }
            UserCommand::RefreshAudioSessions => {
                if let Some(ref a) = self.audio {
                    a.refresh_sessions();
                }
                true
            }
            UserCommand::SetAppVolume { id, volume } => {
                if let Some(ref a) = self.audio {
                    a.set_app_volume(id.clone(), *volume);
                }
                true
            }
            UserCommand::ToggleAppMute(id) => {
                if let Some(ref a) = self.audio {
                    a.toggle_app_mute(id.clone());
                }
                true
            }
            UserCommand::FetchLyrics {
                title,
                artist,
                album,
                duration_secs,
            } => {
                self.lyrics
                    .request(title.clone(), artist.clone(), album.clone(), *duration_secs);
                true
            }
            UserCommand::OpenShelfItem(path) => {
                let _ = utils::open_shelf_item(path);
                true
            }
            UserCommand::RevealShelfItem(path) => {
                let _ = utils::reveal_shelf_item(path);
                true
            }
            UserCommand::SystemLock => {
                let _ = utils::lock_workstation();
                true
            }
            UserCommand::SystemSleep => {
                let _ = utils::sleep_system();
                true
            }
            UserCommand::ToggleDnd => {
                self.dnd_active = !self.dnd_active;
                self.sink.emit(AppEvent::DndChanged(self.dnd_active));
                true
            }
            UserCommand::StartColorPicker => {
                if let Some(hex) = utils::pick_cursor_color_hex() {
                    let _ = self.clipboard.copy_text(&hex);
                    self.sink.emit(AppEvent::PickedColor(hex));
                }
                true
            }
            UserCommand::StartRegionOcr => {
                utils::start_screen_ocr(self.sink.clone(), self.owner_hwnd);
                true
            }
            UserCommand::SaveScratchpad(text) => {
                let _ = utils::save_scratchpad_text(text);
                true
            }
            UserCommand::CopyToClipboard(text) => {
                let _ = self.clipboard.copy_text(text);
                true
            }
            UserCommand::LaunchCommand(command) => {
                let _ = launch_shell_command(command);
                true
            }
            _ => false,
        }
    }

    /// Reads current battery/AC status synchronously for startup or `WM_POWERBROADCAST`.
    pub fn poll_power_now(&self) -> PowerState {
        self.power.poll_now()
    }

    /// Called by `window.rs` upon receiving `WM_CLIPBOARDUPDATE`.
    pub fn on_clipboard_update(&mut self) {
        self.clipboard.on_clipboard_update();
    }

    /// Optional owner HWND for clipboard open/write and OCR writeback reliability.
    #[allow(dead_code)]
    pub fn set_clipboard_owner_hwnd(&mut self, hwnd_raw: isize) {
        self.owner_hwnd = (hwnd_raw != 0).then_some(HWND(hwnd_raw as *mut std::ffi::c_void));
        self.clipboard.set_owner_hwnd(hwnd_raw);
    }

    /// Called by `window.rs` upon receiving `WM_POWERBROADCAST`.
    pub fn on_power_broadcast(&mut self, wparam: usize) {
        self.power.on_power_broadcast(wparam);
    }

    /// Cleanly unhooks callbacks and stops background threads promptly.
    pub fn shutdown(&mut self) {
        if self.stopped {
            return;
        }
        self.stopped = true;
        self.telemetry_active = false;

        self.telemetry.shutdown();
        self.fullscreen.shutdown();
        self.privacy.shutdown();
        self.bluetooth.shutdown();
        self.lyrics.shutdown();
        if let Some(ref mut a) = self.audio {
            a.shutdown();
        }
        self.audio = None;
        if let Some(ref mut m) = self.media {
            m.shutdown();
        }
        self.media = None;
    }
}

impl Drop for SensorHub {
    fn drop(&mut self) {
        self.shutdown();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn split_launch_command_handles_quotes_and_uris() {
        assert_eq!(
            split_launch_command("wt.exe"),
            Some(("wt.exe".into(), "".into()))
        );
        assert_eq!(
            split_launch_command("ms-settings:"),
            Some(("ms-settings:".into(), "".into()))
        );
        assert_eq!(
            split_launch_command("\"C:\\Program Files\\App\\app.exe\" --flag 1"),
            Some(("C:\\Program Files\\App\\app.exe".into(), "--flag 1".into()))
        );
        assert_eq!(
            split_launch_command("explorer.exe C:\\Windows"),
            Some(("explorer.exe".into(), "C:\\Windows".into()))
        );
        assert_eq!(split_launch_command("   "), None);
    }
}
