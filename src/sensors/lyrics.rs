//! Zero-crate LRCLIB synced lyrics fetcher using native Windows `WinHTTP`.
//!
//! Fetches `https://lrclib.net/api/get?track_name=...&artist_name=...` **only**
//! on track change or explicit `UserCommand::FetchLyrics`, with strict 5s timeouts
//! and in-memory track caching (zero idle polling).

use std::collections::{HashMap, VecDeque};
use std::ffi::c_void;
use std::sync::{Arc, Condvar, Mutex};
use std::thread::{self, JoinHandle};

use windows::Win32::Networking::WinHttp::{
    WINHTTP_ACCESS_TYPE_DEFAULT_PROXY, WINHTTP_FLAG_SECURE, WinHttpCloseHandle, WinHttpConnect,
    WinHttpOpen, WinHttpOpenRequest, WinHttpQueryDataAvailable, WinHttpReadData,
    WinHttpReceiveResponse, WinHttpSendRequest, WinHttpSetTimeouts,
};
use windows::core::PCWSTR;

use crate::model::{AppEvent, LyricLine, LyricsState};
use crate::sensors::EventSink;

const MAX_RESPONSE_BYTES: usize = 256 * 1024;
const TIMEOUT_MS: i32 = 5000;

struct WinHttpGuard(*mut c_void);

impl Drop for WinHttpGuard {
    fn drop(&mut self) {
        if !self.0.is_null() {
            // SAFETY: Valid WinHTTP handle owned by this guard.
            unsafe {
                let _ = WinHttpCloseHandle(self.0);
            }
        }
    }
}

fn to_wide_null(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(std::iter::once(0)).collect()
}

/// Percent-encodes a UTF-8 string for URL query parameters.
pub fn url_encode_query(input: &str) -> String {
    let mut out = String::with_capacity(input.len() + 8);
    for b in input.bytes() {
        match b {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => {
                out.push(b as char);
            }
            b' ' => out.push_str("%20"),
            _ => out.push_str(&format!("%{b:02X}")),
        }
    }
    out
}

/// Extracts a JSON string field value (handling escapes like `\n`, `\"`, `\uXXXX`)
/// without requiring `serde_json`.
pub fn extract_json_string_field(json: &str, field: &str) -> Option<String> {
    let needle = format!("\"{field}\"");
    let start_key = json.find(&needle)?;
    let after_key = json[start_key + needle.len()..].trim_start();
    let after_colon = after_key.strip_prefix(':')?.trim_start();
    if after_colon.starts_with("null") {
        return None;
    }
    let mut chars = after_colon.chars();
    if chars.next()? != '"' {
        return None;
    }
    let mut out = String::new();
    while let Some(ch) = chars.next() {
        match ch {
            '"' => return Some(out),
            '\\' => match chars.next()? {
                'n' => out.push('\n'),
                'r' => out.push('\r'),
                't' => out.push('\t'),
                '"' => out.push('"'),
                '\\' => out.push('\\'),
                '/' => out.push('/'),
                'u' => {
                    let mut hex = String::with_capacity(4);
                    for _ in 0..4 {
                        hex.push(chars.next()?);
                    }
                    if let Ok(code) = u32::from_str_radix(&hex, 16)
                        && let Some(decoded) = char::from_u32(code)
                    {
                        out.push(decoded);
                    }
                }
                other => out.push(other),
            },
            other => out.push(other),
        }
    }
    None
}

/// Parses standard LRC format (`[mm:ss.xx] lyric line`, supporting multi-tag lines).
pub fn parse_lrc(lrc: &str) -> Vec<LyricLine> {
    let mut lines = Vec::new();
    for raw in lrc.lines() {
        let mut rest = raw.trim();
        let mut timestamps = Vec::new();

        while let Some(after_open) = rest.strip_prefix('[') {
            let Some(close_idx) = after_open.find(']') else {
                break;
            };
            let tag = &after_open[..close_idx];
            if let Some(ms) = parse_lrc_timestamp_ms(tag) {
                timestamps.push(ms);
                rest = after_open[close_idx + 1..].trim();
            } else {
                // Metadata tag like [ar:Artist] or [ti:Title] -> skip line.
                timestamps.clear();
                break;
            }
        }

        if timestamps.is_empty() {
            continue;
        }
        let text = rest.trim().to_string();
        if text.is_empty() {
            continue;
        }
        for time_ms in timestamps {
            lines.push(LyricLine {
                time_ms,
                text: text.clone(),
            });
        }
    }
    lines.sort_by_key(|l| l.time_ms);
    lines
}

