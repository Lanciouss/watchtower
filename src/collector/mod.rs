//! Collector orchestration: one read-only pass produces a `Snapshot`.

pub mod command;
pub mod docker;
pub mod host;
pub mod probe;
pub mod probes;
pub mod security;
pub mod systemd;

use crate::activity::ActivityLog;
use crate::baseline::Baseline;
use crate::collector::probe::ProbeHandle;
use crate::config::Config;
use crate::http::get_tcp;
use crate::model::*;
use std::collections::HashMap;
use std::ffi::CStr;
use std::time::{Duration, Instant};

/// Plain loopback HTTP check returning status, latency and any transport error.
pub fn http_probe(url: &str, timeout: Duration) -> HttpProbe {
    let started = Instant::now();
    match get_tcp(url, &[], timeout) {
        Ok(resp) => HttpProbe {
            status_code: Some(resp.status),
            latency_ms: Some(started.elapsed().as_millis() as u64),
            error: None,
        },
        Err(e) => HttpProbe {
            status_code: None,
            latency_ms: None,
            error: Some(e),
        },
    }
}

pub struct Collector {
    cfg: Config,
    host: host::HostCollector,
    docker_cache: docker::DockerRuntimeCache,
    ollama_loaded_since: HashMap<String, u64>,
    last_security_unix: Option<u64>,
    cached_security: Option<SecurityFacts>,
    last_systemd_unix: Option<u64>,
    cached_systemd: Option<SystemdFacts>,
    probe: Option<ProbeHandle>,
    persist_activity: bool,
    seq: u64,
}

impl Collector {
    pub fn new(cfg: Config) -> Self {
        Self {
            cfg,
            host: host::HostCollector::new(),
            docker_cache: docker::DockerRuntimeCache::default(),
            ollama_loaded_since: HashMap::new(),
            last_security_unix: None,
            cached_security: None,
            last_systemd_unix: None,
            cached_systemd: None,
            probe: None,
            persist_activity: true,
            seq: 0,
        }
    }

    pub fn config(&self) -> &Config {
        &self.cfg
    }

    pub fn config_mut(&mut self) -> &mut Config {
        &mut self.cfg
    }

    /// Force the next pass to re-run the slower security checks.
    pub fn invalidate_security(&mut self) {
        self.last_security_unix = None;
    }

    pub fn invalidate_systemd(&mut self) {
        self.last_systemd_unix = None;
    }

    pub fn collect(&mut self, now: u64) -> Snapshot {
        self.seq += 1;
        let probe = self
            .probe
            .get_or_insert_with(|| ProbeHandle::start(&self.cfg.collectors));
        let security_due = match (self.last_security_unix, &self.cached_security) {
            (Some(last), Some(_)) => {
                now < last || now.saturating_sub(last) >= self.cfg.security_refresh_secs
            }
            _ => true,
        };
        let systemd_due = match (self.last_systemd_unix, &self.cached_systemd) {
            (Some(last), Some(_)) => {
                now < last || now.saturating_sub(last) >= self.cfg.systemd_refresh_secs
            }
            _ => true,
        };
        let cfg = &self.cfg;
        let host_collector = &mut self.host;
        let docker_cache = &mut self.docker_cache;
        // Host, Docker, security and systemd collection are independent. Run
        // them together so the slowest probe sets startup latency instead of
        // every phase waiting in line behind the others.
        let (host_data, docker_facts, new_security, new_systemd) = std::thread::scope(|scope| {
            let docker_handle = scope.spawn(|| {
                docker::collect_cached(&cfg.collectors, &cfg.services, docker_cache, now)
            });
            let security_handle =
                scope.spawn(|| security_due.then(|| security::collect_security(cfg)));
            let systemd_handle = scope.spawn(|| systemd_due.then(|| systemd::collect_systemd(cfg)));
            let host_data = host_collector.collect();
            let docker_facts = docker_handle
                .join()
                .expect("docker collector thread panicked");
            let new_security = security_handle
                .join()
                .expect("security collector thread panicked");
            let new_systemd = systemd_handle
                .join()
                .expect("systemd collector thread panicked");
            (host_data, docker_facts, new_security, new_systemd)
        });
        let mut host_data = host_data;
        host_data.network.probe = probe.facts();
        let gpu_vram_total = if host_data.gpu.available {
            host_data.gpu.vram_total_bytes
        } else {
            None
        };
        if let Some(mut facts) = new_security {
            if let Err(e) = apply_baseline(&self.cfg, &mut facts, now) {
                facts.ports_available = false;
                facts.ports_error = Some(format!("baseline: {e}"));
                facts.sessions.iter_mut().for_each(|s| s.is_new = false);
            }
            self.cached_security = Some(facts);
            self.last_security_unix = Some(now);
        }
        if let Some(facts) = new_systemd {
            self.cached_systemd = Some(facts);
            self.last_systemd_unix = Some(now);
        }
        let security = self.cached_security.clone().unwrap_or_default();
        let systemd = self.cached_systemd.clone().unwrap_or_default();
        let ollama = probes::collect_ollama(
            &self.cfg.collectors,
            gpu_vram_total,
            &mut self.ollama_loaded_since,
            now,
        );
        // The n8n execution/runs card was removed from Services. Do not keep
        // polling the n8n executions API in the background; n8n still appears
        // as an ordinary Docker container with its configured HTTP health probe.
        let n8n = N8nFacts {
            enabled: self.cfg.collectors.n8n_enabled,
            available: false,
            reason: Some(
                "execution polling disabled; n8n container monitoring remains active".into(),
            ),
            window_hours: self.cfg.collectors.n8n_window_hours.max(1),
            stuck_after_mins: self.cfg.collectors.n8n_stuck_after_mins.max(1),
            ..Default::default()
        };
        let ngrok = probes::collect_ngrok(&self.cfg.collectors);
        let backup = probes::collect_backup(&self.cfg.collectors);

        let mut snapshot = Snapshot {
            schema: SCHEMA_VERSION,
            seq: self.seq,
            hostname: hostname(),
            collected_at_unix: now,
            uptime_secs: read_uptime(),
            cpu: host_data.cpu,
            memory: host_data.memory,
            gpu: host_data.gpu,
            disks: host_data.disks,
            network: host_data.network,
            docker: docker_facts,
            ollama,
            n8n,
            ngrok,
            security,
            backup,
            activity: Vec::new(),
            systemd,
        };
        if self.persist_activity {
            let path = self.cfg.activity_path();
            let mut log = ActivityLog::load(&path);
            let health = crate::logic::evaluate(&snapshot, &self.cfg, now);
            if log.observe(&snapshot, &health, now) {
                let _ = log.save();
            }
            snapshot.activity = log.home_events();
        }
        snapshot
    }
}

