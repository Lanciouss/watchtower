//! Linux host facts from /proc, /sys, statvfs and nvidia-smi.
//! The collector is read-only and degrades field by field with explicit reasons.

use crate::collector::command::run;
use crate::model::*;
use std::collections::VecDeque;
use std::fs;
use std::time::{Duration, Instant};

#[derive(Clone, Copy, Debug)]
struct CpuTimes {
    total: u64,
    idle: u64,
}

pub struct HostCollector {
    prev_cpu: Option<CpuTimes>,
    prev_net: Option<(Instant, u64, u64)>,
    down_spark: VecDeque<u64>,
    up_spark: VecDeque<u64>,
    net_available: bool,
    net_reason: Option<String>,
}

impl HostCollector {
    pub fn new() -> Self {
        Self {
            prev_cpu: None,
            prev_net: None,
            down_spark: VecDeque::new(),
            up_spark: VecDeque::new(),
            net_available: true,
            net_reason: None,
        }
    }

    pub fn collect(&mut self) -> HostData {
        HostData {
            cpu: self.collect_cpu(),
            memory: collect_memory(),
            gpu: collect_gpu(),
            disks: collect_disks(),
            network: self.collect_network(),
        }
    }

    fn collect_cpu(&mut self) -> CpuFacts {
        let mut facts = CpuFacts {
            cores: std::thread::available_parallelism()
                .ok()
                .map(|n| n.get() as u32),
            ..Default::default()
        };
        match read_loadavg() {
            Ok((a, b, c)) => {
                facts.load1 = Some(a);
                facts.load5 = Some(b);
                facts.load15 = Some(c);
            }
            Err(e) => facts.error = Some(e),
        }
        facts.temp_c = read_cpu_temp();
        match read_cpu_times() {
            Ok(first) => {
                let current = if let Some(prev) = self.prev_cpu {
                    first_or_after(prev, first)
                } else {
                    // First sample in a fresh process: take a short second sample.
                    std::thread::sleep(Duration::from_millis(120));
                    read_cpu_times().unwrap_or(first)
                };
                if let Some(prev) = self.prev_cpu {
                    facts.pct = cpu_pct(prev, current);
                } else {
                    // Sleep-and-sample path.
                    let second = current;
                    self.prev_cpu = Some(second);
                    facts.pct = read_cpu_pct_against(first, second);
                }
                self.prev_cpu = Some(current);
            }
            Err(e) => facts.error = Some(e),
        }
        facts
    }

    fn collect_network(&mut self) -> NetworkFacts {
        let now = Instant::now();
        match read_net_bytes() {
            Ok((rx, tx)) => {
                let (down, up) = if let Some((prev_t, prev_rx, prev_tx)) = self.prev_net {
                    let dt = now.duration_since(prev_t).as_secs_f64();
                    if dt > 0.05 {
                        (
                            ((rx.saturating_sub(prev_rx)) as f64 / dt) as u64,
                            ((tx.saturating_sub(prev_tx)) as f64 / dt) as u64,
                        )
                    } else {
                        (0, 0)
                    }
                } else {
                    (0, 0)
                };
                self.prev_net = Some((now, rx, tx));
                if self.prev_net.is_some() {
                    self.down_spark.push_back(down);
                    self.up_spark.push_back(up);
                    while self.down_spark.len() > 16 {
                        self.down_spark.pop_front();
                    }
                    while self.up_spark.len() > 16 {
                        self.up_spark.pop_front();
                    }
                }
                self.net_available = true;
                self.net_reason = None;
                NetworkFacts {
                    available: true,
                    reason: None,
                    down_bps: down,
                    up_bps: up,
                    down_spark: self.down_spark.iter().copied().collect(),
                    up_spark: self.up_spark.iter().copied().collect(),
                    probe: ProbeFacts::default(),
                }
            }
            Err(e) => {
                self.net_available = false;
                self.net_reason = Some(e.clone());
                NetworkFacts {
                    available: false,
                    reason: Some(e),
                    down_bps: 0,
                    up_bps: 0,
                    down_spark: self.down_spark.iter().copied().collect(),
                    up_spark: self.up_spark.iter().copied().collect(),
                    probe: ProbeFacts::default(),
                }
            }
        }
    }
}

