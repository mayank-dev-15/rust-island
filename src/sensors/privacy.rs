//! Lightweight microphone & camera privacy-dot monitor.
//!
//! Reads Windows `CapabilityAccessManager\ConsentStore\{microphone,webcam}`
//! (including `NonPackaged` desktop apps) for `LastUsedTimeStop == 0`.
//! Parks strictly on a `Condvar` (0.00% CPU) when disabled, and wakes cleanly
//! every ~2s when enabled with instant shutdown.

use std::sync::{Arc, Condvar, Mutex};
use std::thread::{self, JoinHandle};
use std::time::Duration;

use windows::Win32::System::Registry::{
    HKEY, HKEY_CURRENT_USER, KEY_READ, RRF_RT_REG_QWORD, RegCloseKey, RegEnumKeyExW,
    RegGetValueW, RegOpenKeyExW,
};
use windows::core::{PCWSTR, PWSTR};

use crate::model::{AppEvent, PrivacyState};
use crate::sensors::EventSink;

const MIC_STORE: &str = "SOFTWARE\\Microsoft\\Windows\\CurrentVersion\\CapabilityAccessManager\\ConsentStore\\microphone";
const CAM_STORE: &str = "SOFTWARE\\Microsoft\\Windows\\CurrentVersion\\CapabilityAccessManager\\ConsentStore\\webcam";
const POLL_INTERVAL: Duration = Duration::from_secs(2);

struct KeyGuard(HKEY);

impl Drop for KeyGuard {
    fn drop(&mut self) {
        if !self.0.is_invalid() {
            // SAFETY: Valid registry key handle owned by this guard.
            unsafe {
                let _ = RegCloseKey(self.0);
            }
        }
    }
}

fn to_wide_null(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(std::iter::once(0)).collect()
}

fn read_u64_value(key: HKEY, name: &str) -> Option<u64> {
    let name_w = to_wide_null(name);
    let mut val = 0u64;
    let mut size = std::mem::size_of::<u64>() as u32;
    // SAFETY: `val` is a valid 8-byte buffer matching `size`.
    let err = unsafe {
        RegGetValueW(
            key,
            PCWSTR::null(),
            PCWSTR(name_w.as_ptr()),
            RRF_RT_REG_QWORD,
            None,
            Some((&mut val as *mut u64).cast()),
            Some(&mut size),
        )
    };
    err.is_ok().then_some(val)
}

/// Pure helper: a ConsentStore app entry is actively recording when it has
/// started (`start > 0`) and not yet stopped (`stop == 0`).
#[inline]
pub fn is_consent_entry_active(last_used_start: u64, last_used_stop: Option<u64>) -> bool {
    last_used_start > 0 && last_used_stop == Some(0)
}

fn scan_consent_key(path: &str, recurse_nonpackaged: bool) -> bool {
    let path_w = to_wide_null(path);
    let mut root = HKEY::default();
    // SAFETY: Read-only open of HKCU ConsentStore path.
    if unsafe { RegOpenKeyExW(HKEY_CURRENT_USER, PCWSTR(path_w.as_ptr()), None, KEY_READ, &mut root) }
        .is_err()
    {
        return false;
    }
    let _guard = KeyGuard(root);

    let mut idx = 0u32;
    let mut name_buf = [0u16; 260];
    loop {
        let mut name_len = name_buf.len() as u32;
        // SAFETY: Valid open key handle and mutable UTF-16 buffer.
        let err = unsafe {
            RegEnumKeyExW(
                root,
                idx,
                Some(PWSTR(name_buf.as_mut_ptr())),
                &mut name_len,
                None,
                None,
                None,
                None,
            )
        };
        if err.is_err() {
            break;
        }
        idx += 1;

        let sub = String::from_utf16_lossy(&name_buf[..name_len as usize]);
        if sub.is_empty() {
            continue;
        }
        if recurse_nonpackaged && sub.eq_ignore_ascii_case("NonPackaged") {
            let nested = format!("{path}\\{sub}");
            if scan_consent_key(&nested, false) {
                return true;
            }
            continue;
        }

        let sub_path = format!("{path}\\{sub}");
        let sub_w = to_wide_null(&sub_path);
        let mut sub_key = HKEY::default();
        if unsafe {
            RegOpenKeyExW(HKEY_CURRENT_USER, PCWSTR(sub_w.as_ptr()), None, KEY_READ, &mut sub_key)
        }
        .is_ok()
        {
            let _sub_guard = KeyGuard(sub_key);
            let start = read_u64_value(sub_key, "LastUsedTimeStart").unwrap_or(0);
            let stop = read_u64_value(sub_key, "LastUsedTimeStop");
            if is_consent_entry_active(start, stop) {
                return true;
            }
        }
    }
    false
}

