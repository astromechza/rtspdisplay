//! Lightweight process self-monitoring using libc.
//!
//! Emits a `stats` IPC event every few seconds with CPU usage, RSS, and
//! internal decode metrics.

use std::time::{Duration, Instant};

use serde::Serialize;
use tauri::{AppHandle, Emitter, Runtime};

const STATS_INTERVAL: Duration = Duration::from_secs(3);

#[derive(Debug, Clone, Serialize)]
pub struct ProcessStats {
    /// Resident set size in bytes.
    pub rss_bytes: u64,
    /// CPU usage as a percentage (0.0–100.0+) since last sample.
    pub cpu_percent: f64,
}

/// Spawn a background task that emits process stats on a timer.
pub fn spawn_stats_emitter<R: Runtime>(handle: AppHandle<R>) {
    tauri::async_runtime::spawn(async move {
        let mut last_cpu = get_cpu_times();
        let mut last_wall = Instant::now();

        loop {
            tokio::time::sleep(STATS_INTERVAL).await;

            let now_cpu = get_cpu_times();
            let now_wall = Instant::now();
            let wall_elapsed = now_wall.duration_since(last_wall).as_secs_f64();

            let cpu_used = (now_cpu - last_cpu).max(0.0);
            let cpu_percent = if wall_elapsed > 0.0 {
                (cpu_used / wall_elapsed) * 100.0
            } else {
                0.0
            };

            last_cpu = now_cpu;
            last_wall = now_wall;

            let stats = ProcessStats {
                rss_bytes: get_rss_bytes(),
                cpu_percent,
            };

            if let Err(e) = handle.emit("stats", &stats) {
                tracing::debug!("Failed to emit stats: {}", e);
            }
        }
    });
}

/// Get total CPU time (user + system) in seconds for the current process.
fn get_cpu_times() -> f64 {
    unsafe {
        let mut usage: libc::rusage = std::mem::zeroed();
        if libc::getrusage(libc::RUSAGE_SELF, &mut usage) == 0 {
            let user = usage.ru_utime.tv_sec as f64
                + usage.ru_utime.tv_usec as f64 / 1_000_000.0;
            let sys = usage.ru_stime.tv_sec as f64
                + usage.ru_stime.tv_usec as f64 / 1_000_000.0;
            user + sys
        } else {
            0.0
        }
    }
}

/// Get current RSS in bytes.
#[cfg(target_os = "macos")]
#[allow(deprecated)] // libc::mach_task_self is deprecated in favour of mach2 crate
fn get_rss_bytes() -> u64 {
    // On macOS, ru_maxrss is in bytes but gives *peak* RSS.
    // For current RSS, use mach task_info.
    unsafe {
        let mut info: libc::mach_task_basic_info_data_t = std::mem::zeroed();
        let mut count = (std::mem::size_of::<libc::mach_task_basic_info_data_t>()
            / std::mem::size_of::<libc::natural_t>()) as libc::mach_msg_type_number_t;
        let kr = libc::task_info(
            libc::mach_task_self(),
            libc::MACH_TASK_BASIC_INFO,
            &mut info as *mut _ as libc::task_info_t,
            &mut count,
        );
        if kr == libc::KERN_SUCCESS {
            info.resident_size
        } else {
            0
        }
    }
}

/// Get current RSS in bytes.
#[cfg(target_os = "linux")]
fn get_rss_bytes() -> u64 {
    // /proc/self/statm: fields are in pages. Second field is RSS.
    if let Ok(statm) = std::fs::read_to_string("/proc/self/statm") {
        if let Some(rss_pages) = statm.split_whitespace().nth(1) {
            if let Ok(pages) = rss_pages.parse::<u64>() {
                return pages * (page_size() as u64);
            }
        }
    }
    0
}

#[cfg(target_os = "linux")]
fn page_size() -> usize {
    unsafe { libc::sysconf(libc::_SC_PAGESIZE) as usize }
}

#[cfg(not(any(target_os = "macos", target_os = "linux")))]
fn get_rss_bytes() -> u64 {
    0
}