fn first_or_after(_prev: CpuTimes, current: CpuTimes) -> CpuTimes {
    current
}

impl Default for HostCollector {
    fn default() -> Self {
        Self::new()
    }
}

fn cpu_pct(prev: CpuTimes, current: CpuTimes) -> Option<f64> {
    let total = current.total.saturating_sub(prev.total);
    let idle = current.idle.saturating_sub(prev.idle);
    if total == 0 {
        None
    } else {
        Some(((total.saturating_sub(idle)) as f64 / total as f64 * 100.0).clamp(0.0, 100.0))
    }
}

fn read_cpu_pct_against(prev: CpuTimes, current: CpuTimes) -> Option<f64> {
    cpu_pct(prev, current)
}

pub struct HostData {
    pub cpu: CpuFacts,
    pub memory: MemoryFacts,
    pub gpu: GpuFacts,
    pub disks: Vec<DiskFacts>,
    pub network: NetworkFacts,
}

pub fn read_loadavg() -> Result<(f64, f64, f64), String> {
    let text =
        fs::read_to_string("/proc/loadavg").map_err(|e| format!("read /proc/loadavg: {e}"))?;
    let vals: Vec<f64> = text
        .split_whitespace()
        .take(3)
        .filter_map(|s| s.parse().ok())
        .collect();
    if vals.len() == 3 {
        Ok((vals[0], vals[1], vals[2]))
    } else {
        Err("unexpected /proc/loadavg format".into())
    }
}

fn read_cpu_times() -> Result<CpuTimes, String> {
    let text = fs::read_to_string("/proc/stat").map_err(|e| format!("read /proc/stat: {e}"))?;
    let line = text
        .lines()
        .find(|l| l.starts_with("cpu "))
        .ok_or_else(|| "no aggregate cpu line in /proc/stat".to_string())?;
    let nums: Vec<u64> = line
        .split_whitespace()
        .skip(1)
        .filter_map(|s| s.parse().ok())
        .collect();
    if nums.len() < 4 {
        return Err("unexpected cpu line in /proc/stat".into());
    }
    // user nice system idle iowait irq softirq steal (guest is already in user).
    let total: u64 = nums.iter().take(8).sum();
    let idle = nums[3] + nums.get(4).copied().unwrap_or(0);
    Ok(CpuTimes { total, idle })
}

fn read_cpu_temp() -> Option<f64> {
    let mut candidates: Vec<(String, f64)> = Vec::new();
    if let Ok(entries) = fs::read_dir("/sys/class/hwmon") {
        for entry in entries.flatten() {
            let dir = entry.path();
            let name = fs::read_to_string(dir.join("name"))
                .unwrap_or_default()
                .trim()
                .to_string();
            let mut temps = Vec::new();
            if let Ok(files) = fs::read_dir(&dir) {
                for f in files.flatten() {
                    let fname = f.file_name().to_string_lossy().to_string();
                    if fname.starts_with("temp") && fname.ends_with("_input") {
                        if let Ok(raw) = fs::read_to_string(f.path()) {
                            if let Ok(v) = raw.trim().parse::<f64>() {
                                let c = if v > 200.0 { v / 1000.0 } else { v };
                                if (0.0..=150.0).contains(&c) {
                                    temps.push(c);
                                }
                            }
                        }
                    }
                }
            }
            if let Some(max) = temps.into_iter().fold(None, |acc: Option<f64>, v| {
                Some(acc.map_or(v, |a| a.max(v)))
            }) {
                candidates.push((name, max));
            }
        }
    }
    if candidates.is_empty() {
        if let Ok(entries) = fs::read_dir("/sys/class/thermal") {
            for entry in entries.flatten() {
                let name = entry.file_name().to_string_lossy().to_string();
                if !name.starts_with("thermal_zone") {
                    continue;
                }
                let p = entry.path();
                let kind = fs::read_to_string(p.join("type"))
                    .unwrap_or_default()
                    .trim()
                    .to_string();
                if let Ok(raw) = fs::read_to_string(p.join("temp")) {
                    if let Ok(v) = raw.trim().parse::<f64>() {
                        let c = if v > 200.0 { v / 1000.0 } else { v };
                        if (0.0..=150.0).contains(&c) {
                            candidates.push((kind, c));
                        }
                    }
                }
            }
        }
    }
    let preferred = candidates.iter().find(|(n, _)| {
        let n = n.to_ascii_lowercase();
        [
            "coretemp",
            "k10temp",
            "zenpower",
            "cpu",
            "package",
            "x86_pkg_temp",
        ]
        .iter()
        .any(|p| n.contains(p))
    });
    preferred.or_else(|| candidates.first()).map(|(_, v)| *v)
}

