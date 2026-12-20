//! Low-frequency process, cgroup, and host resource gauges.
//! Reads a few proc and cgroup files. It does not walk other processes.
use metrics::gauge;
use std::sync::Mutex;
#[cfg(target_os = "linux")]
use std::{
    fs,
    path::{Path, PathBuf},
};

static LOCK: Mutex<()> = Mutex::new(());

pub fn refresh() {
    let _guard = LOCK.lock().unwrap_or_else(|err| err.into_inner());
    #[cfg(unix)]
    publish_filesystem();
    #[cfg(target_os = "linux")]
    publish_linux();
}

#[cfg(target_os = "linux")]
fn publish_cpu(name: &'static str, seconds: f64) {
    if seconds.is_finite() && seconds >= 0.0 {
        gauge!(name).set(seconds);
    }
}

#[cfg(unix)]
fn publish_filesystem() {
    let mut stat = std::mem::MaybeUninit::<libc::statvfs>::uninit();
    let rc = unsafe { libc::statvfs(c"/".as_ptr(), stat.as_mut_ptr()) };
    if rc != 0 {
        return;
    }
    let stat = unsafe { stat.assume_init() };
    let unit = stat.f_frsize as f64;
    gauge!("chainloom_filesystem_size_bytes").set(stat.f_blocks as f64 * unit);
    gauge!("chainloom_filesystem_avail_bytes").set(stat.f_bavail as f64 * unit);
}

#[cfg(target_os = "linux")]
fn publish_linux() {
    if let Ok(status) = fs::read_to_string("/proc/self/status") {
        if let Some(rss) = status_kb(&status, "VmRSS:") {
            gauge!("chainloom_process_resident_memory_bytes").set(rss);
        }
        if let Some(virt) = status_kb(&status, "VmSize:") {
            gauge!("chainloom_process_virtual_memory_bytes").set(virt);
        }
        if let Some(threads) = status_number(&status, "Threads:") {
            gauge!("chainloom_process_threads").set(threads);
        }
    }
    if let Some(seconds) = process_cpu_seconds() {
        publish_cpu("chainloom_process_cpu_seconds", seconds);
    }
    if let Ok(entries) = fs::read_dir("/proc/self/fd") {
        gauge!("chainloom_process_open_fds").set(entries.count() as f64);
    }
    if let Ok(meminfo) = fs::read_to_string("/proc/meminfo") {
        if let Some(total) = status_kb(&meminfo, "MemTotal:") {
            gauge!("chainloom_host_memory_total_bytes").set(total);
        }
        if let Some(available) = status_kb(&meminfo, "MemAvailable:") {
            gauge!("chainloom_host_memory_available_bytes").set(available);
        }
    }
    if let Ok(load) = fs::read_to_string("/proc/loadavg")
        && let Some(one) = load
            .split_whitespace()
            .next()
            .and_then(|v| v.parse::<f64>().ok())
    {
        gauge!("chainloom_host_load1").set(one);
    }
    if let Some(seconds) = host_cpu_seconds() {
        publish_cpu("chainloom_host_cpu_seconds", seconds);
    }
    publish_cgroup();
}

#[cfg(target_os = "linux")]
fn process_cpu_seconds() -> Option<f64> {
    if let Ok(sched) = fs::read_to_string("/proc/self/schedstat")
        && let Some(ns) = sched
            .split_whitespace()
            .next()
            .and_then(|v| v.parse::<f64>().ok())
    {
        return Some(ns / 1_000_000_000.0);
    }
    let stat = fs::read_to_string("/proc/self/stat").ok()?;
    let ticks = stat_cpu_ticks(&stat)?;
    let hz = unsafe { libc::sysconf(libc::_SC_CLK_TCK) };
    (hz > 0).then_some(ticks / hz as f64)
}

#[cfg(target_os = "linux")]
fn host_cpu_seconds() -> Option<f64> {
    let stat = fs::read_to_string("/proc/stat").ok()?;
    let line = stat.lines().next()?;
    let mut parts = line.split_whitespace();
    if parts.next()? != "cpu" {
        return None;
    }
    let ticks: f64 = parts.filter_map(|v| v.parse::<f64>().ok()).sum();
    let hz = unsafe { libc::sysconf(libc::_SC_CLK_TCK) };
    (hz > 0).then_some(ticks / hz as f64)
}

