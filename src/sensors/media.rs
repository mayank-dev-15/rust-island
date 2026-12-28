//! 100% event-driven Windows SMTC global media session monitor.
//!
//! Runs on a dedicated MTA WinRT worker thread subscribing to:
//! - `CurrentSessionChanged`
//! - `MediaPropertiesChanged`
//! - `PlaybackInfoChanged`
//! - `TimelinePropertiesChanged`
//!
//! Callbacks only flip lightweight atomic dirty bits and wake a `Condvar` — zero polling
//! and zero re-entrant WinRT deadlocks. Album art thumbnails are decoded safely via WIC
//! into capped premultiplied BGRA `ArtworkData` with dominant accent color extraction.

use std::collections::VecDeque;
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::{Arc, Condvar, Mutex};
use std::thread::{self, JoinHandle};
use std::time::Duration;

use windows::Foundation::TypedEventHandler;
use windows::Media::Control::{
    GlobalSystemMediaTransportControlsSession as SmtcSession,
    GlobalSystemMediaTransportControlsSessionManager as SmtcManager,
    GlobalSystemMediaTransportControlsSessionPlaybackStatus as SmtcStatus,
};
use windows::Storage::Streams::{DataReader, IRandomAccessStreamReference};
use windows::Win32::Foundation::{HWND, LPARAM};
use windows::Win32::Graphics::Imaging::{
    CLSID_WICImagingFactory, GUID_WICPixelFormat32bppPBGRA, IWICImagingFactory,
    WICBitmapDitherTypeNone, WICBitmapInterpolationModeFant, WICBitmapPaletteTypeCustom,
    WICDecodeMetadataCacheOnLoad,
};
use windows::Win32::Media::Audio::{
    AudioSessionStateActive, IAudioSessionControl2, IAudioSessionManager2, IMMDevice,
    IMMDeviceEnumerator, MMDeviceEnumerator, eConsole, eRender,
};
use windows::Win32::System::Com::{CLSCTX_ALL, CLSCTX_INPROC_SERVER, CoCreateInstance, CoTaskMemFree};
use windows::Win32::System::Threading::{
    OpenProcess, PROCESS_NAME_WIN32, PROCESS_QUERY_LIMITED_INFORMATION,
    QueryFullProcessImageNameW,
};
use windows::Win32::System::WinRT::{RO_INIT_MULTITHREADED, RoInitialize, RoUninitialize};
use windows::Win32::UI::Input::KeyboardAndMouse::{
    INPUT, INPUT_0, INPUT_KEYBOARD, KEYBDINPUT, KEYEVENTF_KEYUP, SendInput, VIRTUAL_KEY,
    VK_MEDIA_NEXT_TRACK, VK_MEDIA_PLAY_PAUSE, VK_MEDIA_PREV_TRACK,
};
use windows::Win32::UI::WindowsAndMessaging::{EnumWindows, GetWindowTextW, IsWindowVisible};
use windows::core::{BOOL, GUID, HRESULT, Interface, PWSTR};

use crate::model::{AppEvent, ArtworkData, ColorRgba, MediaInfo, PlaybackStatus};
use crate::sensors::{EventSink, monotonic_ms};

const DIRTY_SESSION: u32 = 1 << 0;
const DIRTY_MEDIA: u32 = 1 << 1;
const DIRTY_PLAYBACK: u32 = 1 << 2;
const DIRTY_TIMELINE: u32 = 1 << 3;

const MAX_ARTWORK_BYTES: u64 = 8 * 1024 * 1024;
const MAX_ARTWORK_DIM: u32 = 192;
const TICKS_PER_SEC: f64 = 10_000_000.0;
const FALLBACK_POLL_INTERVAL: Duration = Duration::from_secs(2);

#[derive(Clone, Debug)]
enum MediaCmd {
    PlayPause,
    Next,
    Prev,
    Seek(f64),
    Refresh,
    Shutdown,
}

struct MediaShared {
    enabled: bool,
    stop: bool,
    dirty: AtomicU32,
    queue: VecDeque<MediaCmd>,
}

type SharedHandle = Arc<(Mutex<MediaShared>, Condvar)>;

fn signal_dirty(shared: &SharedHandle, bits: u32) {
    if let Ok(st) = shared.0.lock() {
        st.dirty.fetch_or(bits, Ordering::Release);
        shared.1.notify_all();
    }
}

fn push_cmd(shared: &SharedHandle, cmd: MediaCmd) {
    if let Ok(mut st) = shared.0.lock() {
        if matches!(cmd, MediaCmd::Shutdown) {
            st.stop = true;
        }
        // Coalesce repeated seek drags.
        if let MediaCmd::Seek(_) = cmd
            && let Some(pos) = st.queue.iter().rposition(|c| matches!(c, MediaCmd::Seek(_)))
        {
            st.queue[pos] = cmd;
        } else {
            st.queue.push_back(cmd);
        }
        shared.1.notify_all();
    }
}

/// Converts WinRT `TimeSpan.Duration` (100ns ticks) into safe non-negative seconds.
#[inline]
pub fn ticks_to_secs(ticks: i64) -> f64 {
    if ticks <= 0 {
        0.0
    } else {
        ticks as f64 / TICKS_PER_SEC
    }
}

/// Normalizes `(start, end, pos)` ticks into safe `(position_secs, duration_secs)`.
pub fn normalize_timeline_ticks(start: i64, end: i64, pos: i64) -> (f64, f64) {
    let duration = if end > start {
        ticks_to_secs(end.saturating_sub(start))
    } else {
        0.0
    };
    let rel_pos = ticks_to_secs(pos.saturating_sub(start));
    let clamped_pos = if duration > 0.0 {
        rel_pos.clamp(0.0, duration)
    } else {
        rel_pos.max(0.0)
    };
    (clamped_pos, duration)
}

/// Extracts a clean display-friendly app label from SMTC `SourceAppUserModelId`.
/// Covers mpv, VLC, Windows Media Player, Spotify, major browsers, foobar2000, MPC, PotPlayer.
pub fn clean_app_id(raw: &str) -> String {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return String::new();
    }
    let lower = trimmed.to_ascii_lowercase();
    if lower.contains("spotify") {
        return "Spotify".to_string();
    }
    if lower.contains("mpv") {
        return "mpv".to_string();
    }
    if lower.contains("vlc") {
        return "VLC".to_string();
    }
    if lower.contains("wmplayer")
        || lower.contains("zunemusic")
        || lower.contains("mediaplayer")
        || lower.contains("windows.photos")
    {
        return "Media Player".to_string();
    }
    if lower.contains("foobar") {
        return "foobar2000".to_string();
    }
    if lower.contains("mpc-hc") || lower.contains("mpc64") {
        return "MPC-HC".to_string();
    }
    if lower.contains("mpc-be") {
        return "MPC-BE".to_string();
    }
    if lower.contains("potplayer") {
        return "PotPlayer".to_string();
    }
    if lower.contains("aimp") {
        return "AIMP".to_string();
    }
    if lower.contains("applemusic") || lower.contains("itunes") {
        return "Apple Music".to_string();
    }
    if lower.contains("brave") {
        return "Brave".to_string();
    }
    if lower.contains("opera") {
        return "Opera".to_string();
    }
    if lower.contains("chrome") {
        return "Chrome".to_string();
    }
    if lower.contains("msedge") || lower.contains("edge") {
        return "Edge".to_string();
    }
    if lower.contains("firefox") {
        return "Firefox".to_string();
    }
    let tail = trimmed.rsplit(['\\', '!']).next().unwrap_or(trimmed);
    tail.trim_end_matches(".exe")
        .trim_end_matches(".EXE")
        .to_string()
}