fn parse_lrc_timestamp_ms(tag: &str) -> Option<u64> {
    let (min_s, sec_part) = tag.split_once(':')?;
    let mins: u64 = min_s.trim().parse().ok()?;
    let (sec_s, frac_s) = match sec_part.split_once(['.', ':']) {
        Some((s, f)) => (s, Some(f)),
        None => (sec_part, None),
    };
    let secs: u64 = sec_s.trim().parse().ok()?;
    let frac_ms: u64 = match frac_s {
        Some(f) => {
            let digits: String = f.chars().take(3).filter(|c| c.is_ascii_digit()).collect();
            match digits.len() {
                0 => 0,
                1 => digits.parse::<u64>().ok()? * 100,
                2 => digits.parse::<u64>().ok()? * 10,
                _ => digits.parse::<u64>().ok()?,
            }
        }
        None => 0,
    };
    Some(mins.saturating_mul(60_000).saturating_add(secs.saturating_mul(1000)).saturating_add(frac_ms))
}

fn winhttp_get_https(host: &str, path: &str) -> Option<String> {
    let agent_w = to_wide_null("rust-island/0.1");
    let host_w = to_wide_null(host);
    let verb_w = to_wide_null("GET");
    let path_w = to_wide_null(path);

    // SAFETY: Standard WinHTTP synchronous HTTPS request with bounded 5s timeouts.
    unsafe {
        let session_raw = WinHttpOpen(
            PCWSTR(agent_w.as_ptr()),
            WINHTTP_ACCESS_TYPE_DEFAULT_PROXY,
            PCWSTR::null(),
            PCWSTR::null(),
            0,
        );
        if session_raw.is_null() {
            return None;
        }
        let _session = WinHttpGuard(session_raw);
        let _ = WinHttpSetTimeouts(session_raw, TIMEOUT_MS, TIMEOUT_MS, TIMEOUT_MS, TIMEOUT_MS);

        let connect_raw = WinHttpConnect(session_raw, PCWSTR(host_w.as_ptr()), 443, 0);
        if connect_raw.is_null() {
            return None;
        }
        let _connect = WinHttpGuard(connect_raw);

        let request_raw = WinHttpOpenRequest(
            connect_raw,
            PCWSTR(verb_w.as_ptr()),
            PCWSTR(path_w.as_ptr()),
            PCWSTR::null(),
            PCWSTR::null(),
            std::ptr::null(),
            WINHTTP_FLAG_SECURE,
        );
        if request_raw.is_null() {
            return None;
        }
        let _request = WinHttpGuard(request_raw);

        WinHttpSendRequest(request_raw, None, None, 0, 0, 0).ok()?;
        WinHttpReceiveResponse(request_raw, std::ptr::null_mut()).ok()?;

        let mut body = Vec::with_capacity(4096);
        loop {
            let mut avail = 0u32;
            if WinHttpQueryDataAvailable(request_raw, &mut avail).is_err() || avail == 0 {
                break;
            }
            let remaining = MAX_RESPONSE_BYTES.saturating_sub(body.len());
            if remaining == 0 {
                break;
            }
            let to_read = (avail as usize).min(remaining) as u32;
            let mut chunk = vec![0u8; to_read as usize];
            let mut read = 0u32;
            if WinHttpReadData(
                request_raw,
                chunk.as_mut_ptr().cast(),
                to_read,
                &mut read,
            )
            .is_err()
                || read == 0
            {
                break;
            }
            body.extend_from_slice(&chunk[..read as usize]);
        }

        if body.is_empty() {
            None
        } else {
            String::from_utf8(body).ok()
        }
    }
}

#[derive(Clone, Debug)]
struct LyricsRequest {
    title: String,
    artist: String,
    album: String,
    duration_secs: f64,
    track_key: String,
}

struct LyricsShared {
    enabled: bool,
    stop: bool,
    queue: VecDeque<LyricsRequest>,
}

/// Off-thread LRCLIB lyrics fetcher parked at 0% CPU until a track request arrives.
pub struct LyricsMonitor {
    shared: Arc<(Mutex<LyricsShared>, Condvar)>,
    thread: Option<JoinHandle<()>>,
}

impl LyricsMonitor {
    pub fn start(enabled: bool, sink: EventSink) -> Self {
        let shared = Arc::new((
            Mutex::new(LyricsShared {
                enabled,
                stop: false,
                queue: VecDeque::new(),
            }),
            Condvar::new(),
        ));
        let worker_shared = Arc::clone(&shared);
        let thread = thread::Builder::new()
            .name("ri-lyrics".into())
            .spawn(move || lyrics_worker(worker_shared, sink))
            .ok();
        Self { shared, thread }
    }