#[cfg(target_os = "linux")]
fn publish_cgroup() {
    if let Some(dir) = cgroup_v2_dir() {
        if let Some(bytes) = read_u64(&dir.join("memory.current")) {
            gauge!("chainloom_cgroup_memory_bytes").set(bytes as f64);
        }
        if let Some(limit) = read_limit(&dir.join("memory.max")) {
            gauge!("chainloom_cgroup_memory_limit_bytes").set(limit as f64);
        }
        if let Some(seconds) = cgroup_v2_cpu_seconds(&dir) {
            publish_cpu("chainloom_cgroup_cpu_seconds", seconds);
        }
        if let Ok(text) = fs::read_to_string(dir.join("cpu.max"))
            && let Some(cores) = cpu_max_cores(&text)
        {
            gauge!("chainloom_cgroup_cpu_limit_cores").set(cores);
        }
        return;
    }
    if let Some(dir) = cgroup_v1_dir("memory") {
        if let Some(bytes) = read_u64(&dir.join("memory.usage_in_bytes")) {
            gauge!("chainloom_cgroup_memory_bytes").set(bytes as f64);
        }
        if let Some(limit) = read_limit(&dir.join("memory.limit_in_bytes")) {
            gauge!("chainloom_cgroup_memory_limit_bytes").set(limit as f64);
        }
    }
    if let Some(dir) = cgroup_v1_dir("cpuacct")
        && let Some(ns) = read_u64(&dir.join("cpuacct.usage"))
    {
        publish_cpu("chainloom_cgroup_cpu_seconds", ns as f64 / 1_000_000_000.0);
    }
    if let Some(dir) = cgroup_v1_dir("cpu") {
        let quota = read_i64(&dir.join("cpu.cfs_quota_us"));
        let period = read_i64(&dir.join("cpu.cfs_period_us"));
        if let (Some(quota), Some(period)) = (quota, period)
            && quota > 0
            && period > 0
        {
            gauge!("chainloom_cgroup_cpu_limit_cores").set(quota as f64 / period as f64);
        }
    }
}

#[cfg(target_os = "linux")]
fn cgroup_v2_dir() -> Option<PathBuf> {
    if !Path::new("/sys/fs/cgroup/cgroup.controllers").exists() {
        return None;
    }
    let membership = fs::read_to_string("/proc/self/cgroup").ok()?;
    let relative = membership
        .lines()
        .find_map(|line| line.strip_prefix("0::"))
        .unwrap_or("/");
    let nested = Path::new("/sys/fs/cgroup").join(relative.trim_start_matches('/'));
    if nested.join("memory.current").exists() || nested.join("cpu.stat").exists() {
        return Some(nested);
    }
    let root = PathBuf::from("/sys/fs/cgroup");
    (root.join("memory.current").exists() || root.join("cpu.stat").exists()).then_some(root)
}

#[cfg(target_os = "linux")]
fn cgroup_v1_dir(controller: &str) -> Option<PathBuf> {
    let membership = fs::read_to_string("/proc/self/cgroup").ok()?;
    let relative = membership.lines().find_map(|line| {
        let mut parts = line.splitn(3, ':');
        let _ = parts.next()?;
        let controllers = parts.next()?;
        let path = parts.next()?;
        controllers
            .split(',')
            .any(|name| name == controller)
            .then_some(path)
    })?;
    let nested = Path::new("/sys/fs/cgroup")
        .join(controller)
        .join(relative.trim_start_matches('/'));
    if nested.exists() {
        return Some(nested);
    }
    let root = Path::new("/sys/fs/cgroup").join(controller);
    root.exists().then_some(root)
}

#[cfg(target_os = "linux")]
fn cgroup_v2_cpu_seconds(dir: &Path) -> Option<f64> {
    let stat = fs::read_to_string(dir.join("cpu.stat")).ok()?;
    let usec = stat.lines().find_map(|line| {
        line.strip_prefix("usage_usec ")
            .and_then(|v| v.parse::<f64>().ok())
    })?;
    Some(usec / 1_000_000.0)
}

