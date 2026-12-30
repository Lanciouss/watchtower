//! Bounded, non-blocking network reachability probe for packet loss/latency.
//!
//! Runs a single local `ping` process from a background thread with fixed,
//! validated arguments (never a shell), keeps a bounded rolling window, and
//! degrades to an explicit unavailable state when ICMP is not permitted.

use crate::collector::command::run;
use crate::config::{validate_probe_target, CollectorsConfig};
use crate::model::ProbeFacts;
use std::collections::VecDeque;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Sample {
    Received(u64),
    Failed,
    TimedOut,
}

pub fn compute_facts(
    available: bool,
    reason: Option<String>,
    target: &str,
    window: &[Sample],
    last_latency_ms: Option<u64>,
    last_sample_unix: Option<u64>,
) -> ProbeFacts {
    let mut received = 0u32;
    let mut failed = 0u32;
    let mut timed_out = 0u32;
    for sample in window {
        match sample {
            Sample::Received(_) => received += 1,
            Sample::Failed => failed += 1,
            Sample::TimedOut => timed_out += 1,
        }
    }
    let sent = received + failed + timed_out;
    let loss_pct = if sent > 0 {
        let lost = failed + timed_out;
        Some(((lost as f64 / sent as f64) * 1000.0).round() / 10.0)
    } else {
        None
    };
    ProbeFacts {
        available,
        reason,
        target: target.to_string(),
        sent,
        received,
        failed,
        timed_out,
        loss_pct,
        latency_ms: last_latency_ms,
        last_sample_unix,
    }
}

pub fn parse_ping_success(stdout: &str) -> Option<u64> {
    let idx = stdout.find("time=")?;
    let rest = &stdout[idx + 5..];
    let num: String = rest
        .chars()
        .take_while(|c| c.is_ascii_digit() || *c == '.')
        .collect();
    num.parse::<f64>().ok().map(|v| v.max(0.0).round() as u64)
}

fn is_permission_error(text: &str) -> bool {
    let lower = text.to_ascii_lowercase();
    lower.contains("operation not permitted")
        || lower.contains("permission denied")
        || lower.contains("socket: permission")
        || lower.contains("not permitted")
        || lower.contains("cap_net_raw")
}

fn failure_reason(err: &str) -> Option<String> {
    let lower = err.to_ascii_lowercase();
    if lower.contains("not installed") || lower.contains("failed to start") {
        Some(err.to_string())
    } else if is_permission_error(err) {
        Some("ICMP probe not permitted for this user".into())
    } else {
        None
    }
}

fn probe_once(target: &str, timeout_ms: u64) -> ProbeOutcome {
    if let Err(e) = validate_probe_target(target) {
        return ProbeOutcome::Unavailable(e);
    }
    let wait_secs = timeout_ms.div_ceil(1000).max(1).to_string();
    let args = ["-n", "-c", "1", "-W", wait_secs.as_str(), target];
    let overall = Duration::from_millis(timeout_ms.saturating_add(250));
    match run("ping", &args, overall) {
        Ok(out) => {
            let combined = format!("{}\n{}", out.stdout, out.stderr);
            if out.success {
                match parse_ping_success(&out.stdout) {
                    Some(ms) => ProbeOutcome::Received(ms),
                    None => ProbeOutcome::Received(0),
                }
            } else if is_permission_error(&combined) {
                ProbeOutcome::Unavailable("ICMP probe not permitted for this user".into())
            } else if combined.to_ascii_lowercase().contains("unreachable") {
                ProbeOutcome::Failed
            } else {
                ProbeOutcome::TimedOut
            }
        }
        Err(e) => {
            if let Some(reason) = failure_reason(&e) {
                ProbeOutcome::Unavailable(reason)
            } else if e.to_ascii_lowercase().contains("timed out") {
                ProbeOutcome::TimedOut
            } else {
                ProbeOutcome::Unavailable(e)
            }
        }
    }
}

enum ProbeOutcome {
    Received(u64),
    Failed,
    TimedOut,
    Unavailable(String),
}

pub struct ProbeHandle {
    shared: Arc<Mutex<ProbeFacts>>,
    stop: Arc<AtomicBool>,
}