/// Apply the persisted baseline. On the very first run the current ports and
/// sessions become the baseline and are saved, so fresh installs do not page
/// on everything that already listens.
pub fn apply_baseline(cfg: &Config, facts: &mut SecurityFacts, now: u64) -> Result<(), String> {
    let path = cfg.baseline_path();
    match Baseline::load(&path)? {
        Some(base) => base.apply(facts),
        None => {
            let base = Baseline::from_security(facts, now);
            base.save(&path)?;
            base.apply(facts);
        }
    }
    Ok(())
}

/// Re-collect security facts and accept them as the new baseline. Used by
/// `watchtower baseline accept`; the TUI applies the same struct directly.
pub fn accept_baseline_now(cfg: &Config, now: u64) -> Result<Baseline, String> {
    let mut facts = security::collect_security(cfg);
    let base = Baseline::from_security(&facts, now);
    base.save(&cfg.baseline_path())?;
    base.apply(&mut facts);
    Ok(base)
}

pub fn hostname() -> String {
    if let Ok(text) = std::fs::read_to_string("/proc/sys/kernel/hostname") {
        let t = text.trim();
        if !t.is_empty() {
            return t.to_string();
        }
    }
    let mut buf = [0u8; 256];
    let rc = unsafe { libc::gethostname(buf.as_mut_ptr() as *mut libc::c_char, buf.len()) };
    if rc == 0 {
        if let Ok(s) = CStr::from_bytes_until_nul(&buf) {
            let t = s.to_string_lossy().trim().to_string();
            if !t.is_empty() {
                return t;
            }
        }
    }
    std::env::var("HOSTNAME")
        .ok()
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| "unknown-host".into())
}

pub fn read_uptime() -> Option<u64> {
    let text = std::fs::read_to_string("/proc/uptime").ok()?;
    let first = text.split_whitespace().next()?;
    first.parse::<f64>().ok().map(|v| v.max(0.0) as u64)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::Config;

    #[test]
    fn live_collector_builds_a_coherent_snapshot() {
        let cfg = Config::default();
        let mut collector = Collector::new(cfg);
        let now = 1_800_000_000u64;
        let snap = collector.collect(now);
        assert_eq!(snap.seq, 1);
        assert_eq!(snap.collected_at_unix, now);
        assert!(!snap.hostname.is_empty());
        assert!(snap.cpu.pct.is_some(), "cpu should come from /proc/stat");
        assert!(snap.memory.ram_pct.is_some());
        assert!(!snap.disks.is_empty());
        // On a host with no Docker socket, Docker must be explicitly unavailable.
        if !snap.docker.available {
            assert!(snap.docker.reason.is_some());
        }
        let second = collector.collect(now + 2);
        assert_eq!(second.seq, 2);
        assert!(second.network.available);
    }

    #[test]
    fn baseline_is_created_once_and_detects_a_new_port() {
        let dir =
            std::env::temp_dir().join(format!("watchtower-collector-test-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let mut cfg = Config::default();
        cfg.collectors.baseline_path = Some(dir.join("baseline.json").display().to_string());
        let mut facts = SecurityFacts {
            ports_available: true,
            ports: vec![PortFacts {
                port: 22,
                protocol: "tcp".into(),
                bind: "0.0.0.0".into(),
                process: Some("sshd".into()),
                is_new: false,
            }],
            sessions_available: true,
            sessions: vec![SessionFacts {
                user: "seaf".into(),
                terminal: "tty1".into(),
                remote: None,
                since: "08:00".into(),
                is_new: false,
            }],
            ..Default::default()
        };
        apply_baseline(&cfg, &mut facts, 100).unwrap();
        assert!(!facts.ports[0].is_new);
        assert!(cfg.baseline_path().exists());

        let mut later = facts.clone();
        later.ports.push(PortFacts {
            port: 3000,
            protocol: "tcp".into(),
            bind: "0.0.0.0".into(),
            process: None,
            is_new: false,
        });
        apply_baseline(&cfg, &mut later, 200).unwrap();
        assert!(later.ports.iter().find(|p| p.port == 3000).unwrap().is_new);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn http_probe_surfaces_connection_refused() {
        let probe = http_probe("http://127.0.0.1:1/", Duration::from_millis(300));
        assert!(probe.error.is_some());
        assert!(probe.status_code.is_none());
    }
}