#[cfg(target_os = "linux")]
fn read_u64(path: &Path) -> Option<u64> {
    fs::read_to_string(path).ok()?.trim().parse().ok()
}

#[cfg(target_os = "linux")]
fn read_i64(path: &Path) -> Option<i64> {
    fs::read_to_string(path).ok()?.trim().parse().ok()
}

#[cfg(target_os = "linux")]
fn read_limit(path: &Path) -> Option<u64> {
    let text = fs::read_to_string(path).ok()?;
    finite_limit(text.trim())
}

#[cfg(any(test, target_os = "linux"))]
fn finite_limit(text: &str) -> Option<u64> {
    if text == "max" {
        return None;
    }
    let value: u64 = text.parse().ok()?;
    // cgroup v1 reports an unlimited memory ceiling near u64::MAX.
    (value < (1 << 62)).then_some(value)
}

#[cfg(any(test, target_os = "linux"))]
fn cpu_max_cores(text: &str) -> Option<f64> {
    let mut parts = text.split_whitespace();
    let quota = parts.next()?;
    let period: f64 = parts.next()?.parse().ok()?;
    if quota == "max" || period <= 0.0 {
        return None;
    }
    let quota: f64 = quota.parse().ok()?;
    (quota > 0.0).then_some(quota / period)
}

#[cfg(any(test, target_os = "linux"))]
fn status_kb(text: &str, key: &str) -> Option<f64> {
    status_number(text, key).map(|kb| kb * 1024.0)
}

#[cfg(any(test, target_os = "linux"))]
fn status_number(text: &str, key: &str) -> Option<f64> {
    text.lines().find_map(|line| {
        line.strip_prefix(key)
            .and_then(|rest| rest.split_whitespace().next())
            .and_then(|v| v.parse().ok())
    })
}

#[cfg(any(test, target_os = "linux"))]
fn stat_cpu_ticks(stat: &str) -> Option<f64> {
    let rest = stat.rsplit_once(')')?.1;
    let fields: Vec<_> = rest.split_whitespace().collect();
    let utime: f64 = fields.get(11)?.parse().ok()?;
    let stime: f64 = fields.get(12)?.parse().ok()?;
    Some(utime + stime)
}

#[cfg(target_os = "linux")]
pub(crate) fn memory_sample(configured: u64) -> Option<(u64, u64)> {
    let cgroup = cgroup_v2_dir()
        .map(|dir| (dir, "memory.current", "memory.max"))
        .or_else(|| {
            cgroup_v1_dir("memory")
                .map(|dir| (dir, "memory.usage_in_bytes", "memory.limit_in_bytes"))
        });
    if let Some((dir, usage, limit)) = cgroup {
        let ceiling = read_limit(&dir.join(limit)).unwrap_or(0);
        let budget = match (configured, ceiling) {
            (0, n) | (n, 0) => n,
            (a, b) => a.min(b),
        };
        if budget > 0
            && let Some(current) = read_u64(&dir.join(usage))
        {
            return Some((current, budget));
        }
    }
    if configured == 0 {
        return None;
    }
    let status = fs::read_to_string("/proc/self/status").ok()?;
    Some((status_kb(&status, "VmRSS:")? as u64, configured))
}
#[cfg(not(target_os = "linux"))]
pub(crate) fn memory_sample(_: u64) -> Option<(u64, u64)> {
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_status_and_limits() {
        let status = "VmSize:\t  2048 kB\nVmRSS:\t  1024 kB\nThreads:\t7\n";
        assert_eq!(status_kb(status, "VmRSS:"), Some(1024.0 * 1024.0));
        assert_eq!(status_number(status, "Threads:"), Some(7.0));
        assert_eq!(finite_limit("max"), None);
        assert_eq!(finite_limit("9223372036854771712"), None);
        assert_eq!(finite_limit("536870912"), Some(536870912));
        assert_eq!(cpu_max_cores("max 100000"), None);
        assert_eq!(cpu_max_cores("50000 100000"), Some(0.5));
        assert_eq!(
            stat_cpu_ticks("12 (chainloom) S 1 2 3 4 5 6 7 8 9 10 40 10 0"),
            Some(50.0)
        );
    }
}