/// Pure window-title fallback parser for desktop media players without active SMTC.
pub fn parse_player_window_title(window_title: &str) -> Option<(&'static str, String)> {
    let t = window_title.trim();
    if t.is_empty() {
        return None;
    }
    const SUFFIXES: &[(&str, &str)] = &[
        (" - VLC media player", "VLC"),
        (" - mpv", "mpv"),
        (" - Media Player Classic", "MPC-HC"),
        (" - MPC-HC", "MPC-HC"),
        (" - MPC-BE", "MPC-BE"),
        (" - PotPlayer", "PotPlayer"),
        (" - Windows Media Player", "Media Player"),
        (" - foobar2000", "foobar2000"),
    ];
    for &(suffix, app) in SUFFIXES {
        if let Some(stem) = t.strip_suffix(suffix) {
            let clean = stem.trim();
            if !clean.is_empty() && clean != "VLC" && clean != "mpv" {
                return Some((app, clean.to_string()));
            }
        }
    }
    None
}

/// Sends a system-wide media transport key via `SendInput` as a universal fallback
/// for players without SMTC (e.g., VLC, mpv, MPC-HC, PotPlayer).
fn send_media_key(vk: VIRTUAL_KEY) {
    let inputs = [
        INPUT {
            r#type: INPUT_KEYBOARD,
            Anonymous: INPUT_0 {
                ki: KEYBDINPUT {
                    wVk: vk,
                    dwFlags: Default::default(),
                    ..Default::default()
                },
            },
        },
        INPUT {
            r#type: INPUT_KEYBOARD,
            Anonymous: INPUT_0 {
                ki: KEYBDINPUT {
                    wVk: vk,
                    dwFlags: KEYEVENTF_KEYUP,
                    ..Default::default()
                },
            },
        },
    ];
    // SAFETY: Valid slice of 2 `INPUT` structs with exact struct size.
    unsafe {
        let _ = SendInput(&inputs, std::mem::size_of::<INPUT>() as i32);
    }
}

/// Non-blocking single-command JSON IPC write to `\\.\pipe\mpvsocket` (only if pipe exists).
fn mpv_ipc_command(json_line: &str) -> Option<String> {
    use std::io::{Read, Write};
    if !std::path::Path::new(r"\\.\pipe\mpvsocket").exists() {
        return None;
    }
    let mut pipe = std::fs::OpenOptions::new()
        .read(true)
        .write(true)
        .open(r"\\.\pipe\mpvsocket")
        .ok()?;
    let payload = if json_line.ends_with('\n') {
        json_line.as_bytes().to_vec()
    } else {
        format!("{json_line}\n").into_bytes()
    };
    pipe.write_all(&payload).ok()?;
    let _ = pipe.flush();
    let mut reply = [0u8; 1024];
    let read = pipe.read(&mut reply).ok()?;
    (read > 0).then(|| String::from_utf8_lossy(&reply[..read]).to_string())
}