fn collect_memory() -> MemoryFacts {
    let mut facts = MemoryFacts::default();
    let text = match fs::read_to_string("/proc/meminfo") {
        Ok(t) => t,
        Err(e) => {
            facts.error = Some(format!("read /proc/meminfo: {e}"));
            return facts;
        }
    };
    let mut map = std::collections::HashMap::new();
    for line in text.lines() {
        if let Some((k, v)) = line.split_once(':') {
            if let Some(n) = v
                .split_whitespace()
                .next()
                .and_then(|s| s.parse::<u64>().ok())
            {
                map.insert(k.trim().to_string(), n * 1024);
            }
        }
    }
    let total = map.get("MemTotal").copied().unwrap_or(0);
    let available = map.get("MemAvailable").copied().or_else(|| {
        Some(
            map.get("MemFree").copied().unwrap_or(0)
                + map.get("Buffers").copied().unwrap_or(0)
                + map.get("Cached").copied().unwrap_or(0),
        )
    });
    if total > 0 {
        let used = total.saturating_sub(available.unwrap_or(0));
        facts.ram_total_bytes = Some(total);
        facts.ram_used_bytes = Some(used);
        facts.ram_pct = Some((used as f64 / total as f64 * 100.0).clamp(0.0, 100.0));
    } else {
        facts.error = Some("MemTotal missing in /proc/meminfo".into());
    }
    let swap_total = map.get("SwapTotal").copied().unwrap_or(0);
    let swap_free = map.get("SwapFree").copied().unwrap_or(swap_total);
    facts.swap_total_bytes = Some(swap_total);
    facts.swap_used_bytes = Some(swap_total.saturating_sub(swap_free));
    facts.swap_pct = Some(if swap_total == 0 {
        0.0
    } else {
        (swap_total.saturating_sub(swap_free) as f64 / swap_total as f64 * 100.0).clamp(0.0, 100.0)
    });
    facts
}

pub fn parse_nvidia_csv(text: &str) -> Result<GpuFacts, String> {
    let line = text
        .lines()
        .map(str::trim)
        .find(|l| !l.is_empty())
        .ok_or_else(|| "nvidia-smi returned no GPU rows".to_string())?;
    let cols: Vec<&str> = line.split(',').map(str::trim).collect();
    if cols.len() < 6 {
        return Err(format!("unexpected nvidia-smi row: {line}"));
    }
    let num = |s: &str| -> Option<f64> { s.parse::<f64>().ok() };
    Ok(GpuFacts {
        available: true,
        reason: None,
        utilization_pct: num(cols[0]),
        vram_used_bytes: num(cols[1]).map(|mib| (mib * 1_048_576.0) as u64),
        vram_total_bytes: num(cols[2]).map(|mib| (mib * 1_048_576.0) as u64),
        temp_c: num(cols[3]),
        power_w: num(cols[4]),
        fan_pct: num(cols[5]),
    })
}