    pub fn set_enabled(&mut self, enabled: bool) {
        if let Ok(mut st) = self.shared.0.lock() {
            st.enabled = enabled;
            if !enabled {
                st.queue.clear();
            }
            self.shared.1.notify_all();
        }
    }

    pub fn request(&self, title: String, artist: String, album: String, duration_secs: f64) {
        let title_t = title.trim();
        let artist_t = artist.trim();
        if title_t.is_empty() {
            return;
        }
        let track_key = format!("{title_t}|{artist_t}");
        if let Ok(mut st) = self.shared.0.lock() {
            if !st.enabled || st.stop {
                return;
            }
            st.queue.clear();
            st.queue.push_back(LyricsRequest {
                title: title_t.to_string(),
                artist: artist_t.to_string(),
                album: album.trim().to_string(),
                duration_secs,
                track_key,
            });
            self.shared.1.notify_all();
        }
    }

    pub fn shutdown(&mut self) {
        if let Ok(mut st) = self.shared.0.lock() {
            st.stop = true;
            st.queue.clear();
            self.shared.1.notify_all();
        }
        if let Some(handle) = self.thread.take() {
            let _ = handle.join();
        }
    }
}

impl Drop for LyricsMonitor {
    fn drop(&mut self) {
        self.shutdown();
    }
}

fn lyrics_worker(shared: Arc<(Mutex<LyricsShared>, Condvar)>, sink: EventSink) {
    let mut cache: HashMap<String, Vec<LyricLine>> = HashMap::new();

    loop {
        let req = {
            let mut guard = match shared.0.lock() {
                Ok(g) => g,
                Err(_) => return,
            };
            while !guard.stop && guard.queue.is_empty() {
                guard = match shared.1.wait(guard) {
                    Ok(g) => g,
                    Err(_) => return,
                };
            }
            if guard.stop {
                return;
            }
            guard.queue.pop_front()
        };

        let Some(req) = req else {
            continue;
        };

        if let Some(cached) = cache.get(&req.track_key) {
            sink.emit(AppEvent::LyricsUpdated(LyricsState {
                track_key: req.track_key,
                lines: cached.clone(),
                active_index: None,
                loading: false,
            }));
            continue;
        }

        sink.emit(AppEvent::LyricsUpdated(LyricsState {
            track_key: req.track_key.clone(),
            lines: Vec::new(),
            active_index: None,
            loading: true,
        }));

        let mut path = format!(
            "/api/get?track_name={}&artist_name={}",
            url_encode_query(&req.title),
            url_encode_query(&req.artist)
        );
        if !req.album.is_empty() {
            path.push_str(&format!("&album_name={}", url_encode_query(&req.album)));
        }
        if req.duration_secs.is_finite() && req.duration_secs > 1.0 {
            path.push_str(&format!("&duration={}", req.duration_secs.round() as u32));
        }

        let lines = winhttp_get_https("lrclib.net", &path)
            .and_then(|json| extract_json_string_field(&json, "syncedLyrics"))
            .map(|lrc| parse_lrc(&lrc))
            .unwrap_or_default();

        if cache.len() >= 32 {
            cache.clear();
        }
        cache.insert(req.track_key.clone(), lines.clone());

        sink.emit(AppEvent::LyricsUpdated(LyricsState {
            track_key: req.track_key,
            lines,
            active_index: None,
            loading: false,
        }));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parse_lrc_supports_centis_millis_and_multitag() {
        let sample = "\
[ti:Test Song]
[ar:Artist]
[00:12.34]First line
[00:20.500][01:02.5]Chorus line
[00:05.00]Intro
";
        let lines = parse_lrc(sample);
        assert_eq!(lines.len(), 4);
        assert_eq!(lines[0].time_ms, 5_000);
        assert_eq!(lines[0].text, "Intro");
        assert_eq!(lines[1].time_ms, 12_340);
        assert_eq!(lines[2].time_ms, 20_500);
        assert_eq!(lines[3].time_ms, 62_500);
        assert_eq!(lines[3].text, "Chorus line");
    }

    #[test]
    fn extract_json_string_decodes_escapes_and_null() {
        let json = r#"{"id":1,"syncedLyrics":"[00:01.00] Hello\n[00:02.00] \"World\"","plainLyrics":null}"#;
        assert_eq!(
            extract_json_string_field(json, "syncedLyrics"),
            Some("[00:01.00] Hello\n[00:02.00] \"World\"".to_string())
        );
        assert_eq!(extract_json_string_field(json, "plainLyrics"), None);
    }

    #[test]
    fn url_encode_handles_spaces_and_unicode() {
        assert_eq!(url_encode_query("A & B"), "A%20%26%20B");
        assert_eq!(url_encode_query("simple-1.0"), "simple-1.0");
    }
}
