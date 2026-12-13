//! CPU / RAM / GPU usage of the current device.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

#[cfg(windows)]
use windows_sys::Win32::System::Performance::{
    PdhAddEnglishCounterW, PdhCloseQuery, PdhCollectQueryData, PdhGetFormattedCounterArrayW,
    PdhOpenQueryW, PDH_FMT_COUNTERVALUE_ITEM_W, PDH_FMT_DOUBLE, PDH_HCOUNTER, PDH_HQUERY,
    PDH_MORE_DATA,
};

/// Load of this device, in percent 0..=100 (None = not available here).
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct Usage {
    pub cpu: Option<f32>,
    pub ram: Option<f32>,
    pub gpu: Option<f32>,
    pub ram_used_mb: u64,
    pub ram_total_mb: u64,
}

/// Clamp a ratio expressed in percent into the documented 0..=100 range.
fn percent(value: f64) -> Option<f32> {
    if !value.is_finite() {
        return None;
    }
    Some((value as f32).clamp(0.0, 100.0))
}

/// GPU load from Windows "GPU Engine" counter instances: (instance name, utilization %).
/// Instance names look like "pid_1234_luid_0x00000000_0x0000C9D6_phys_0_eng_3_engtype_3D".
/// Sum the values of all processes per engine (key = the part from "luid_" to the end, i.e. the
/// name without the "pid_NNNN_" prefix), then take the busiest engine (max of the sums), clamped to
/// 0..=100. Empty input → None. (This is how Task Manager computes the GPU %.)
pub fn gpu_from_instances(items: &[(String, f64)]) -> Option<f32> {
    use std::collections::HashMap;

    let mut by_engine: HashMap<&str, f64> = HashMap::new();
    for (name, value) in items {
        if !value.is_finite() {
            continue;
        }
        let key = match name.find("luid_") {
            Some(index) => &name[index..],
            None => name.as_str(),
        };
        *by_engine.entry(key).or_insert(0.0) += *value;
    }
    // An empty map folds to -inf, which `percent` maps to None.
    let busiest = by_engine.into_values().fold(f64::NEG_INFINITY, f64::max);
    percent(busiest)
}

/// One CPU time snapshot. On Windows: idle, kernel, user (100 ns ticks, kernel includes idle).
/// Elsewhere: user, nice, system, idle, iowait, irq, softirq, steal (from /proc/stat).
#[cfg(windows)]
type CpuSnapshot = [u64; 3];
#[cfg(not(windows))]
type CpuSnapshot = [u64; 7];

/// Turn two snapshots into a CPU load percentage, kernel already including idle time.
fn cpu_percent(previous: &CpuSnapshot, current: &CpuSnapshot) -> Option<f32> {
    #[cfg(windows)]
    let (total, idle) = {
        let idle = current[0].saturating_sub(previous[0]);
        let kernel = current[1].saturating_sub(previous[1]);
        let user = current[2].saturating_sub(previous[2]);
        (kernel.saturating_add(user), idle)
    };
    #[cfg(not(windows))]
    let (total, idle) = {
        let delta: CpuSnapshot = std::array::from_fn(|i| current[i].saturating_sub(previous[i]));
        let total: u64 = delta.iter().sum();
        (total, delta[3].saturating_add(delta[4])) // idle + iowait
    };

    if total == 0 {
        return None;
    }
    let busy = total.saturating_sub(idle.min(total));
    percent(busy as f64 * 100.0 / total as f64)
}

#[cfg(windows)]
fn cpu_snapshot() -> Option<CpuSnapshot> {
    use windows_sys::Win32::Foundation::FILETIME;
    use windows_sys::Win32::System::Threading::GetSystemTimes;

    let mut idle = FILETIME::default();
    let mut kernel = FILETIME::default();
    let mut user = FILETIME::default();
    // One small FFI call: fill the three FILETIME values; 0 means failure.
    if unsafe { GetSystemTimes(&mut idle, &mut kernel, &mut user) } == 0 {
        return None;
    }
    fn ticks(time: FILETIME) -> u64 {
        (u64::from(time.dwHighDateTime) << 32) | u64::from(time.dwLowDateTime)
    }
    Some([ticks(idle), ticks(kernel), ticks(user)])
}

