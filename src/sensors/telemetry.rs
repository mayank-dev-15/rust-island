//! Adaptive low-overhead CPU, RAM, and network telemetry sampler.
//!
//! When disabled or inactive (e.g. island collapsed), the background thread parks
//! silently on a `Condvar` consuming **0.00% CPU** with zero wakeups.

use std::collections::HashMap;
use std::sync::{Arc, Condvar, Mutex};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use windows::Win32::Foundation::{FILETIME, NO_ERROR};
use windows::Win32::NetworkManagement::IpHelper::{
    FreeMibTable, GetIfTable2, IF_TYPE_SOFTWARE_LOOPBACK, IF_TYPE_TUNNEL, MIB_IF_TABLE2,
};
use windows::Win32::NetworkManagement::Ndis::IfOperStatusUp;
use windows::Win32::System::SystemInformation::{GlobalMemoryStatusEx, MEMORYSTATUSEX};
use windows::Win32::System::Threading::GetSystemTimes;

use crate::model::{AppEvent, SystemMetrics};
use crate::sensors::{EventSink, monotonic_ms};

/// Compact fixed-capacity ring buffer with zero heap allocations on push.
#[derive(Clone, Debug)]
pub struct RingBuffer<T, const N: usize> {
    items: Vec<T>,
    head: usize,
    full: bool,
}

impl<T, const N: usize> Default for RingBuffer<T, N> {
    fn default() -> Self {
        Self::new()
    }
}

impl<T, const N: usize> RingBuffer<T, N> {
    pub fn new() -> Self {
        Self {
            items: Vec::with_capacity(N),
            head: 0,
            full: false,
        }
    }

    pub fn push(&mut self, value: T) {
        if N == 0 {
            return;
        }
        if self.items.len() < N {
            self.items.push(value);
            self.head = (self.head + 1) % N;
            if self.items.len() == N {
                self.full = true;
            }
        } else {
            self.items[self.head] = value;
            self.head = (self.head + 1) % N;
            self.full = true;
        }
    }

    pub fn len(&self) -> usize {
        self.items.len()
    }

    pub fn is_empty(&self) -> bool {
        self.items.is_empty()
    }

    pub fn clear(&mut self) {
        self.items.clear();
        self.head = 0;
        self.full = false;
    }

    pub fn latest(&self) -> Option<&T> {
        if self.items.is_empty() {
            return None;
        }
        let idx = if self.head == 0 {
            self.items.len() - 1
        } else {
            self.head - 1
        };
        self.items.get(idx)
    }

    /// Returns stored elements from oldest to newest.
    pub fn iter_chronological(&self) -> impl Iterator<Item = &T> {
        let (first, second): (&[T], &[T]) = if self.full {
            (&self.items[self.head..], &self.items[..self.head])
        } else {
            (&self.items[..], &[])
        };
        first.iter().chain(second.iter())
    }
}

/// Pure CPU utilization calculator based on `GetSystemTimes` cumulative counters.
#[derive(Clone, Debug, Default)]
pub struct CpuDeltaCalc {
    prev: Option<(u64, u64, u64)>,
}

impl CpuDeltaCalc {
    pub fn reset(&mut self) {
        self.prev = None;
    }

    /// Updates with `(idle, kernel, user)` ticks. Remember on Windows `kernel` includes `idle`.
    /// Returns `None` for the initial baseline sample.
    pub fn update(&mut self, idle: u64, kernel: u64, user: u64) -> Option<f32> {
        let prev = self.prev.replace((idle, kernel, user))?;
        let d_idle = idle.saturating_sub(prev.0);
        let d_kernel = kernel.saturating_sub(prev.1);
        let d_user = user.saturating_sub(prev.2);
        let total = d_kernel.saturating_add(d_user);
        if total == 0 {
            return Some(0.0);
        }
        // `d_kernel` includes `d_idle`; clamp if counter jitter caused `d_idle > d_kernel`.
        let busy = d_kernel.saturating_sub(d_idle).saturating_add(d_user);
        Some(((busy as f64 / total as f64) * 100.0).clamp(0.0, 100.0) as f32)
    }
}

