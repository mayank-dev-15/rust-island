//! Event-driven power & battery sensor using `GetSystemPowerStatus`.
//!
//! Desktop PCs with no battery report `has_battery = false`, `on_battery = false`,
//! `charging = false`, `percent = None`, and `seconds_remaining = None`.

use std::sync::Mutex;

use windows::Win32::System::Power::{GetSystemPowerStatus, SYSTEM_POWER_STATUS};

use crate::model::{AppEvent, PowerState};
use crate::sensors::EventSink;

/// `WM_POWERBROADCAST` event constants (from `winuser.h`).
pub const PBT_APMRESUMEAUTOMATIC: usize = 0x0012;
pub const PBT_APMRESUMESUSPEND: usize = 0x0007;
pub const PBT_APMPOWERSTATUSCHANGE: usize = 0x000A;

/// Parsed power status including desktop no-battery distinction.
#[derive(Clone, Debug)]
pub struct ParsedPowerStatus {
    pub has_battery: bool,
    pub state: PowerState,
}

/// Pure parser for Win32 `SYSTEM_POWER_STATUS` fields (unit-testable without Win32).
pub fn parse_power_status(
    ac_line_status: u8,
    battery_flag: u8,
    battery_life_percent: u8,
    system_status_flag: u8,
    battery_life_time: u32,
) -> ParsedPowerStatus {
    // 128 = no system battery, 255 = unknown status.
    let no_battery_flag = battery_flag == 128 || (battery_flag != 255 && (battery_flag & 128) != 0);
    let unknown_flag = battery_flag == 255;
    let has_valid_percent = battery_life_percent <= 100;
    let has_battery = !no_battery_flag && (!unknown_flag || has_valid_percent);

    let on_ac = ac_line_status == 1;
    let on_battery = has_battery && ac_line_status == 0;
    let charging = has_battery
        && ((battery_flag != 255 && (battery_flag & 8) != 0)
            || (on_ac && has_valid_percent && battery_life_percent < 100));

    let percent = if has_battery && has_valid_percent {
        Some(battery_life_percent.min(100))
    } else {
        None
    };

    let battery_saver = (system_status_flag & 1) != 0;

    let seconds_remaining = if has_battery && on_battery && battery_life_time != u32::MAX {
        Some(battery_life_time)
    } else {
        None
    };

    ParsedPowerStatus {
        has_battery,
        state: PowerState {
            on_battery,
            charging,
            percent,
            battery_saver,
            seconds_remaining,
        },
    }
}

/// Reads the current system power status synchronously (microsecond kernel call).
pub fn read_power_status() -> ParsedPowerStatus {
    let mut sps = SYSTEM_POWER_STATUS::default();
    // SAFETY: `sps` is a valid initialized out-pointer to `SYSTEM_POWER_STATUS`.
    let ok = unsafe { GetSystemPowerStatus(&mut sps) }.is_ok();
    if !ok {
        return ParsedPowerStatus {
            has_battery: false,
            state: PowerState::default(),
        };
    }
    parse_power_status(
        sps.ACLineStatus,
        sps.BatteryFlag,
        sps.BatteryLifePercent,
        sps.SystemStatusFlag,
        sps.BatteryLifeTime,
    )
}

#[inline]
fn power_states_equal(a: &PowerState, b: &PowerState) -> bool {
    a.on_battery == b.on_battery
        && a.charging == b.charging
        && a.percent == b.percent
        && a.battery_saver == b.battery_saver
        && a.seconds_remaining == b.seconds_remaining
}

/// Manages cached power state and deduplicated event emission.
pub struct PowerMonitor {
    sink: EventSink,
    enabled: bool,
    last: Mutex<Option<PowerState>>,
    has_battery: bool,
}

impl PowerMonitor {
    pub fn new(enabled: bool, sink: EventSink) -> Self {
        let parsed = read_power_status();
        let initial = parsed.state;
        Self {
            sink,
            enabled,
            last: Mutex::new(Some(initial)),
            has_battery: parsed.has_battery,
        }
    }

    pub fn set_enabled(&mut self, enabled: bool) {
        self.enabled = enabled;
        if enabled {
            self.refresh_and_emit(true);
        }
    }

    pub fn has_battery(&self) -> bool {
        self.has_battery
    }

    /// Reads current power status without emitting an event.
    pub fn poll_now(&self) -> PowerState {
        read_power_status().state
    }

    /// Refreshes power state and emits `AppEvent::PowerUpdated` when changed (or forced).
    pub fn refresh_and_emit(&mut self, force: bool) {
        if !self.enabled {
            return;
        }
        let parsed = read_power_status();
        self.has_battery = parsed.has_battery;
        let should_emit = match self.last.lock() {
            Ok(mut guard) => {
                let changed = guard
                    .as_ref()
                    .map(|prev| !power_states_equal(prev, &parsed.state))
                    .unwrap_or(true);
                if changed || force {
                    *guard = Some(parsed.state.clone());
                    true
                } else {
                    false
                }
            }
            Err(_) => false,
        };
        if should_emit {
            self.sink.emit(AppEvent::PowerUpdated(parsed.state));
        }
    }

    /// Handles `WM_POWERBROADCAST` notifications from the host window.
    pub fn on_power_broadcast(&mut self, wparam: usize) {
        if !self.enabled {
            return;
        }
        match wparam {
            PBT_APMPOWERSTATUSCHANGE | PBT_APMRESUMEAUTOMATIC | PBT_APMRESUMESUSPEND => {
                self.refresh_and_emit(false);
            }
            _ => {}
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn desktop_no_battery_is_handled_gracefully() {
        let p = parse_power_status(1, 128, 255, 0, u32::MAX);
        assert!(!p.has_battery);
        assert!(!p.state.on_battery);
        assert!(!p.state.charging);
        assert_eq!(p.state.percent, None);
        assert_eq!(p.state.seconds_remaining, None);
        assert!(!p.state.battery_saver);
    }

    #[test]
    fn laptop_discharging_with_saver() {
        let p = parse_power_status(0, 2, 42, 1, 5400);
        assert!(p.has_battery);
        assert!(p.state.on_battery);
        assert!(!p.state.charging);
        assert_eq!(p.state.percent, Some(42));
        assert!(p.state.battery_saver);
        assert_eq!(p.state.seconds_remaining, Some(5400));
    }

    #[test]
    fn laptop_charging_on_ac() {
        let p = parse_power_status(1, 8, 76, 0, u32::MAX);
        assert!(p.has_battery);
        assert!(!p.state.on_battery);
        assert!(p.state.charging);
        assert_eq!(p.state.percent, Some(76));
        assert_eq!(p.state.seconds_remaining, None);
    }

    #[test]
    fn unknown_percent_clamped_safely() {
        let p = parse_power_status(1, 0, 150, 0, 100);
        assert!(p.has_battery);
        assert_eq!(p.state.percent, None);
        assert_eq!(p.state.seconds_remaining, None);
    }

    #[test]
    fn full_battery_on_ac_not_charging() {
        let p = parse_power_status(1, 1, 100, 0, u32::MAX);
        assert!(p.has_battery);
        assert!(!p.state.on_battery);
        assert!(!p.state.charging);
        assert_eq!(p.state.percent, Some(100));
    }
}