fn mpv_query_fallback() -> Option<MediaInfo> {
    let title_resp = mpv_ipc_command(r#"{"command":["get_property","media-title"]}"#)?;
    let title = extract_mpv_json_string(&title_resp).unwrap_or_else(|| "mpv".to_string());
    let paused = mpv_ipc_command(r#"{"command":["get_property","pause"]}"#)
        .map(|r| r.contains("\"data\":true"))
        .unwrap_or(false);
    let pos = mpv_ipc_command(r#"{"command":["get_property","time-pos"]}"#)
        .and_then(|r| extract_mpv_json_f64(&r))
        .unwrap_or(0.0);
    let dur = mpv_ipc_command(r#"{"command":["get_property","duration"]}"#)
        .and_then(|r| extract_mpv_json_f64(&r))
        .unwrap_or(0.0);
    Some(MediaInfo {
        title,
        artist: String::new(),
        album: String::new(),
        app_id: "mpv".to_string(),
        status: if paused {
            PlaybackStatus::Paused
        } else {
            PlaybackStatus::Playing
        },
        position_secs: pos.max(0.0),
        duration_secs: dur.max(0.0),
        timeline_updated_ms: monotonic_ms(),
        can_play_pause: true,
        can_next: true,
        can_prev: true,
        can_seek: dur > 0.0,
        ..Default::default()
    })
}

fn extract_mpv_json_string(resp: &str) -> Option<String> {
    let idx = resp.find("\"data\"")?;
    let rest = resp[idx + 6..].trim_start().strip_prefix(':')?.trim_start();
    let rest = rest.strip_prefix('"')?;
    let end = rest.find('"')?;
    Some(rest[..end].to_string())
}

fn extract_mpv_json_f64(resp: &str) -> Option<f64> {
    let idx = resp.find("\"data\"")?;
    let rest = resp[idx + 6..].trim_start().strip_prefix(':')?.trim_start();
    let num_end = rest
        .find(|c: char| !(c.is_ascii_digit() || c == '.' || c == '-'))
        .unwrap_or(rest.len());
    rest[..num_end].parse::<f64>().ok()
}

unsafe extern "system" fn enum_player_windows_proc(hwnd: HWND, lparam: LPARAM) -> BOOL {
    if !unsafe { IsWindowVisible(hwnd) }.as_bool() {
        return BOOL(1);
    }
    let mut buf = [0u16; 256];
    let len = unsafe { GetWindowTextW(hwnd, &mut buf) };
    if len <= 0 {
        return BOOL(1);
    }
    let title = String::from_utf16_lossy(&buf[..len as usize]);
    if let Some((app, clean)) = parse_player_window_title(&title) {
        unsafe {
            let out = &mut *(lparam.0 as *mut Option<(String, String)>);
            *out = Some((app.to_string(), clean));
        }
        return BOOL(0);
    }
    BOOL(1)
}

/// Returns `true` if two `MediaInfo` snapshots represent identical visible media state
/// (prevents redundant UI wakeups on sparse desktop fallback checks).
pub fn same_media_snapshot(a: &MediaInfo, b: &MediaInfo) -> bool {
    a.status == b.status
        && a.title == b.title
        && a.artist == b.artist
        && a.album == b.album
        && a.app_id == b.app_id
        && (a.duration_secs - b.duration_secs).abs() < 0.5
        && ((a.position_secs - b.position_secs).abs() < 1.5 || a.status != PlaybackStatus::Playing)
}

/// Returns `true` if a cleaned app label corresponds to a known audio/video player or browser.
pub fn is_known_media_app(app_label: &str) -> bool {
    matches!(
        app_label,
        "Spotify"
            | "mpv"
            | "VLC"
            | "Media Player"
            | "foobar2000"
            | "MPC-HC"
            | "MPC-BE"
            | "PotPlayer"
            | "AIMP"
            | "Apple Music"
            | "Chrome"
            | "Edge"
            | "Firefox"
            | "Brave"
            | "Opera"
    )
}

fn process_stem_from_pid(pid: u32) -> Option<String> {
    if pid == 0 {
        return None;
    }
    let handle = unsafe { OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid) }.ok()?;
    let mut buf = [0u16; 260];
    let mut size = buf.len() as u32;
    let ok = unsafe {
        QueryFullProcessImageNameW(
            handle,
            PROCESS_NAME_WIN32,
            PWSTR(buf.as_mut_ptr()),
            &mut size,
        )
    }
    .is_ok();
    unsafe {
        let _ = windows::Win32::Foundation::CloseHandle(handle);
    }
    if !ok || size == 0 {
        return None;
    }
    let full = String::from_utf16_lossy(&buf[..size as usize]);
    let file = full.rsplit(['\\', '/']).next().unwrap_or(&full);
    Some(clean_app_id(file))
}

fn activate_session_manager(device: &IMMDevice) -> Option<IAudioSessionManager2> {
    type ActivateFn = unsafe extern "system" fn(
        this: *mut std::ffi::c_void,
        iid: *const GUID,
        dw_cls_ctx: u32,
        p_activation_params: *const std::ffi::c_void,
        pp_interface: *mut *mut std::ffi::c_void,
    ) -> HRESULT;
    let raw = device.as_raw();
    if raw.is_null() {
        return None;
    }
    let mut out: *mut std::ffi::c_void = std::ptr::null_mut();
    let hr = unsafe {
        let vtbl = *(raw as *const *const usize);
        let activate: ActivateFn = std::mem::transmute(*vtbl.add(3));
        activate(
            raw,
            &IAudioSessionManager2::IID,
            CLSCTX_ALL.0,
            std::ptr::null(),
            &mut out,
        )
    };
    if hr.is_err() || out.is_null() {
        return None;
    }
    Some(unsafe { IAudioSessionManager2::from_raw(out) })
}

/// Queries Core Audio for non-system audio sessions: returns `(active_known_apps, inactive_known_apps)`.
fn probe_active_audio_apps() -> (Vec<String>, Vec<String>) {
    let mut active = Vec::new();
    let mut inactive = Vec::new();
    let Ok(enumerator): Result<IMMDeviceEnumerator, _> =
        (unsafe { CoCreateInstance(&MMDeviceEnumerator, None, CLSCTX_ALL) })
    else {
        return (active, inactive);
    };
    let Ok(device) = (unsafe { enumerator.GetDefaultAudioEndpoint(eRender, eConsole) }) else {
        return (active, inactive);
    };
    let Some(mgr) = activate_session_manager(&device) else {
        return (active, inactive);
    };
    let Ok(sess_enum) = (unsafe { mgr.GetSessionEnumerator() }) else {
        return (active, inactive);
    };
    let count = unsafe { sess_enum.GetCount() }.unwrap_or(0).max(0);
    for i in 0..count {
        let Ok(ctrl) = (unsafe { sess_enum.GetSession(i) }) else {
            continue;
        };
        let Ok(ctrl2) = ctrl.cast::<IAudioSessionControl2>() else {
            continue;
        };
        if unsafe { ctrl2.IsSystemSoundsSession() }.is_ok() {
            continue;
        }
        let pid = unsafe { ctrl2.GetProcessId() }.unwrap_or(0);
        let Some(label) = process_stem_from_pid(pid) else {
            continue;
        };
        let _ = unsafe { ctrl2.GetDisplayName() }.map(|p| {
            if !p.0.is_null() {
                unsafe { CoTaskMemFree(Some(p.0.cast())) };
            }
        });
        if !is_known_media_app(&label) {
            continue;
        }
        let is_active = unsafe { ctrl.GetState() }
            .map(|st| st == AudioSessionStateActive)
            .unwrap_or(false);
        if is_active {
            if !active.contains(&label) {
                active.push(label);
            }
        } else if !inactive.contains(&label) {
            inactive.push(label);
        }
    }
    (active, inactive)
}

/// Scans visible desktop windows & Core Audio active sessions as universal fallback
/// when SMTC has no playing session (covers mpv, VLC, WMP, MPC, PotPlayer, and
/// browser tabs whose SMTC metadata is disabled or missing).
fn detect_desktop_player_fallback() -> Option<MediaInfo> {
    if let Some(mpv) = mpv_query_fallback() {
        return Some(mpv);
    }

    let (active_apps, inactive_apps) = probe_active_audio_apps();

    let mut found: Option<(String, String)> = None;
    // SAFETY: `found` lives for the entire synchronous `EnumWindows` call.
    unsafe {
        let _ = EnumWindows(
            Some(enum_player_windows_proc),
            LPARAM(&mut found as *mut _ as isize),
        );
    }
    if let Some((app, title)) = found {
        let status = if active_apps.iter().any(|a| a == &app) {
            PlaybackStatus::Playing
        } else if inactive_apps.iter().any(|a| a == &app) {
            PlaybackStatus::Paused
        } else {
            // Real media file open in player window title with no inactive session found.
            PlaybackStatus::Playing
        };
        return Some(MediaInfo {
            title,
            artist: String::new(),
            album: String::new(),
            app_id: app,
            status,
            timeline_updated_ms: monotonic_ms(),
            can_play_pause: true,
            can_next: true,
            can_prev: true,
            can_seek: false,
            ..Default::default()
        });
    }

    // Universal Core Audio catch-all: if any known browser/player is actively outputting
    // sound even without SMTC or a recognized window title suffix, show it as Playing.
    if let Some(app) = active_apps.into_iter().next() {
        return Some(MediaInfo {
            title: format!("Playing in {app}"),
            artist: String::new(),
            album: String::new(),
            app_id: app,
            status: PlaybackStatus::Playing,
            timeline_updated_ms: monotonic_ms(),
            can_play_pause: true,
            can_next: true,
            can_prev: true,
            can_seek: false,
            ..Default::default()
        });
    }
    None
}

fn map_playback_status(status: SmtcStatus, has_metadata: bool) -> PlaybackStatus {
    match status {
        SmtcStatus::Playing => PlaybackStatus::Playing,
        SmtcStatus::Paused => PlaybackStatus::Paused,
        SmtcStatus::Stopped => PlaybackStatus::Stopped,
        SmtcStatus::Closed => PlaybackStatus::Closed,
        // During transient track switches (`Opened` / `Changing`), avoid flickering away.
        SmtcStatus::Opened | SmtcStatus::Changing => {
            if has_metadata {
                PlaybackStatus::Paused
            } else {
                PlaybackStatus::Stopped
            }
        }
        _ => PlaybackStatus::Closed,
    }
}

/// Extracts a tasteful saturation-weighted accent color from premultiplied BGRA pixels.
pub fn extract_accent_color(bgra_premul: &[u8], width: u32, height: u32) -> Option<ColorRgba> {
    let pixel_count = (width as usize).checked_mul(height as usize)?;
    if pixel_count == 0 || bgra_premul.len() < pixel_count * 4 {
        return None;
    }

    let step = (pixel_count / 512).max(1);
    let mut sum_r = 0.0f64;
    let mut sum_g = 0.0f64;
    let mut sum_b = 0.0f64;
    let mut sum_w = 0.0f64;

    for idx in (0..pixel_count).step_by(step) {
        let base = idx * 4;
        let a = bgra_premul[base + 3] as f64 / 255.0;
        if a < 0.5 {
            continue;
        }
        let b = (bgra_premul[base] as f64 / 255.0 / a).clamp(0.0, 1.0);
        let g = (bgra_premul[base + 1] as f64 / 255.0 / a).clamp(0.0, 1.0);
        let r = (bgra_premul[base + 2] as f64 / 255.0 / a).clamp(0.0, 1.0);

        let max_c = r.max(g).max(b);
        let min_c = r.min(g).min(b);
        let sat = if max_c > 0.001 {
            (max_c - min_c) / max_c
        } else {
            0.0
        };
        let lum = 0.2126 * r + 0.7152 * g + 0.0722 * b;
        // Skip near-black and near-white pixels; reward vibrant midtones.
        if !(0.08..=0.92).contains(&lum) {
            continue;
        }
        let w = (sat * sat + 0.08) * (1.0 - (lum - 0.5).abs() * 1.4).max(0.2);
        sum_r += r * w;
        sum_g += g * w;
        sum_b += b * w;
        sum_w += w;
    }

    if sum_w <= 0.01 {
        return None;
    }
    Some(ColorRgba::new(
        (sum_r / sum_w).clamp(0.0, 1.0) as f32,
        (sum_g / sum_w).clamp(0.0, 1.0) as f32,
        (sum_b / sum_w).clamp(0.0, 1.0) as f32,
        1.0,
    ))
}

fn read_thumbnail_bytes(thumb_ref: &IRandomAccessStreamReference) -> Option<Vec<u8>> {
    let stream = thumb_ref.OpenReadAsync().ok()?.join().ok()?;
    let size = stream.Size().ok()?;
    if size == 0 || size > MAX_ARTWORK_BYTES {
        return None;
    }
    let size_u32 = u32::try_from(size).ok()?;
    let input = stream.GetInputStreamAt(0).ok()?;
    let reader = DataReader::CreateDataReader(&input).ok()?;
    let loaded = reader.LoadAsync(size_u32).ok()?.join().ok()?;
    if loaded == 0 {
        return None;
    }
    let mut bytes = vec![0u8; loaded as usize];
    reader.ReadBytes(&mut bytes).ok()?;
    Some(bytes)
}

fn decode_artwork_wic(
    factory: &IWICImagingFactory,
    raw_bytes: &[u8],
) -> Option<(ArtworkData, Option<ColorRgba>)> {
    if raw_bytes.is_empty() {
        return None;
    }
    // SAFETY: All WIC interfaces are used on the initialized MTA thread.
    unsafe {
        let stream = factory.CreateStream().ok()?;
        stream.InitializeFromMemory(raw_bytes).ok()?;

        let decoder = factory
            .CreateDecoderFromStream(&stream, std::ptr::null(), WICDecodeMetadataCacheOnLoad)
            .ok()?;
        let frame = decoder.GetFrame(0).ok()?;

        let (mut src_w, mut src_h) = (0u32, 0u32);
        frame.GetSize(&mut src_w, &mut src_h).ok()?;
        if src_w == 0 || src_h == 0 {
            return None;
        }

        let max_side = src_w.max(src_h);
        let (dst_w, dst_h) = if max_side > MAX_ARTWORK_DIM {
            let scale = MAX_ARTWORK_DIM as f64 / max_side as f64;
            (
                (src_w as f64 * scale).round().max(1.0) as u32,
                (src_h as f64 * scale).round().max(1.0) as u32,
            )
        } else {
            (src_w, src_h)
        };

        let scaler = factory.CreateBitmapScaler().ok()?;
        scaler
            .Initialize(&frame, dst_w, dst_h, WICBitmapInterpolationModeFant)
            .ok()?;

        let converter = factory.CreateFormatConverter().ok()?;
        converter
            .Initialize(
                &scaler,
                &GUID_WICPixelFormat32bppPBGRA,
                WICBitmapDitherTypeNone,
                None,
                0.0,
                WICBitmapPaletteTypeCustom,
            )
            .ok()?;

        let stride = dst_w.checked_mul(4)?;
        let buf_len = (stride as usize).checked_mul(dst_h as usize)?;
        let mut pixels = vec![0u8; buf_len];
        converter
            .CopyPixels(std::ptr::null(), stride, &mut pixels)
            .ok()?;

        let accent = extract_accent_color(&pixels, dst_w, dst_h);
        let art = ArtworkData {
            width: dst_w,
            height: dst_h,
            bgra_premul: Arc::from(pixels),
        };
        Some((art, accent))
    }
}

struct SessionBinding {
    session: SmtcSession,
    media_token: Option<i64>,
    playback_token: Option<i64>,
    timeline_token: Option<i64>,
}

impl SessionBinding {
    fn attach(session: SmtcSession, shared: &SharedHandle) -> Self {
        let s_m = Arc::clone(shared);
        let media_token = session
            .MediaPropertiesChanged(&TypedEventHandler::new(move |_, _| {
                signal_dirty(&s_m, DIRTY_MEDIA);
                Ok(())
            }))
            .ok();

        let s_p = Arc::clone(shared);
        let playback_token = session
            .PlaybackInfoChanged(&TypedEventHandler::new(move |_, _| {
                signal_dirty(&s_p, DIRTY_PLAYBACK);
                Ok(())
            }))
            .ok();

        let s_t = Arc::clone(shared);
        let timeline_token = session
            .TimelinePropertiesChanged(&TypedEventHandler::new(move |_, _| {
                signal_dirty(&s_t, DIRTY_TIMELINE);
                Ok(())
            }))
            .ok();

        Self {
            session,
            media_token,
            playback_token,
            timeline_token,
        }
    }

    fn detach(&self) {
        if let Some(tok) = self.media_token {
            let _ = self.session.RemoveMediaPropertiesChanged(tok);
        }
        if let Some(tok) = self.playback_token {
            let _ = self.session.RemovePlaybackInfoChanged(tok);
        }
        if let Some(tok) = self.timeline_token {
            let _ = self.session.RemoveTimelinePropertiesChanged(tok);
        }
    }
}

/// Event-driven SMTC media session monitor with command dispatch and artwork decoding.
pub struct MediaMonitor {
    shared: SharedHandle,
    thread: Option<JoinHandle<()>>,
}

impl MediaMonitor {
    pub fn start(enabled: bool, sink: EventSink) -> Self {
        let shared = Arc::new((
            Mutex::new(MediaShared {
                enabled,
                stop: false,
                dirty: AtomicU32::new(DIRTY_SESSION | DIRTY_MEDIA | DIRTY_PLAYBACK | DIRTY_TIMELINE),
                queue: VecDeque::new(),
            }),
            Condvar::new(),
        ));

        let worker_shared = Arc::clone(&shared);
        let thread = thread::Builder::new()
            .name("ri-smtc".into())
            .spawn(move || media_worker(worker_shared, sink))
            .ok();

        Self { shared, thread }
    }

    pub fn set_enabled(&mut self, enabled: bool) {
        if let Ok(mut st) = self.shared.0.lock() {
            let changed = st.enabled != enabled;
            st.enabled = enabled;
            if changed && enabled {
                st.dirty
                    .fetch_or(DIRTY_SESSION | DIRTY_MEDIA | DIRTY_PLAYBACK | DIRTY_TIMELINE, Ordering::Release);
                self.shared.1.notify_all();
            }
        }
    }

    pub fn play_pause(&self) {
        push_cmd(&self.shared, MediaCmd::PlayPause);
    }

    pub fn next(&self) {
        push_cmd(&self.shared, MediaCmd::Next);
    }

    pub fn previous(&self) {
        push_cmd(&self.shared, MediaCmd::Prev);
    }

    pub fn seek_secs(&self, position_secs: f64) {
        if position_secs.is_finite() {
            push_cmd(&self.shared, MediaCmd::Seek(position_secs.max(0.0)));
        }
    }

    #[allow(dead_code)]
    pub fn refresh(&self) {
        push_cmd(&self.shared, MediaCmd::Refresh);
    }

    pub fn shutdown(&mut self) {
        push_cmd(&self.shared, MediaCmd::Shutdown);
        if let Some(handle) = self.thread.take() {
            let _ = handle.join();
        }
    }
}

impl Drop for MediaMonitor {
    fn drop(&mut self) {
        self.shutdown();
    }
}

/// Pure session-selection policy: prefers an actively playing session, then current
/// non-closed session, then any other non-closed session (handles Chrome/Spotify/VLC quirks
/// where `GetCurrentSession()` may lag behind `GetSessions()`).
pub fn choose_best_session_index(
    current_idx: Option<usize>,
    statuses: &[SmtcStatus],
) -> Option<usize> {
    if let Some(ci) = current_idx
        && statuses.get(ci).copied() == Some(SmtcStatus::Playing)
    {
        return Some(ci);
    }
    if let Some((i, _)) = statuses
        .iter()
        .enumerate()
        .find(|(_, s)| **s == SmtcStatus::Playing)
    {
        return Some(i);
    }
    if let Some(ci) = current_idx
        && let Some(st) = statuses.get(ci).copied()
        && st != SmtcStatus::Closed
    {
        return Some(ci);
    }
    statuses
        .iter()
        .enumerate()
        .find(|(_, s)| **s != SmtcStatus::Closed)
        .map(|(i, _)| i)
}

/// Checks whether a WinRT HRESULT indicates an RPC disconnect / dead media host.
#[inline]
fn is_rpc_disconnect(hr: u32) -> bool {
    matches!(hr, 0x8007_06BA | 0x8001_0108 | 0x8007_06BE)
}

struct ManagerBinding {
    manager: SmtcManager,
    current_token: Option<i64>,
    sessions_token: Option<i64>,
}

impl ManagerBinding {
    fn detach(&self) {
        if let Some(t) = self.current_token {
            let _ = self.manager.RemoveCurrentSessionChanged(t);
        }
        if let Some(t) = self.sessions_token {
            let _ = self.manager.RemoveSessionsChanged(t);
        }
    }
}

fn acquire_manager(shared: &SharedHandle) -> Option<ManagerBinding> {
    let op = match SmtcManager::RequestAsync() {
        Ok(o) => o,
        Err(e) => {
            eprintln!("[rust-island] SMTC RequestAsync failed: {e}");
            return None;
        }
    };
    let manager = match op.join() {
        Ok(m) => m,
        Err(e) => {
            eprintln!("[rust-island] SMTC RequestAsync join failed: {e}");
            return None;
        }
    };
    let s1 = Arc::clone(shared);
    let current_token = manager
        .CurrentSessionChanged(&TypedEventHandler::new(move |_, _| {
            signal_dirty(&s1, DIRTY_SESSION | DIRTY_MEDIA | DIRTY_PLAYBACK | DIRTY_TIMELINE);
            Ok(())
        }))
        .ok();
    let s2 = Arc::clone(shared);
    let sessions_token = manager
        .SessionsChanged(&TypedEventHandler::new(move |_, _| {
            signal_dirty(&s2, DIRTY_SESSION | DIRTY_MEDIA | DIRTY_PLAYBACK | DIRTY_TIMELINE);
            Ok(())
        }))
        .ok();
    Some(ManagerBinding {
        manager,
        current_token,
        sessions_token,
    })
}

/// Picks the best available SMTC session across `GetCurrentSession()` and `GetSessions()`.
fn pick_best_session(mgr: &SmtcManager) -> Result<Option<SmtcSession>, u32> {
    let current = match mgr.GetCurrentSession() {
        Ok(s) => Some(s),
        Err(e) => {
            let code = e.code().0 as u32;
            if is_rpc_disconnect(code) {
                return Err(code);
            }
            None
        }
    };
    let cur_app = current
        .as_ref()
        .and_then(|s| s.SourceAppUserModelId().ok())
        .map(|h| h.to_string_lossy());
    let cur_status = current
        .as_ref()
        .and_then(|s| s.GetPlaybackInfo().ok())
        .and_then(|pb| pb.PlaybackStatus().ok());

    if cur_status == Some(SmtcStatus::Playing) {
        return Ok(current);
    }

    let sessions_vec = match mgr.GetSessions() {
        Ok(v) => v,
        Err(e) => {
            let code = e.code().0 as u32;
            if is_rpc_disconnect(code) {
                return Err(code);
            }
            return Ok(current);
        }
    };
    let count = sessions_vec.Size().unwrap_or(0);
    if count == 0 {
        return Ok(current);
    }

    let mut sessions = Vec::with_capacity(count as usize);
    let mut statuses = Vec::with_capacity(count as usize);
    let mut current_idx = None;
    for i in 0..count {
        if let Ok(sess) = sessions_vec.GetAt(i) {
            let st = sess
                .GetPlaybackInfo()
                .and_then(|pb| pb.PlaybackStatus())
                .unwrap_or(SmtcStatus::Closed);
            if current_idx.is_none()
                && let Some(ref ca) = cur_app
                && let Ok(sa) = sess.SourceAppUserModelId()
                && sa.to_string_lossy() == *ca
            {
                current_idx = Some(sessions.len());
            }
            sessions.push(sess);
            statuses.push(st);
        }
    }

    if let Some(best_idx) = choose_best_session_index(current_idx, &statuses) {
        Ok(sessions.into_iter().nth(best_idx))
    } else {
        Ok(current)
    }
}

/// Dispatches play/pause with fallback to explicit `TryPauseAsync`/`TryPlayAsync`
/// for players where `TryTogglePlayPauseAsync` is unsupported or returns `false`.
fn dispatch_play_pause(session: &SmtcSession) {
    let pb = session.GetPlaybackInfo().ok();
    let is_playing = pb
        .as_ref()
        .and_then(|p| p.PlaybackStatus().ok())
        .map(|s| s == SmtcStatus::Playing)
        .unwrap_or(false);
    let toggle_enabled = pb
        .as_ref()
        .and_then(|p| p.Controls().ok())
        .and_then(|c| c.IsPlayPauseToggleEnabled().ok())
        .unwrap_or(true);

    if toggle_enabled
        && let Ok(op) = session.TryTogglePlayPauseAsync()
        && op.join().unwrap_or(false)
    {
        return;
    }
    if is_playing {
        if let Ok(op) = session.TryPauseAsync() {
            let _ = op.join();
        }
    } else if let Ok(op) = session.TryPlayAsync() {
        let _ = op.join();
    }
}

fn read_session_snapshot(
    session: &SmtcSession,
    wic: Option<&IWICImagingFactory>,
    prev: &MediaInfo,
    refresh_media: bool,
    artwork_version: &mut u64,
    last_track_key: &mut String,
) -> Option<MediaInfo> {
    let mut info = prev.clone();
    let app_id_raw = session
        .SourceAppUserModelId()
        .map(|s| s.to_string_lossy())
        .unwrap_or_default();
    info.app_id = clean_app_id(&app_id_raw);

    if refresh_media {
        if let Ok(props_op) = session.TryGetMediaPropertiesAsync()
            && let Ok(props) = props_op.join()
        {
            let title = props.Title().map(|s| s.to_string_lossy()).unwrap_or_default();
            let artist = props.Artist().map(|s| s.to_string_lossy()).unwrap_or_default();
            let album = props
                .AlbumTitle()
                .map(|s| s.to_string_lossy())
                .unwrap_or_default();

            let track_key = format!("{}|{}|{}|{}", info.app_id, title, artist, album);
            let track_changed = track_key != *last_track_key;

            info.title = title;
            info.artist = artist;
            info.album = album;

            if track_changed || info.artwork.is_none() {
                if let (Some(factory), Ok(thumb_ref)) = (wic, props.Thumbnail()) {
                    if let Some(raw_bytes) = read_thumbnail_bytes(&thumb_ref) {
                        if let Some((art, accent)) = decode_artwork_wic(factory, &raw_bytes) {
                            *artwork_version = artwork_version.wrapping_add(1);
                            info.artwork_version = *artwork_version;
                            info.artwork = Some(art);
                            info.accent_color = accent;
                        } else if track_changed {
                            info.artwork = None;
                            info.accent_color = None;
                            *artwork_version = artwork_version.wrapping_add(1);
                            info.artwork_version = *artwork_version;
                        }
                    } else if track_changed {
                        info.artwork = None;
                        info.accent_color = None;
                        *artwork_version = artwork_version.wrapping_add(1);
                        info.artwork_version = *artwork_version;
                    }
                } else if track_changed {
                    info.artwork = None;
                    info.accent_color = None;
                    *artwork_version = artwork_version.wrapping_add(1);
                    info.artwork_version = *artwork_version;
                }
                *last_track_key = track_key;
            }
        }
    }

    let has_meta = !info.title.is_empty() || !info.artist.is_empty();
    if let Ok(pb) = session.GetPlaybackInfo() {
        info.status = pb
            .PlaybackStatus()
            .map(|s| map_playback_status(s, has_meta))
            .unwrap_or(PlaybackStatus::Closed);
        if let Ok(ctrl) = pb.Controls() {
            info.can_play_pause = ctrl.IsPlayPauseToggleEnabled().unwrap_or(true)
                || ctrl.IsPlayEnabled().unwrap_or(false)
                || ctrl.IsPauseEnabled().unwrap_or(false);
            info.can_next = ctrl.IsNextEnabled().unwrap_or(false);
            info.can_prev = ctrl.IsPreviousEnabled().unwrap_or(false);
            info.can_seek = ctrl.IsPlaybackPositionEnabled().unwrap_or(false);
        }
    }

    // Ensure untagged active streams (e.g. VLC/browser video without metadata) still report
    // `has_media() == true` so the Dynamic Island shows controls cleanly.
    if info.title.is_empty()
        && info.artist.is_empty()
        && !info.app_id.is_empty()
        && matches!(info.status, PlaybackStatus::Playing | PlaybackStatus::Paused)
    {
        info.title = info.app_id.clone();
    }

    if let Ok(tl) = session.GetTimelineProperties() {
        let start = tl.StartTime().map(|t| t.duration).unwrap_or(0);
        let end = tl.EndTime().map(|t| t.duration).unwrap_or(0);
        let pos = tl.Position().map(|t| t.duration).unwrap_or(0);
        let (pos_s, dur_s) = normalize_timeline_ticks(start, end, pos);
        info.position_secs = pos_s;
        info.duration_secs = dur_s;
        info.timeline_updated_ms = monotonic_ms();
    }

    Some(info)
}

fn media_worker(shared: SharedHandle, sink: EventSink) {
    // SAFETY: Initializes MTA WinRT apartment for this dedicated thread.
    let ro_res = unsafe { RoInitialize(RO_INIT_MULTITHREADED) };
    let ro_ok = ro_res.is_ok();
    if let Err(ref e) = ro_res {
        eprintln!("[rust-island] SMTC RoInitialize failed: {e}");
    }

    // SAFETY: Create WIC imaging factory for decoding SMTC artwork thumbnails.
    let wic: Option<IWICImagingFactory> =
        unsafe { CoCreateInstance(&CLSID_WICImagingFactory, None, CLSCTX_INPROC_SERVER) }.ok();

    let mut manager: Option<ManagerBinding> = None;
    let mut binding: Option<SessionBinding> = None;
    let mut last_info = MediaInfo::default();
    let mut last_track_key = String::new();
    let mut artwork_version = 0u64;
    let mut retry_backoff_ms = 2000u64;
    let mut using_fallback = false;

    loop {
        let smtc_playing = binding.is_some() && !using_fallback && last_info.is_playing();
        let (stop, enabled, dirty, cmd, woke_for_fallback) = {
            let mut guard = match shared.0.lock() {
                Ok(g) => g,
                Err(_) => break,
            };
            let mut fallback_tick = false;
            while !guard.stop
                && guard.queue.is_empty()
                && (!guard.enabled || guard.dirty.load(Ordering::Acquire) == 0)
            {
                if manager.is_none() && guard.enabled {
                    // Cancelable backoff before retrying SMTC manager acquisition.
                    let (g, _) = match shared
                        .1
                        .wait_timeout(guard, Duration::from_millis(retry_backoff_ms))
                    {
                        Ok(res) => res,
                        Err(_) => return,
                    };
                    guard = g;
                    guard.dirty.fetch_or(DIRTY_SESSION, Ordering::Release);
                    retry_backoff_ms = (retry_backoff_ms * 2).min(30_000);
                } else if guard.enabled && !smtc_playing {
                    // Sparse 2s check ONLY while SMTC has no playing session so non-SMTC players
                    // (mpv, VLC, WMP, MPC, PotPlayer, audio-only tabs) are detected promptly.
                    let (g, timeout) = match shared
                        .1
                        .wait_timeout(guard, FALLBACK_POLL_INTERVAL)
                    {
                        Ok(res) => res,
                        Err(_) => return,
                    };
                    guard = g;
                    if timeout.timed_out()
                        && guard.queue.is_empty()
                        && guard.dirty.load(Ordering::Acquire) == 0
                    {
                        fallback_tick = true;
                        break;
                    }
                } else {
                    guard = match shared.1.wait(guard) {
                        Ok(g) => g,
                        Err(_) => return,
                    };
                }
            }
            let d = guard.dirty.swap(0, Ordering::AcqRel);
            let c = guard.queue.pop_front();
            (guard.stop, guard.enabled, d, c, fallback_tick)
        };

        if stop || matches!(cmd, Some(MediaCmd::Shutdown)) {
            break;
        }

        // Sparse desktop/audio fallback check when SMTC has no active playing session.
        if woke_for_fallback && enabled && dirty == 0 && cmd.is_none() {
            if let Some(fallback) = detect_desktop_player_fallback() {
                // Only override an existing paused SMTC session when the fallback is actively Playing.
                let should_surface = using_fallback || binding.is_none() || fallback.is_playing();
                if should_surface {
                    using_fallback = true;
                    if !same_media_snapshot(&last_info, &fallback) {
                        last_info = fallback.clone();
                        sink.emit(AppEvent::MediaUpdated(fallback));
                    }
                }
            } else if using_fallback {
                using_fallback = false;
                if binding.is_some() {
                    // Re-read the underlying SMTC session cleanly once fallback player closes.
                    signal_dirty(&shared, DIRTY_MEDIA | DIRTY_PLAYBACK | DIRTY_TIMELINE);
                } else if last_info.has_media() || last_info.status != PlaybackStatus::Closed {
                    last_info = MediaInfo::default();
                    last_track_key.clear();
                    sink.emit(AppEvent::MediaUpdated(MediaInfo::default()));
                }
            }
            continue;
        }

        // Dispatch user media command immediately, lazily binding a session if needed.
        if let Some(c) = cmd {
            if !matches!(c, MediaCmd::Refresh | MediaCmd::Shutdown) {
                if manager.is_none() {
                    manager = acquire_manager(&shared);
                }
                if binding.is_none()
                    && let Some(ref mgr_b) = manager
                    && let Ok(Some(sess)) = pick_best_session(&mgr_b.manager)
                {
                    binding = Some(SessionBinding::attach(sess, &shared));
                }
            }
            match c {
                MediaCmd::Refresh => {
                    signal_dirty(
                        &shared,
                        DIRTY_SESSION | DIRTY_MEDIA | DIRTY_PLAYBACK | DIRTY_TIMELINE,
                    );
                }
                MediaCmd::PlayPause => {
                    if !using_fallback
                        && let Some(ref b) = binding
                    {
                        dispatch_play_pause(&b.session);
                        signal_dirty(&shared, DIRTY_PLAYBACK | DIRTY_TIMELINE);
                    } else if mpv_ipc_command(r#"{"command":["cycle","pause"]}"#).is_some() {
                        signal_dirty(&shared, DIRTY_SESSION | DIRTY_PLAYBACK | DIRTY_TIMELINE);
                    } else {
                        send_media_key(VK_MEDIA_PLAY_PAUSE);
                    }
                }
                MediaCmd::Next => {
                    if !using_fallback
                        && let Some(ref b) = binding
                        && let Ok(op) = b.session.TrySkipNextAsync()
                    {
                        let _ = op.join();
                        signal_dirty(&shared, DIRTY_MEDIA | DIRTY_PLAYBACK | DIRTY_TIMELINE);
                    } else if mpv_ipc_command(r#"{"command":["playlist-next"]}"#).is_some() {
                        signal_dirty(&shared, DIRTY_SESSION | DIRTY_MEDIA | DIRTY_PLAYBACK);
                    } else {
                        send_media_key(VK_MEDIA_NEXT_TRACK);
                    }
                }
                MediaCmd::Prev => {
                    if !using_fallback
                        && let Some(ref b) = binding
                        && let Ok(op) = b.session.TrySkipPreviousAsync()
                    {
                        let _ = op.join();
                        signal_dirty(&shared, DIRTY_MEDIA | DIRTY_PLAYBACK | DIRTY_TIMELINE);
                    } else if mpv_ipc_command(r#"{"command":["playlist-prev"]}"#).is_some() {
                        signal_dirty(&shared, DIRTY_SESSION | DIRTY_MEDIA | DIRTY_PLAYBACK);
                    } else {
                        send_media_key(VK_MEDIA_PREV_TRACK);
                    }
                }
                MediaCmd::Seek(secs) => {
                    if !using_fallback
                        && let Some(ref b) = binding
                    {
                        let start_ticks = b
                            .session
                            .GetTimelineProperties()
                            .and_then(|tl| tl.StartTime())
                            .map(|t| t.duration)
                            .unwrap_or(0);
                        let target_ticks =
                            start_ticks.saturating_add((secs.max(0.0) * TICKS_PER_SEC) as i64);
                        if let Ok(op) = b.session.TryChangePlaybackPositionAsync(target_ticks) {
                            let _ = op.join();
                            signal_dirty(&shared, DIRTY_TIMELINE);
                        }
                    } else {
                        let cmd_json = format!(
                            r#"{{"command":["seek",{:.2},"absolute"]}}"#,
                            secs.max(0.0)
                        );
                        if mpv_ipc_command(&cmd_json).is_some() {
                            signal_dirty(&shared, DIRTY_TIMELINE);
                        }
                    }
                }
                MediaCmd::Shutdown => break,
            }
        }

        if !enabled || dirty == 0 {
            continue;
        }

        // Short 30ms coalesce window to merge Spotify/browser event bursts into one snapshot.
        let mut combined_dirty = dirty;
        if let Ok(guard) = shared.0.lock() {
            if !guard.stop {
                if let Ok((g, _)) = shared.1.wait_timeout(guard, Duration::from_millis(30)) {
                    combined_dirty |= g.dirty.swap(0, Ordering::AcqRel);
                }
            } else {
                break;
            }
        }

        // Acquire manager lazily if absent or host restarted.
        if manager.is_none() {
            manager = acquire_manager(&shared);
            if manager.is_some() {
                retry_backoff_ms = 2000;
                combined_dirty |= DIRTY_SESSION | DIRTY_MEDIA | DIRTY_PLAYBACK | DIRTY_TIMELINE;
            } else {
                continue;
            }
        }

        let Some(ref mgr_b) = manager else {
            continue;
        };

        // Rebind session if CurrentSessionChanged / SessionsChanged fired (or no session bound yet).
        if (combined_dirty & DIRTY_SESSION) != 0 || binding.is_none() {
            let prev_app = binding
                .as_ref()
                .and_then(|b| b.session.SourceAppUserModelId().ok())
                .map(|s| s.to_string_lossy());
            if let Some(old) = binding.take() {
                old.detach();
            }
            match pick_best_session(&mgr_b.manager) {
                Ok(Some(sess)) => {
                    let next_app = sess.SourceAppUserModelId().ok().map(|s| s.to_string_lossy());
                    if next_app != prev_app || using_fallback {
                        // Reset cached metadata when switching players to avoid stale art/title.
                        last_info = MediaInfo::default();
                        last_track_key.clear();
                    }
                    using_fallback = false;
                    binding = Some(SessionBinding::attach(sess, &shared));
                    combined_dirty |= DIRTY_MEDIA | DIRTY_PLAYBACK | DIRTY_TIMELINE;
                }
                Ok(None) => {
                    if let Some(fallback) = detect_desktop_player_fallback() {
                        using_fallback = true;
                        if !same_media_snapshot(&last_info, &fallback) {
                            last_info = fallback.clone();
                            sink.emit(AppEvent::MediaUpdated(fallback));
                        }
                    } else if last_info.has_media() || last_info.status != PlaybackStatus::Closed {
                        using_fallback = false;
                        last_info = MediaInfo::default();
                        last_track_key.clear();
                        sink.emit(AppEvent::MediaUpdated(MediaInfo::default()));
                    }
                    continue;
                }
                Err(code) => {
                    if is_rpc_disconnect(code)
                        && let Some(old_mgr) = manager.take()
                    {
                        old_mgr.detach();
                    }
                    last_info = MediaInfo::default();
                    last_track_key.clear();
                    sink.emit(AppEvent::MediaUpdated(MediaInfo::default()));
                    continue;
                }
            }
        }

        let Some(ref b) = binding else {
            continue;
        };

        // Also retry metadata read if title/artist are still blank (common on freshly spawned browser tabs).
        let refresh_media = (combined_dirty & DIRTY_MEDIA) != 0
            || (last_info.title.is_empty() && last_info.artist.is_empty());
        if let Some(next_info) = read_session_snapshot(
            &b.session,
            wic.as_ref(),
            &last_info,
            refresh_media,
            &mut artwork_version,
            &mut last_track_key,
        ) {
            // If the bound SMTC session is idle/closed/paused with empty metadata while another
            // desktop player or browser audio session is actively playing, surface that instead!
            if !next_info.is_playing()
                && let Some(fallback) = detect_desktop_player_fallback()
                && fallback.is_playing()
            {
                using_fallback = true;
                if !same_media_snapshot(&last_info, &fallback) {
                    last_info = fallback.clone();
                    sink.emit(AppEvent::MediaUpdated(fallback));
                }
                continue;
            }
            using_fallback = false;
            last_info = next_info.clone();
            sink.emit(AppEvent::MediaUpdated(next_info));
        }
    }

    if let Some(old) = binding.take() {
        old.detach();
    }
    if let Some(old_mgr) = manager.take() {
        old_mgr.detach();
    }
    drop(wic);

    if ro_ok {
        unsafe { RoUninitialize() };
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn timeline_normalization_handles_live_and_bounds() {
        // Normal track: 0..200s at 45s.
        let (pos, dur) = normalize_timeline_ticks(0, 200 * 10_000_000, 45 * 10_000_000);
        assert!((pos - 45.0).abs() < 0.001);
        assert!((dur - 200.0).abs() < 0.001);

        // Non-zero start offset (HLS/browser streams).
        let (pos, dur) =
            normalize_timeline_ticks(10 * 10_000_000, 70 * 10_000_000, 25 * 10_000_000);
        assert!((pos - 15.0).abs() < 0.001);
        assert!((dur - 60.0).abs() < 0.001);

        // Position past end clamps cleanly.
        let (pos, dur) = normalize_timeline_ticks(0, 100 * 10_000_000, 150 * 10_000_000);
        assert!((pos - 100.0).abs() < 0.001);
        assert!((dur - 100.0).abs() < 0.001);

        // Live stream where end <= start.
        let (pos, dur) = normalize_timeline_ticks(0, 0, 12 * 10_000_000);
        assert!((pos - 12.0).abs() < 0.001);
        assert_eq!(dur, 0.0);
    }

    #[test]
    fn clean_app_id_maps_known_players() {
        assert_eq!(clean_app_id("Spotify.exe"), "Spotify");
        assert_eq!(clean_app_id("Chrome._crx_abc"), "Chrome");
        assert_eq!(clean_app_id("Microsoft.MSEdge"), "Edge");
        assert_eq!(clean_app_id("VideoLAN.VLC"), "VLC");
        assert_eq!(clean_app_id("mpv.exe"), "mpv");
        assert_eq!(clean_app_id("wmplayer.exe"), "Media Player");
        assert_eq!(clean_app_id("Microsoft.ZuneMusic"), "Media Player");
        assert_eq!(clean_app_id("foobar2000.exe"), "foobar2000");
        assert_eq!(clean_app_id("mpc-hc64.exe"), "MPC-HC");
        assert_eq!(clean_app_id("PotPlayerMini64.exe"), "PotPlayer");
        assert_eq!(clean_app_id("C:\\Apps\\CustomPlayer.exe"), "CustomPlayer");
        assert_eq!(clean_app_id(""), "");
    }

    #[test]
    fn same_media_snapshot_dedupes_fallback_state() {
        let a = MediaInfo {
            title: "Playing in Chrome".into(),
            app_id: "Chrome".into(),
            status: PlaybackStatus::Playing,
            position_secs: 10.0,
            duration_secs: 120.0,
            ..Default::default()
        };
        let b = MediaInfo {
            position_secs: 10.8,
            ..a.clone()
        };
        let c = MediaInfo {
            status: PlaybackStatus::Paused,
            ..a.clone()
        };
        assert!(same_media_snapshot(&a, &b));
        assert!(!same_media_snapshot(&a, &c));
        assert!(is_known_media_app("VLC"));
        assert!(is_known_media_app("mpv"));
        assert!(!is_known_media_app("CustomPlayer"));
    }

    #[test]
    fn parse_desktop_player_window_titles() {
        assert_eq!(
            parse_player_window_title("Big Buck Bunny.mkv - VLC media player"),
            Some(("VLC", "Big Buck Bunny.mkv".to_string()))
        );
        assert_eq!(
            parse_player_window_title("Episode 01.mp4 - mpv"),
            Some(("mpv", "Episode 01.mp4".to_string()))
        );
        assert_eq!(
            parse_player_window_title("Concert.flac - foobar2000"),
            Some(("foobar2000", "Concert.flac".to_string()))
        );
        assert_eq!(parse_player_window_title("Visual Studio Code"), None);
        assert_eq!(parse_player_window_title("VLC - VLC media player"), None);
    }

    #[test]
    fn choose_best_session_prefers_playing_then_current() {
        let statuses = [
            SmtcStatus::Paused,
            SmtcStatus::Playing,
            SmtcStatus::Stopped,
        ];
        // Playing session wins even if current points to a paused one.
        assert_eq!(choose_best_session_index(Some(0), &statuses), Some(1));
        // Current playing wins over another playing session.
        let both_playing = [SmtcStatus::Playing, SmtcStatus::Playing];
        assert_eq!(choose_best_session_index(Some(1), &both_playing), Some(1));
        // When nothing plays, prefer current non-closed session.
        let paused = [SmtcStatus::Paused, SmtcStatus::Stopped];
        assert_eq!(choose_best_session_index(Some(1), &paused), Some(1));
        // Closed current falls back to another non-closed session.
        let closed_cur = [SmtcStatus::Closed, SmtcStatus::Paused];
        assert_eq!(choose_best_session_index(Some(0), &closed_cur), Some(1));
        // All closed -> None.
        assert_eq!(choose_best_session_index(Some(0), &[SmtcStatus::Closed]), None);
    }

    #[test]
    fn accent_extraction_prefers_vibrant_midtones() {
        // 2x2 premultiplied BGRA: 3 dark pixels + 1 warm copper pixel (R=224, G=114, B=62).
        let px: Vec<u8> = vec![
            5, 5, 5, 255, // near-black (ignored)
            5, 5, 5, 255, // near-black (ignored)
            250, 250, 250, 255, // near-white (ignored)
            62, 114, 224, 255, // BGRA copper
        ];
        let c = extract_accent_color(&px, 2, 2).expect("accent color");
        assert!(c.r > 0.8 && c.g > 0.35 && c.g < 0.55 && c.b < 0.35);
    }
}