/// Normalized snapshot of one network interface for pure rate calculations.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct IfCounter {
    pub if_index: u32,
    pub if_type: u32,
    pub is_up: bool,
    pub is_hardware: bool,
    pub rx_bytes: u64,
    pub tx_bytes: u64,
}

impl IfCounter {
    #[inline]
    pub fn is_countable(&self) -> bool {
        self.is_up && self.if_type != IF_TYPE_SOFTWARE_LOOPBACK && self.if_type != IF_TYPE_TUNNEL
    }
}

/// Computes aggregate Rx/Tx KB/s while protecting against counter resets and loopback noise.
#[derive(Clone, Debug, Default)]
pub struct NetRateCalc {
    prev_counters: HashMap<u32, (u64, u64)>,
    has_baseline: bool,
}

impl NetRateCalc {
    pub fn reset(&mut self) {
        self.prev_counters.clear();
        self.has_baseline = false;
    }

    /// Returns `(rx_kbps, tx_kbps)`. Returns `(0.0, 0.0)` on the initial baseline sample.
    pub fn update(&mut self, counters: &[IfCounter], elapsed_secs: f64) -> (f32, f32) {
        // Prefer hardware NICs when present to avoid double-counting virtual switches/filters.
        let any_hw = counters
            .iter()
            .any(|c| c.is_countable() && c.is_hardware);

        let mut next_map = HashMap::with_capacity(counters.len());
        let mut delta_rx: u64 = 0;
        let mut delta_tx: u64 = 0;

        for c in counters {
            if !c.is_countable() {
                continue;
            }
            if any_hw && !c.is_hardware {
                continue;
            }
            if let Some(&(prev_rx, prev_tx)) = self.prev_counters.get(&c.if_index) {
                // Guard against counter reset / adapter bounce (counter went backwards).
                let dr = if c.rx_bytes >= prev_rx {
                    c.rx_bytes - prev_rx
                } else {
                    0
                };
                let dt = if c.tx_bytes >= prev_tx {
                    c.tx_bytes - prev_tx
                } else {
                    0
                };
                delta_rx = delta_rx.saturating_add(dr);
                delta_tx = delta_tx.saturating_add(dt);
            }
            next_map.insert(c.if_index, (c.rx_bytes, c.tx_bytes));
        }

        let had_baseline = self.has_baseline;
        self.prev_counters = next_map;
        self.has_baseline = true;

        if !had_baseline || !elapsed_secs.is_finite() || elapsed_secs <= 0.001 {
            return (0.0, 0.0);
        }

        let rx_kbps = ((delta_rx as f64 / 1024.0) / elapsed_secs).max(0.0);
        let tx_kbps = ((delta_tx as f64 / 1024.0) / elapsed_secs).max(0.0);
        (rx_kbps as f32, tx_kbps as f32)
    }
}

/// Safe memory math helper (`(used_gb, total_gb, percent)`).
pub fn calc_memory_stats(total_bytes: u64, avail_bytes: u64) -> (f32, f32, f32) {
    if total_bytes == 0 {
        return (0.0, 0.0, 0.0);
    }
    let used = total_bytes.saturating_sub(avail_bytes);
    const GIB: f64 = 1024.0 * 1024.0 * 1024.0;
    let total_gb = (total_bytes as f64 / GIB).max(0.0) as f32;
    let used_gb = (used as f64 / GIB).max(0.0) as f32;
    let percent = ((used as f64 / total_bytes as f64) * 100.0).clamp(0.0, 100.0) as f32;
    (used_gb, total_gb, percent)
}

#[inline]
fn filetime_to_u64(ft: FILETIME) -> u64 {
    ((ft.dwHighDateTime as u64) << 32) | (ft.dwLowDateTime as u64)
}

fn read_system_times() -> Option<(u64, u64, u64)> {
    let mut idle = FILETIME::default();
    let mut kernel = FILETIME::default();
    let mut user = FILETIME::default();
    // SAFETY: Valid initialized out-pointers passed to `GetSystemTimes`.
    unsafe { GetSystemTimes(Some(&mut idle), Some(&mut kernel), Some(&mut user)) }.ok()?;
    Some((
        filetime_to_u64(idle),
        filetime_to_u64(kernel),
        filetime_to_u64(user),
    ))
}