#[cfg(not(windows))]
fn cpu_snapshot() -> Option<CpuSnapshot> {
    let text = std::fs::read_to_string("/proc/stat").ok()?;
    let line = text.lines().next()?;
    let mut fields = line.split_whitespace();
    if fields.next() != Some("cpu") {
        return None;
    }
    let mut snapshot = [0u64; 7];
    for slot in &mut snapshot {
        *slot = fields.next()?.parse::<u64>().ok()?;
    }
    Some(snapshot)
}

#[cfg(windows)]
fn ram_usage() -> Usage {
    use windows_sys::Win32::System::SystemInformation::{GlobalMemoryStatusEx, MEMORYSTATUSEX};

    let mut info = MEMORYSTATUSEX::default();
    info.dwLength = std::mem::size_of::<MEMORYSTATUSEX>() as u32;
    // One small FFI call: fill the memory status structure; 0 means failure.
    if unsafe { GlobalMemoryStatusEx(&mut info) } == 0 {
        return Usage::default();
    }
    let megabyte = 1u64 << 20;
    Usage {
        ram: percent(f64::from(info.dwMemoryLoad)),
        ram_used_mb: info.ullTotalPhys.saturating_sub(info.ullAvailPhys) / megabyte,
        ram_total_mb: info.ullTotalPhys / megabyte,
        ..Usage::default()
    }
}

#[cfg(not(windows))]
fn ram_usage() -> Usage {
    let mut total_kb = None;
    let mut available_kb = None;
    if let Ok(text) = std::fs::read_to_string("/proc/meminfo") {
        for line in text.lines() {
            let mut fields = line.split_whitespace();
            let key = match fields.next() {
                Some(key) => key,
                None => continue,
            };
            let value = match fields.next().and_then(|v| v.parse::<u64>().ok()) {
                Some(value) => value,
                None => continue,
            };
            match key {
                "MemTotal:" => total_kb = Some(value),
                "MemAvailable:" => available_kb = Some(value),
                _ => {}
            }
        }
    }
    match (total_kb, available_kb) {
        (Some(total), Some(available)) if total > 0 => {
            let used = total.saturating_sub(available);
            Usage {
                ram: percent(used as f64 * 100.0 / total as f64),
                ram_used_mb: used / 1024,
                ram_total_mb: total / 1024,
                ..Usage::default()
            }
        }
        _ => Usage::default(),
    }
}

/// Measures usage. CPU and GPU are measured between two calls, so the first `sample()` may
/// return None for them.
pub struct Sampler {
    previous_cpu: Option<CpuSnapshot>,
    #[cfg(windows)]
    gpu: PdhGpu,
}

#[cfg(windows)]
struct PdhGpu {
    query: PDH_HQUERY,
    counter: PDH_HCOUNTER,
}

#[cfg(windows)]
impl PdhGpu {
    fn new() -> PdhGpu {
        let mut gpu = PdhGpu {
            query: std::ptr::null_mut(),
            counter: std::ptr::null_mut(),
        };
        // FFI: open a real-time query with a null data source.
        let status = unsafe { PdhOpenQueryW(std::ptr::null(), 0, &mut gpu.query) };
        if status != 0 || gpu.query.is_null() {
            gpu.query = std::ptr::null_mut();
            return gpu;
        }
        let path: Vec<u16> = "\\GPU Engine(*)\\Utilization Percentage"
            .encode_utf16()
            .chain(Some(0))
            .collect();
        // FFI: add the English-named wildcard counter; Drop closes the query on failure.
        let status = unsafe { PdhAddEnglishCounterW(gpu.query, path.as_ptr(), 0, &mut gpu.counter) };
        if status != 0 || gpu.counter.is_null() {
            return gpu;
        }
        // A wildcard counter needs two collects before it has data: this is the first one.
        let _ = unsafe { PdhCollectQueryData(gpu.query) };
        gpu
    }