/// Checks current mic and camera activity via Windows ConsentStore.
pub fn poll_privacy_now() -> PrivacyState {
    PrivacyState {
        mic_active: scan_consent_key(MIC_STORE, true),
        camera_active: scan_consent_key(CAM_STORE, true),
    }
}

struct PrivacyShared {
    enabled: bool,
    stop: bool,
}

/// Event-friendly background privacy dot monitor (parked at 0% CPU when disabled).
pub struct PrivacyMonitor {
    shared: Arc<(Mutex<PrivacyShared>, Condvar)>,
    thread: Option<JoinHandle<()>>,
}

impl PrivacyMonitor {
    pub fn start(enabled: bool, sink: EventSink) -> Self {
        let shared = Arc::new((
            Mutex::new(PrivacyShared {
                enabled,
                stop: false,
            }),
            Condvar::new(),
        ));
        let worker_shared = Arc::clone(&shared);
        let thread = thread::Builder::new()
            .name("ri-privacy".into())
            .spawn(move || privacy_worker(worker_shared, sink))
            .ok();
        Self { shared, thread }
    }

    pub fn set_enabled(&mut self, enabled: bool) {
        if let Ok(mut st) = self.shared.0.lock()
            && st.enabled != enabled
        {
            st.enabled = enabled;
            self.shared.1.notify_all();
        }
    }

    pub fn shutdown(&mut self) {
        if let Ok(mut st) = self.shared.0.lock() {
            st.stop = true;
            self.shared.1.notify_all();
        }
        if let Some(handle) = self.thread.take() {
            let _ = handle.join();
        }
    }
}

impl Drop for PrivacyMonitor {
    fn drop(&mut self) {
        self.shutdown();
    }
}

fn privacy_worker(shared: Arc<(Mutex<PrivacyShared>, Condvar)>, sink: EventSink) {
    let mut last: Option<PrivacyState> = None;
    loop {
        let enabled = {
            let mut guard = match shared.0.lock() {
                Ok(g) => g,
                Err(_) => return,
            };
            while !guard.stop && !guard.enabled {
                if let Some(prev) = last.take()
                    && (prev.mic_active || prev.camera_active)
                {
                    sink.emit(AppEvent::PrivacyUpdated(PrivacyState::default()));
                }
                guard = match shared.1.wait(guard) {
                    Ok(g) => g,
                    Err(_) => return,
                };
            }
            if guard.stop {
                return;
            }
            guard.enabled
        };

        if enabled {
            let now = poll_privacy_now();
            let changed = last
                .as_ref()
                .map(|p| p.mic_active != now.mic_active || p.camera_active != now.camera_active)
                .unwrap_or(now.mic_active || now.camera_active);
            if changed {
                last = Some(now.clone());
                sink.emit(AppEvent::PrivacyUpdated(now));
            } else if last.is_none() {
                last = Some(now);
            }
        }

        if let Ok(guard) = shared.0.lock() {
            if !guard.stop && guard.enabled {
                let _ = shared.1.wait_timeout(guard, POLL_INTERVAL);
            }
        } else {
            return;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn consent_entry_active_only_when_started_and_unstopped() {
        assert!(is_consent_entry_active(133_500_000, Some(0)));
        assert!(!is_consent_entry_active(0, Some(0)));
        assert!(!is_consent_entry_active(133_500_000, Some(133_500_100)));
        assert!(!is_consent_entry_active(133_500_000, None));
    }
}