fn read_memory_stats() -> (f32, f32, f32) {
    let mut status = MEMORYSTATUSEX {
        dwLength: std::mem::size_of::<MEMORYSTATUSEX>() as u32,
        ..Default::default()
    };
    // SAFETY: `dwLength` is set to exact struct size before calling `GlobalMemoryStatusEx`.
    if unsafe { GlobalMemoryStatusEx(&mut status) }.is_ok() {
        calc_memory_stats(status.ullTotalPhys, status.ullAvailPhys)
    } else {
        (0.0, 0.0, 0.0)
    }
}

fn read_network_counters(out: &mut Vec<IfCounter>) {
    out.clear();
    let mut table_ptr: *mut MIB_IF_TABLE2 = std::ptr::null_mut();
    // SAFETY: `GetIfTable2` allocates a table freed unconditionally via `FreeMibTable`.
    let err = unsafe { GetIfTable2(&mut table_ptr) };
    if err != NO_ERROR || table_ptr.is_null() {
        return;
    }

    // SAFETY: `table_ptr` is non-null and initialized by `GetIfTable2`.
    unsafe {
        let num_entries = (*table_ptr).NumEntries as usize;
        let first_row = (*table_ptr).Table.as_ptr();
        for i in 0..num_entries {
            let row = &*first_row.add(i);
            // Bit 0 of `InterfaceAndOperStatusFlags._bitfield` is `HardwareInterface`.
            let is_hardware = (row.InterfaceAndOperStatusFlags._bitfield & 0x01) != 0;
            out.push(IfCounter {
                if_index: row.InterfaceIndex,
                if_type: row.Type,
                is_up: row.OperStatus == IfOperStatusUp,
                is_hardware,
                rx_bytes: row.InOctets,
                tx_bytes: row.OutOctets,
            });
        }
        FreeMibTable(table_ptr.cast());
    }
}

struct SharedState {
    enabled: bool,
    active: bool,
    interval_ms: u32,
    stop: bool,
    generation: u64,
    history: RingBuffer<SystemMetrics, 60>,
}

/// Adaptive telemetry sampler that parks completely when idle/disabled.
pub struct TelemetryMonitor {
    shared: Arc<(Mutex<SharedState>, Condvar)>,
    thread: Option<JoinHandle<()>>,
}

impl TelemetryMonitor {
    pub fn start(enabled: bool, interval_ms: u32, sink: EventSink) -> Self {
        let shared = Arc::new((
            Mutex::new(SharedState {
                enabled,
                active: false,
                interval_ms: interval_ms.clamp(250, 10_000),
                stop: false,
                generation: 0,
                history: RingBuffer::new(),
            }),
            Condvar::new(),
        ));

        let worker_shared = Arc::clone(&shared);
        let thread = thread::Builder::new()
            .name("ri-telemetry".into())
            .spawn(move || telemetry_worker(worker_shared, sink))
            .ok();

        Self { shared, thread }
    }

    pub fn update_config(&mut self, enabled: bool, interval_ms: u32) {
        if let Ok(mut st) = self.shared.0.lock() {
            let clamped = interval_ms.clamp(250, 10_000);
            if st.enabled != enabled || st.interval_ms != clamped {
                st.enabled = enabled;
                st.interval_ms = clamped;
                st.generation = st.generation.wrapping_add(1);
                self.shared.1.notify_all();
            }
        }
    }

    pub fn set_active(&mut self, active: bool) {
        if let Ok(mut st) = self.shared.0.lock()
            && st.active != active
        {
            st.active = active;
            st.generation = st.generation.wrapping_add(1);
            self.shared.1.notify_all();
        }
    }

    pub fn is_active(&self) -> bool {
        self.shared
            .0
            .lock()
            .map(|st| st.enabled && st.active)
            .unwrap_or(false)
    }

    /// Returns a chronological snapshot of the compact telemetry history ring buffer (max 60).
    pub fn history(&self) -> Vec<SystemMetrics> {
        self.shared
            .0
            .lock()
            .map(|st| st.history.iter_chronological().cloned().collect())
            .unwrap_or_default()
    }

    pub fn shutdown(&mut self) {
        if let Ok(mut st) = self.shared.0.lock() {
            st.stop = true;
            st.active = false;
            self.shared.1.notify_all();
        }
        if let Some(handle) = self.thread.take() {
            let _ = handle.join();
        }
    }
}