    fn sample(&self) -> Option<f32> {
        if self.query.is_null() || self.counter.is_null() {
            return None;
        }
        // FFI: refresh the counter values.
        if unsafe { PdhCollectQueryData(self.query) } != 0 {
            return None;
        }
        let mut size: u32 = 0;
        let mut count: u32 = 0;
        // FFI probe: a null buffer returns PDH_MORE_DATA and reports the needed size.
        let status = unsafe {
            PdhGetFormattedCounterArrayW(
                self.counter,
                PDH_FMT_DOUBLE,
                &mut size,
                &mut count,
                std::ptr::null_mut(),
            )
        };
        if status != PDH_MORE_DATA && status != 0 {
            return None;
        }
        if size == 0 || count == 0 {
            return None;
        }
        let item_size = std::mem::size_of::<PDH_FMT_COUNTERVALUE_ITEM_W>() as u32;
        if size < count.saturating_mul(item_size) {
            return None;
        }
        // u64 words give 8-byte alignment for the PDH item array.
        let mut buffer = vec![0u64; (size as usize).div_ceil(8)];
        let mut filled_size = size;
        let mut filled_count = count;
        // FFI: fill the aligned buffer with the counter items.
        let status = unsafe {
            PdhGetFormattedCounterArrayW(
                self.counter,
                PDH_FMT_DOUBLE,
                &mut filled_size,
                &mut filled_count,
                buffer.as_mut_ptr() as *mut PDH_FMT_COUNTERVALUE_ITEM_W,
            )
        };
        if status != 0 || filled_count == 0 {
            return None;
        }
        // The buffer outlives this read; the items are plain old data.
        let items = unsafe {
            std::slice::from_raw_parts(
                buffer.as_ptr() as *const PDH_FMT_COUNTERVALUE_ITEM_W,
                filled_count as usize,
            )
        };
        let pairs: Vec<(String, f64)> = items
            .iter()
            .map(|item| {
                let name = if item.szName.is_null() {
                    String::new()
                } else {
                    // read_wide walks the null-terminated UTF-16 string owned by PDH.
                    read_wide(item.szName)
                };
                // FFI: read the double from the counter value union.
                let value = unsafe { item.FmtValue.Anonymous.doubleValue };
                (name, value)
            })
            .collect();
        gpu_from_instances(&pairs)
    }
}

#[cfg(windows)]
impl Drop for PdhGpu {
    fn drop(&mut self) {
        if !self.query.is_null() {
            // FFI: close the query (and its counters); errors are harmless here.
            let _ = unsafe { PdhCloseQuery(self.query) };
        }
    }
}

#[cfg(windows)]
fn read_wide(pointer: *const u16) -> String {
    let mut length = 0usize;
    // FFI: scan the null-terminated UTF-16 name until its terminator.
    while unsafe { *pointer.add(length) } != 0 {
        length += 1;
    }
    String::from_utf16_lossy(unsafe { std::slice::from_raw_parts(pointer, length) })
}

impl Sampler {
    pub fn new() -> Sampler {
        #[cfg(windows)]
        let gpu = PdhGpu::new();
        Sampler {
            previous_cpu: cpu_snapshot(),
            #[cfg(windows)]
            gpu,
        }
    }

    pub fn sample(&mut self) -> Usage {
        let current = cpu_snapshot();
        let cpu = match (self.previous_cpu.as_ref(), current.as_ref()) {
            (Some(previous), Some(now)) => cpu_percent(previous, now),
            _ => None,
        };
        self.previous_cpu = current;

        let mut usage = ram_usage();
        usage.cpu = cpu;
        #[cfg(windows)]
        {
            usage.gpu = self.gpu.sample();
        }
        usage
    }
}