fn collect_gpu() -> GpuFacts {
    let args = [
        "--query-gpu=utilization.gpu,memory.used,memory.total,temperature.gpu,power.draw,fan.speed",
        "--format=csv,noheader,nounits",
    ];
    match run("nvidia-smi", &args, Duration::from_millis(1500)) {
        Ok(out) if out.success => match parse_nvidia_csv(&out.stdout) {
            Ok(f) => f,
            Err(e) => GpuFacts {
                available: false,
                reason: Some(e),
                ..Default::default()
            },
        },
        Ok(out) => GpuFacts {
            available: false,
            reason: Some(out.first_error()),
            ..Default::default()
        },
        Err(e) => GpuFacts {
            available: false,
            reason: Some(e),
            ..Default::default()
        },
    }
}

pub fn parse_mountinfo(text: &str) -> Vec<(String, String, String)> {
    // /proc/mounts: device mountpoint fstype options dump pass
    let mut out = Vec::new();
    for line in text.lines() {
        let cols: Vec<&str> = line.split_whitespace().collect();
        if cols.len() < 3 {
            continue;
        }
        let dev = unescape_mount(cols[0]);
        let mount = unescape_mount(cols[1]);
        out.push((dev, mount, cols[2].to_string()));
    }
    out
}

fn unescape_mount(s: &str) -> String {
    s.replace("\\040", " ")
        .replace("\\011", "\t")
        .replace("\\012", "\n")
        .replace("\\134", "\\")
}

fn collect_disks() -> Vec<DiskFacts> {
    let text = match fs::read_to_string("/proc/mounts") {
        Ok(t) => t,
        Err(_) => return Vec::new(),
    };
    let mut seen_mounts = std::collections::BTreeSet::new();
    // Overlay and bind mounts repeat the same underlying filesystem under
    // /etc/hosts, /etc/hostname and friends. Collapse identical readings to
    // the first (shortest, usually `/`) mount so the disk list stays readable.
    let mut seen_usage = std::collections::BTreeSet::new();
    let mut disks = Vec::new();
    for (device, mount, fstype) in parse_mountinfo(&text) {
        let real_fs = matches!(
            fstype.as_str(),
            "ext2"
                | "ext3"
                | "ext4"
                | "xfs"
                | "btrfs"
                | "vfat"
                | "f2fs"
                | "jfs"
                | "reiserfs"
                | "zfs"
                | "overlay"
                | "nfs"
                | "nfs4"
                | "cifs"
        );
        if !real_fs || !seen_mounts.insert(mount.clone()) {
            continue;
        }
        if let Some(d) = statvfs_disk(&device, &mount) {
            if seen_usage.insert((d.device.clone(), d.total_bytes, d.used_bytes)) {
                disks.push(d);
            }
        }
    }
    disks.sort_by(|a, b| a.mount.cmp(&b.mount));
    disks
}

fn statvfs_disk(device: &str, mount: &str) -> Option<DiskFacts> {
    use std::ffi::CString;
    use std::os::raw::c_char;
    let c_path = CString::new(mount).ok()?;
    let mut buf: libc::statvfs = unsafe { std::mem::zeroed() };
    let rc = unsafe { libc::statvfs(c_path.as_ptr() as *const c_char, &mut buf) };
    if rc != 0 {
        return None;
    }
    let block_size = if buf.f_frsize > 0 {
        buf.f_frsize as u64
    } else {
        buf.f_bsize as u64
    };
    let total = buf.f_blocks.saturating_mul(block_size);
    let free = buf.f_bfree.saturating_mul(block_size);
    let avail = buf.f_bavail.saturating_mul(block_size);
    let used = total.saturating_sub(free);
    let denom = used + avail;
    let pct = if denom > 0 {
        (used as f64 / denom as f64 * 100.0).clamp(0.0, 100.0)
    } else {
        0.0
    };
    Some(DiskFacts {
        mount: mount.to_string(),
        device: device.to_string(),
        total_bytes: total,
        used_bytes: used,
        pct,
    })
}