impl Drop for TelemetryMonitor {
    fn drop(&mut self) {
        self.shutdown();
    }
}

fn telemetry_worker(shared: Arc<(Mutex<SharedState>, Condvar)>, sink: EventSink) {
    let mut cpu_calc = CpuDeltaCalc::default();
    let mut net_calc = NetRateCalc::default();
    let mut if_buf = Vec::with_capacity(16);
    let mut last_sample_time: Option<Instant> = None;
    let mut was_sampling = false;

    loop {
        let interval = {
            let mut guard = match shared.0.lock() {
                Ok(g) => g,
                Err(_) => return,
            };
            while !guard.stop && !(guard.enabled && guard.active) {
                was_sampling = false;
                cpu_calc.reset();
                net_calc.reset();
                last_sample_time = None;
                guard = match shared.1.wait(guard) {
                    Ok(g) => g,
                    Err(_) => return,
                };
            }
            if guard.stop {
                return;
            }
            Duration::from_millis(guard.interval_ms as u64)
        };

        let now = Instant::now();
        if !was_sampling {
            // Prime baselines immediately on activation and take a short 120ms settle window
            // so the user sees real CPU/net numbers promptly without blocking forever.
            if let Some((i, k, u)) = read_system_times() {
                let _ = cpu_calc.update(i, k, u);
            }
            read_network_counters(&mut if_buf);
            let _ = net_calc.update(&if_buf, 0.0);
            last_sample_time = Some(now);
            was_sampling = true;

            let (ram_used_gb, ram_total_gb, ram_percent) = read_memory_stats();
            let initial = SystemMetrics {
                cpu_percent: 0.0,
                ram_used_gb,
                ram_total_gb,
                ram_percent,
                net_rx_kbps: 0.0,
                net_tx_kbps: 0.0,
                sampled_ms: monotonic_ms(),
            };
            sink.emit(AppEvent::MetricsUpdated(initial));

            if let Ok(guard) = shared.0.lock() {
                if !guard.stop && guard.enabled && guard.active {
                    let _ = shared.1.wait_timeout(guard, Duration::from_millis(180).min(interval));
                }
            }
            continue;
        }

        let elapsed_secs = last_sample_time
            .map(|t| now.saturating_duration_since(t).as_secs_f64())
            .unwrap_or(0.0);
        last_sample_time = Some(now);

        let cpu_percent = read_system_times()
            .and_then(|(i, k, u)| cpu_calc.update(i, k, u))
            .unwrap_or(0.0);
        let (ram_used_gb, ram_total_gb, ram_percent) = read_memory_stats();
        read_network_counters(&mut if_buf);
        let (net_rx_kbps, net_tx_kbps) = net_calc.update(&if_buf, elapsed_secs);

        let sample = SystemMetrics {
            cpu_percent,
            ram_used_gb,
            ram_total_gb,
            ram_percent,
            net_rx_kbps,
            net_tx_kbps,
            sampled_ms: monotonic_ms(),
        };

        let should_wait_active = if let Ok(mut guard) = shared.0.lock() {
            if guard.stop {
                return;
            }
            if guard.enabled && guard.active {
                guard.history.push(sample.clone());
                true
            } else {
                false
            }
        } else {
            return;
        };

        if should_wait_active {
            sink.emit(AppEvent::MetricsUpdated(sample));
        }

        if let Ok(guard) = shared.0.lock() {
            if !guard.stop && guard.enabled && guard.active {
                let _generation = guard.generation;
                let (guard, _) = match shared.1.wait_timeout(guard, interval) {
                    Ok(res) => res,
                    Err(_) => return,
                };
                if guard.stop {
                    return;
                }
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
    fn cpu_delta_baseline_and_normal_load() {
        let mut calc = CpuDeltaCalc::default();
        assert_eq!(calc.update(100, 200, 50), None);
        // kernel delta = 100 (includes 60 idle -> 40 busy), user delta = 100 (busy)
        // total = 200, busy = 140 -> 70.0%
        let pct = calc.update(160, 300, 150).unwrap_or(-1.0);
        assert!((pct - 70.0).abs() < 0.01);
    }

    #[test]
    fn cpu_delta_handles_zero_and_reset() {
        let mut calc = CpuDeltaCalc::default();
        let _ = calc.update(500, 1000, 500);
        assert_eq!(calc.update(500, 1000, 500), Some(0.0));
        // Underflow / reset protection: saturating_sub clamps safely to 0%.
        assert_eq!(calc.update(10, 20, 5), Some(0.0));
    }

    #[test]
    fn cpu_delta_clamps_idle_greater_than_kernel() {
        let mut calc = CpuDeltaCalc::default();
        let _ = calc.update(0, 0, 0);
        let pct = calc.update(200, 100, 50).unwrap_or(-1.0);
        // busy = 0 + 50, total = 150 -> 33.33%
        assert!((pct - 33.333).abs() < 0.1);
    }

    #[test]
    fn net_rate_filters_loopback_and_handles_reset() {
        let mut calc = NetRateCalc::default();
        let base = vec![
            IfCounter {
                if_index: 1,
                if_type: IF_TYPE_SOFTWARE_LOOPBACK,
                is_up: true,
                is_hardware: false,
                rx_bytes: 1_000_000,
                tx_bytes: 1_000_000,
            },
            IfCounter {
                if_index: 2,
                if_type: 6, // Ethernet
                is_up: true,
                is_hardware: true,
                rx_bytes: 10_240,
                tx_bytes: 5_120,
            },
            IfCounter {
                if_index: 3,
                if_type: 6,
                is_up: false,
                is_hardware: true,
                rx_bytes: 500,
                tx_bytes: 500,
            },
        ];
        assert_eq!(calc.update(&base, 1.0), (0.0, 0.0));

        // +100 KiB rx, +50 KiB tx over 2s -> (50.0, 25.0) KB/s; loopback ignored.
        let step1 = vec![
            IfCounter {
                rx_bytes: 99_000_000,
                tx_bytes: 99_000_000,
                ..base[0]
            },
            IfCounter {
                rx_bytes: 10_240 + 102_400,
                tx_bytes: 5_120 + 51_200,
                ..base[1]
            },
            base[2],
        ];
        let (rx, tx) = calc.update(&step1, 2.0);
        assert!((rx - 50.0).abs() < 0.01);
        assert!((tx - 25.0).abs() < 0.01);

        // Counter reset must yield 0 instead of huge spike.
        let reset = vec![IfCounter {
            rx_bytes: 100,
            tx_bytes: 50,
            ..base[1]
        }];
        assert_eq!(calc.update(&reset, 1.0), (0.0, 0.0));
        // Zero elapsed time must yield 0.
        assert_eq!(calc.update(&reset, 0.0), (0.0, 0.0));
    }

    #[test]
    fn memory_stats_clamping() {
        assert_eq!(calc_memory_stats(0, 0), (0.0, 0.0, 0.0));
        let (used, total, pct) = calc_memory_stats(16 * 1024 * 1024 * 1024, 4 * 1024 * 1024 * 1024);
        assert!((total - 16.0).abs() < 0.01);
        assert!((used - 12.0).abs() < 0.01);
        assert!((pct - 75.0).abs() < 0.01);
        let (u2, _, p2) = calc_memory_stats(100, 200);
        assert_eq!(u2, 0.0);
        assert_eq!(p2, 0.0);
    }

    #[test]
    fn ring_buffer_wrap_and_order() {
        let mut rb = RingBuffer::<u32, 3>::new();
        assert!(rb.is_empty());
        assert_eq!(rb.latest(), None);

        rb.push(1);
        rb.push(2);
        assert_eq!(rb.len(), 2);
        assert_eq!(rb.latest(), Some(&2));
        assert_eq!(rb.iter_chronological().copied().collect::<Vec<_>>(), vec![1, 2]);

        rb.push(3);
        rb.push(4);
        assert_eq!(rb.len(), 3);
        assert_eq!(rb.latest(), Some(&4));
        assert_eq!(rb.iter_chronological().copied().collect::<Vec<_>>(), vec![2, 3, 4]);

        rb.clear();
        assert!(rb.is_empty());
        assert_eq!(rb.latest(), None);
    }
}
