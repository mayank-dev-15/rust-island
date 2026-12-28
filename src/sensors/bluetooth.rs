//! Best-effort Bluetooth connected headset / audio device battery monitor.
//!
//! Uses `BluetoothFindFirstDevice` / `BluetoothFindNextDevice` with
//! `fIssueInquiry = false` (instant cached OS query, zero radio scan power drain).
//! Sleeps silently on a `Condvar` when disabled or between sparse 30s refreshes.

use std::sync::{Arc, Condvar, Mutex};
use std::thread::{self, JoinHandle};
use std::time::Duration;

use windows::Win32::Devices::Bluetooth::{
    BLUETOOTH_DEVICE_INFO, BLUETOOTH_DEVICE_SEARCH_PARAMS, BluetoothFindDeviceClose,
    BluetoothFindFirstDevice, BluetoothFindNextDevice,
};

use crate::model::{AppEvent, BluetoothDeviceInfo};
use crate::sensors::EventSink;

const BT_REFRESH_INTERVAL: Duration = Duration::from_secs(30);

/// Bluetooth Major Device Class for Audio/Video (`0x0400` in bits 8..12).
#[inline]
pub fn is_bluetooth_audio_class(class_of_device: u32) -> bool {
    let major = (class_of_device >> 8) & 0x1F;
    // Major class 4 = Audio/Video (headsets, headphones, speakers, earbuds).
    major == 4
}

fn utf16_array_to_string(buf: &[u16]) -> String {
    let end = buf.iter().position(|&c| c == 0).unwrap_or(buf.len());
    String::from_utf16_lossy(&buf[..end]).trim().to_string()
}

/// Enumerates paired/connected Bluetooth devices without issuing a radio inquiry scan.
pub fn enumerate_bluetooth_devices() -> Vec<BluetoothDeviceInfo> {
    let params = BLUETOOTH_DEVICE_SEARCH_PARAMS {
        dwSize: std::mem::size_of::<BLUETOOTH_DEVICE_SEARCH_PARAMS>() as u32,
        fReturnAuthenticated: true.into(),
        fReturnRemembered: true.into(),
        fReturnUnknown: false.into(),
        fReturnConnected: true.into(),
        fIssueInquiry: false.into(),
        cTimeoutMultiplier: 0,
        hRadio: windows::Win32::Foundation::HANDLE::default(),
    };
    let mut info = BLUETOOTH_DEVICE_INFO {
        dwSize: std::mem::size_of::<BLUETOOTH_DEVICE_INFO>() as u32,
        ..Default::default()
    };

    let mut out = Vec::new();
    // SAFETY: `dwSize` initialized on both structs; `hfind` closed unconditionally if valid.
    let Ok(hfind) = (unsafe { BluetoothFindFirstDevice(&params, &mut info) }) else {
        return out;
    };

    loop {
        let name = utf16_array_to_string(&info.szName);
        let connected = info.fConnected.as_bool();
        if connected && !name.is_empty() && is_bluetooth_audio_class(info.ulClassofDevice) {
            out.push(BluetoothDeviceInfo {
                name,
                // Battery percentage requires PnP device property store (`DEVPKEY_Bluetooth_Battery`);
                // report `None` cleanly when unavailable rather than fabricating a number.
                battery_percent: None,
                connected: true,
            });
        }
        info.dwSize = std::mem::size_of::<BLUETOOTH_DEVICE_INFO>() as u32;
        if unsafe { BluetoothFindNextDevice(hfind, &mut info) }.is_err() {
            break;
        }
    }

    // SAFETY: Valid handle returned by `BluetoothFindFirstDevice`.
    unsafe {
        let _ = BluetoothFindDeviceClose(hfind);
    }
    out
}

fn device_lists_equal(a: &[BluetoothDeviceInfo], b: &[BluetoothDeviceInfo]) -> bool {
    a.len() == b.len()
        && a.iter().zip(b.iter()).all(|(x, y)| {
            x.name == y.name
                && x.connected == y.connected
                && x.battery_percent == y.battery_percent
        })
}

struct BtShared {
    enabled: bool,
    stop: bool,
}

/// Sparse background monitor for connected Bluetooth audio headsets.
pub struct BluetoothMonitor {
    shared: Arc<(Mutex<BtShared>, Condvar)>,
    thread: Option<JoinHandle<()>>,
}

impl BluetoothMonitor {
    pub fn start(enabled: bool, sink: EventSink) -> Self {
        let shared = Arc::new((
            Mutex::new(BtShared {
                enabled,
                stop: false,
            }),
            Condvar::new(),
        ));
        let worker_shared = Arc::clone(&shared);
        let thread = thread::Builder::new()
            .name("ri-bluetooth".into())
            .spawn(move || bt_worker(worker_shared, sink))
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

impl Drop for BluetoothMonitor {
    fn drop(&mut self) {
        self.shutdown();
    }
}

fn bt_worker(shared: Arc<(Mutex<BtShared>, Condvar)>, sink: EventSink) {
    let mut last: Vec<BluetoothDeviceInfo> = Vec::new();
    loop {
        let enabled = {
            let mut guard = match shared.0.lock() {
                Ok(g) => g,
                Err(_) => return,
            };
            while !guard.stop && !guard.enabled {
                if !last.is_empty() {
                    last.clear();
                    sink.emit(AppEvent::BluetoothUpdated(Vec::new()));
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
            let list = enumerate_bluetooth_devices();
            if !device_lists_equal(&last, &list) {
                last = list.clone();
                sink.emit(AppEvent::BluetoothUpdated(list));
            }
        }

        if let Ok(guard) = shared.0.lock() {
            if !guard.stop && guard.enabled {
                let _ = shared.1.wait_timeout(guard, BT_REFRESH_INTERVAL);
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
    fn bluetooth_audio_class_detection() {
        // Major class 4 (Audio/Video), e.g., headset 0x240404.
        assert!(is_bluetooth_audio_class(0x240404));
        // Major class 2 (Phone), 0x5A020C.
        assert!(!is_bluetooth_audio_class(0x5A020C));
        // Major class 5 (Peripheral/Mouse), 0x002580.
        assert!(!is_bluetooth_audio_class(0x002580));
    }
}