pub fn parse_net_dev(text: &str) -> Result<(u64, u64), String> {
    let mut rx_total = 0u64;
    let mut tx_total = 0u64;
    let mut found = false;
    for line in text.lines() {
        let Some((iface, rest)) = line.split_once(':') else {
            continue;
        };
        let iface = iface.trim();
        if iface == "lo" || iface.is_empty() {
            continue;
        }
        let cols: Vec<&str> = rest.split_whitespace().collect();
        if cols.len() < 10 {
            continue;
        }
        let rx: u64 = cols[0]
            .parse()
            .map_err(|_| format!("bad rx bytes for {iface}"))?;
        let tx: u64 = cols[8]
            .parse()
            .map_err(|_| format!("bad tx bytes for {iface}"))?;
        rx_total += rx;
        tx_total += tx;
        found = true;
    }
    if found {
        Ok((rx_total, tx_total))
    } else if text.contains("lo:") {
        Ok((0, 0))
    } else {
        Err("no network interfaces in /proc/net/dev".into())
    }
}

fn read_net_bytes() -> Result<(u64, u64), String> {
    let text =
        fs::read_to_string("/proc/net/dev").map_err(|e| format!("read /proc/net/dev: {e}"))?;
    parse_net_dev(&text)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_nvidia_output_and_missing_values() {
        let g = parse_nvidia_csv("8, 2048, 12288, 38, 34.5, 28\n").unwrap();
        assert!(g.available);
        assert_eq!(g.utilization_pct, Some(8.0));
        assert_eq!(g.vram_used_bytes, Some(2048 * 1_048_576));
        let partial = parse_nvidia_csv("[N/A], 100, 1000, 40, [N/A], [N/A]").unwrap();
        assert_eq!(partial.utilization_pct, None);
        assert_eq!(partial.vram_total_bytes, Some(1000 * 1_048_576));
    }

    #[test]
    fn parses_net_dev_excluding_loopback() {
        let sample = "Inter-|   Receive |  Transmit\n face |bytes packets errs drop fifo frame compressed multicast|bytes packets errs drop fifo colls carrier compressed\n    lo: 999 1 0 0 0 0 0 0 999 1 0 0 0 0 0 0\n  eth0: 1000 10 0 0 0 0 0 0 2000 20 0 0 0 0 0 0\n  eth1: 3000 1 0 0 0 0 0 0 4000 1 0 0 0 0 0 0\n";
        assert_eq!(parse_net_dev(sample).unwrap(), (4000, 6000));
    }

    #[test]
    fn parses_meminfo_style_and_mounts() {
        let mounts = parse_mountinfo("/dev/sda2 / ext4 rw 0 0\n/dev/sda3 /srv\\040data ext4 rw 0 0\ntmpfs /run tmpfs rw 0 0\n");
        assert_eq!(mounts.len(), 3);
        assert_eq!(mounts[1].1, "/srv data");
    }

    #[test]
    fn cpu_percent_uses_deltas_and_handles_zero_delta() {
        let a = CpuTimes {
            total: 100,
            idle: 60,
        };
        let b = CpuTimes {
            total: 200,
            idle: 140,
        };
        assert_eq!(cpu_pct(a, b), Some(20.0));
        assert_eq!(cpu_pct(a, a), None);
    }

    #[test]
    fn host_collector_returns_proc_facts() {
        let mut c = HostCollector::new();
        let data = c.collect();
        assert!(
            data.cpu.pct.is_some(),
            "cpu pct should be available: {:?}",
            data.cpu.error
        );
        assert!(data.memory.ram_pct.is_some());
        assert!(!data.disks.is_empty());
        // Second pass has a meaningful network sample.
        let _ = c.collect();
        let third = c.collect();
        assert!(third.network.available);
    }
}
