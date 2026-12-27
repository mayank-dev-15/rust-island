//! Safe optional DDC/CI monitor brightness helper (`dxva2.dll`).
//!
//! Many desktop monitors and laptops without DDC/CI support will cleanly return
//! `Err(BrightnessError::Unsupported)` without blocking or panicking.

use std::ffi::c_void;

use windows::Win32::Foundation::HWND;
use windows::Win32::Graphics::Gdi::{HMONITOR, MONITOR_DEFAULTTOPRIMARY, MonitorFromWindow};

const PHYSICAL_MONITOR_DESCRIPTION_SIZE: usize = 128;

#[repr(C)]
#[derive(Clone, Copy)]
struct PhysicalMonitor {
    h_physical_monitor: *mut c_void,
    sz_physical_monitor_description: [u16; PHYSICAL_MONITOR_DESCRIPTION_SIZE],
}

impl Default for PhysicalMonitor {
    fn default() -> Self {
        Self {
            h_physical_monitor: std::ptr::null_mut(),
            sz_physical_monitor_description: [0; PHYSICAL_MONITOR_DESCRIPTION_SIZE],
        }
    }
}

#[link(name = "dxva2")]
unsafe extern "system" {
    fn GetNumberOfPhysicalMonitorsFromHMONITOR(
        hmonitor: HMONITOR,
        pdw_number_of_physical_monitors: *mut u32,
    ) -> i32;
    fn GetPhysicalMonitorsFromHMONITOR(
        hmonitor: HMONITOR,
        dw_physical_monitor_array_size: u32,
        p_physical_monitor_array: *mut PhysicalMonitor,
    ) -> i32;
    fn DestroyPhysicalMonitors(
        dw_physical_monitor_array_size: u32,
        p_physical_monitor_array: *const PhysicalMonitor,
    ) -> i32;
    fn GetMonitorBrightness(
        hmonitor: *mut c_void,
        pdw_minimum_brightness: *mut u32,
        pdw_current_brightness: *mut u32,
        pdw_maximum_brightness: *mut u32,
    ) -> i32;
    fn SetMonitorBrightness(hmonitor: *mut c_void, dw_new_brightness: u32) -> i32;
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum BrightnessError {
    Unsupported,
    Failed,
}

/// Converts a raw DDC/CI range value into a `0..=100` percentage.
pub fn normalize_brightness(min: u32, current: u32, max: u32) -> u8 {
    if max <= min {
        return 0;
    }
    let clamped = current.clamp(min, max);
    (((clamped - min) as f64 / (max - min) as f64) * 100.0)
        .round()
        .clamp(0.0, 100.0) as u8
}

/// Converts a `0..=100` percentage into a raw DDC/CI range value.
pub fn denormalize_brightness(min: u32, percent: u8, max: u32) -> u32 {
    if max <= min {
        return min;
    }
    let p = (percent.min(100) as f64) / 100.0;
    (min as f64 + p * (max - min) as f64).round() as u32
}

fn with_primary_physical_monitor<T, F>(f: F) -> Result<T, BrightnessError>
where
    F: FnOnce(*mut c_void) -> Result<T, BrightnessError>,
{
    // SAFETY: Null HWND with `MONITOR_DEFAULTTOPRIMARY` returns the primary HMONITOR.
    let hmon = unsafe { MonitorFromWindow(HWND::default(), MONITOR_DEFAULTTOPRIMARY) };
    if hmon.0.is_null() {
        return Err(BrightnessError::Unsupported);
    }

    let mut count = 0u32;
    // SAFETY: Valid `hmon` and output pointer.
    let ok = unsafe { GetNumberOfPhysicalMonitorsFromHMONITOR(hmon, &mut count) };
    if ok == 0 || count == 0 {
        return Err(BrightnessError::Unsupported);
    }

    let mut monitors = vec![PhysicalMonitor::default(); count as usize];
    // SAFETY: `monitors` has room for `count` entries.
    let ok = unsafe { GetPhysicalMonitorsFromHMONITOR(hmon, count, monitors.as_mut_ptr()) };
    if ok == 0 {
        return Err(BrightnessError::Unsupported);
    }

    let result = f(monitors[0].h_physical_monitor);
    // SAFETY: Always destroy physical monitor handles returned by `GetPhysicalMonitorsFromHMONITOR`.
    unsafe {
        let _ = DestroyPhysicalMonitors(count, monitors.as_ptr());
    }
    result
}

/// Reads primary monitor brightness (`0..=100`) if DDC/CI is supported.
#[allow(dead_code)]
pub fn get_brightness_percent() -> Result<u8, BrightnessError> {
    with_primary_physical_monitor(|hphys| {
        let (mut min, mut cur, mut max) = (0u32, 0u32, 0u32);
        // SAFETY: Valid physical monitor handle and output pointers.
        let ok = unsafe { GetMonitorBrightness(hphys, &mut min, &mut cur, &mut max) };
        if ok == 0 || max <= min {
            Err(BrightnessError::Unsupported)
        } else {
            Ok(normalize_brightness(min, cur, max))
        }
    })
}

/// Sets primary monitor brightness (`0..=100`) if DDC/CI is supported.
#[allow(dead_code)]
pub fn set_brightness_percent(percent: u8) -> Result<(), BrightnessError> {
    with_primary_physical_monitor(|hphys| {
        let (mut min, mut cur, mut max) = (0u32, 0u32, 0u32);
        // SAFETY: Query min/max range first.
        let ok = unsafe { GetMonitorBrightness(hphys, &mut min, &mut cur, &mut max) };
        if ok == 0 || max <= min {
            return Err(BrightnessError::Unsupported);
        }
        let target = denormalize_brightness(min, percent, max);
        // SAFETY: `target` is clamped inside `[min, max]`.
        if unsafe { SetMonitorBrightness(hphys, target) } == 0 {
            Err(BrightnessError::Failed)
        } else {
            Ok(())
        }
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn brightness_scaling_edges() {
        assert_eq!(normalize_brightness(0, 50, 100), 50);
        assert_eq!(normalize_brightness(10, 55, 100), 50);
        assert_eq!(normalize_brightness(20, 10, 100), 0);
        assert_eq!(normalize_brightness(20, 200, 100), 100);
        assert_eq!(normalize_brightness(50, 50, 50), 0);
        assert_eq!(denormalize_brightness(10, 50, 110), 60);
        assert_eq!(denormalize_brightness(10, 250, 110), 110);
    }
}