/// Start a background thread that calls `sample()` every `every` and keeps the latest result
/// in the returned value; `on_update` is called after each sample (to repaint the window).
/// The thread stops by itself when the returned Arc is the only owner left (check
/// `Arc::strong_count` each round). When `active` is false, the thread does not measure and
/// does not call `on_update`; it just sleeps and re-checks.
pub fn start(
    every: Duration,
    active: Arc<AtomicBool>,
    on_update: impl Fn() + Send + 'static,
) -> Arc<Mutex<Usage>> {
    let shared = Arc::new(Mutex::new(Usage::default()));
    let worker = Arc::clone(&shared);
    let _ = std::thread::Builder::new()
        .name("lancc-sysinfo".to_string())
        .spawn(move || {
            // Publish RAM at once: platform counters (PDH on Windows) can take a while
            // to initialize, and readers should still see a useful value immediately.
            let early = ram_usage();
            if let Ok(mut guard) = worker.lock() {
                *guard = early;
            }
            let mut sampler = Sampler::new();
            loop {
                // Only this thread's clone is left: the caller dropped the returned Arc.
                if Arc::strong_count(&worker) <= 1 {
                    break;
                }
                if active.load(Ordering::Relaxed) {
                    let usage = sampler.sample();
                    if let Ok(mut guard) = worker.lock() {
                        *guard = usage;
                    }
                    on_update();
                }
                std::thread::sleep(every);
            }
        });
    shared
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn gpu_sums_processes_per_engine() {
        let items = vec![
            (
                "pid_1234_luid_0x00000000_0x0000C9D6_phys_0_eng_3_engtype_3D".to_string(),
                10.0,
            ),
            (
                "pid_5678_luid_0x00000000_0x0000C9D6_phys_0_eng_3_engtype_3D".to_string(),
                25.0,
            ),
            (
                "pid_9012_luid_0x00000000_0x0000C9D6_phys_0_eng_0_engtype_Copy".to_string(),
                30.0,
            ),
        ];
        assert_eq!(gpu_from_instances(&items), Some(35.0));
    }

    #[test]
    fn gpu_clamps_and_handles_empty() {
        let empty: Vec<(String, f64)> = Vec::new();
        assert_eq!(gpu_from_instances(&empty), None);

        let high = vec![("plain_engine".to_string(), 150.0)];
        assert_eq!(gpu_from_instances(&high), Some(100.0));

        let grouped = vec![
            ("engine_a".to_string(), 12.0),
            ("engine_a".to_string(), 8.0),
            ("engine_b".to_string(), 5.0),
        ];
        assert_eq!(gpu_from_instances(&grouped), Some(20.0));
    }

    #[test]
    fn sampler_on_this_machine() {
        let mut sampler = Sampler::new();
        let first = sampler.sample();
        std::thread::sleep(Duration::from_millis(500));
        let second = sampler.sample();
        println!("first: {first:?}\nsecond: {second:?}");

        #[cfg(windows)]
        assert!(
            second.cpu.is_some(),
            "CPU deltas are available on Windows"
        );
        assert!(second.cpu.is_none_or(|v| (0.0..=100.0).contains(&v)));
        let ram = second.ram.expect("RAM usage is available here");
        assert!((0.0..=100.0).contains(&ram));
        assert!(second.ram_total_mb > 0);
        assert!(second.ram_used_mb <= second.ram_total_mb);
        assert!(second.gpu.is_none_or(|v| (0.0..=100.0).contains(&v)));
    }

    #[test]
    fn background_sampling() {
        let shared = start(Duration::from_millis(100), Arc::new(AtomicBool::new(true)), || {});
        std::thread::sleep(Duration::from_millis(400));
        let usage = *shared.lock().expect("mutex is not poisoned");
        println!("background: {usage:?}");
        assert!(usage.ram.is_some());
        drop(shared);
        std::thread::sleep(Duration::from_millis(150));
    }
}