impl ProbeHandle {
    pub fn start(cfg: &CollectorsConfig) -> Self {
        let initial = if !cfg.net_probe_enabled {
            ProbeFacts {
                available: false,
                reason: Some("network probe disabled in config".into()),
                target: cfg.net_probe_target.clone(),
                ..Default::default()
            }
        } else {
            ProbeFacts {
                available: true,
                reason: None,
                target: cfg.net_probe_target.clone(),
                ..Default::default()
            }
        };
        let shared = Arc::new(Mutex::new(initial));
        let stop = Arc::new(AtomicBool::new(false));
        if cfg.net_probe_enabled {
            let shared_bg = shared.clone();
            let stop_bg = stop.clone();
            let target = cfg.net_probe_target.clone();
            let interval = Duration::from_secs(cfg.net_probe_interval_secs.max(1));
            let timeout_ms = cfg.net_probe_timeout_ms;
            let max_window = cfg.net_probe_window.max(1) as usize;
            std::thread::spawn(move || {
                let mut window: VecDeque<Sample> = VecDeque::new();
                let mut last_latency: Option<u64> = None;
                let mut last_sample_unix: Option<u64> = None;
                let mut available = true;
                let mut reason: Option<String> = None;
                while !stop_bg.load(Ordering::Relaxed) {
                    if available {
                        match probe_once(&target, timeout_ms) {
                            ProbeOutcome::Received(ms) => {
                                window.push_back(Sample::Received(ms));
                                last_latency = Some(ms);
                                last_sample_unix = Some(unix_now());
                            }
                            ProbeOutcome::Failed => {
                                window.push_back(Sample::Failed);
                                last_sample_unix = Some(unix_now());
                            }
                            ProbeOutcome::TimedOut => {
                                window.push_back(Sample::TimedOut);
                                last_sample_unix = Some(unix_now());
                            }
                            ProbeOutcome::Unavailable(r) => {
                                available = false;
                                reason = Some(r);
                            }
                        }
                        while window.len() > max_window {
                            window.pop_front();
                        }
                        if available {
                            let samples: Vec<Sample> = window.iter().copied().collect();
                            if let Ok(mut guard) = shared_bg.lock() {
                                *guard = compute_facts(
                                    true,
                                    None,
                                    &target,
                                    &samples,
                                    last_latency,
                                    last_sample_unix,
                                );
                            }
                        }
                    }
                    if !available {
                        if let Ok(mut guard) = shared_bg.lock() {
                            let samples: Vec<Sample> = window.iter().copied().collect();
                            *guard = compute_facts(
                                false,
                                reason.clone(),
                                &target,
                                &samples,
                                last_latency,
                                last_sample_unix,
                            );
                        }
                    }
                    let deadline = std::time::Instant::now() + interval;
                    while !stop_bg.load(Ordering::Relaxed) && std::time::Instant::now() < deadline {
                        std::thread::sleep(Duration::from_millis(100));
                    }
                }
            });
        }
        Self { shared, stop }
    }

    pub fn facts(&self) -> ProbeFacts {
        self.shared.lock().map(|g| g.clone()).unwrap_or_default()
    }
}

impl Drop for ProbeHandle {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
    }
}

fn unix_now() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn loss_and_latency_are_computed_from_completed_samples() {
        let window = [
            Sample::Received(18),
            Sample::Received(22),
            Sample::TimedOut,
            Sample::Received(20),
            Sample::Failed,
        ];
        let facts = compute_facts(true, None, "1.1.1.1", &window, Some(20), Some(100));
        assert_eq!(facts.sent, 5);
        assert_eq!(facts.received, 3);
        assert_eq!(facts.failed, 1);
        assert_eq!(facts.timed_out, 1);
        assert_eq!(facts.lost(), 2);
        assert_eq!(facts.loss_pct, Some(40.0));
        assert_eq!(facts.latency_ms, Some(20));
        assert!(facts.has_samples());
    }

    #[test]
    fn empty_window_is_honest_pending_not_zero_loss() {
        let facts = compute_facts(true, None, "1.1.1.1", &[], None, None);
        assert!(!facts.has_samples());
        assert_eq!(facts.loss_pct, None);
        assert_eq!(facts.latency_ms, None);
        let unavailable = compute_facts(
            false,
            Some("ICMP probe not permitted".into()),
            "1.1.1.1",
            &[],
            None,
            None,
        );
        assert!(!unavailable.available);
        assert!(unavailable.reason.is_some());
    }

    #[test]
    fn parses_ping_latency() {
        assert_eq!(
            parse_ping_success("64 bytes from 1.1.1.1: icmp_seq=1 ttl=57 time=18.4 ms"),
            Some(18)
        );
        assert_eq!(parse_ping_success("no timing field"), None);
    }

    #[test]
    fn disabled_probe_reports_unavailable_without_spawning() {
        let cfg = CollectorsConfig {
            net_probe_enabled: false,
            ..Default::default()
        };
        let handle = ProbeHandle::start(&cfg);
        let facts = handle.facts();
        assert!(!facts.available);
        assert!(facts.reason.is_some());
        assert!(!facts.has_samples());
    }
}
