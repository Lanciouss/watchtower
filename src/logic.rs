//! Pure health evaluation: facts + thresholds + time -> user-facing verdicts.
//!
//! Order is deliberate and tested: stale overrides everything, then fire,
//! then warning, otherwise good.

use crate::config::{Config, Thresholds};
use crate::model::*;
use crate::util::{gib_label, heartbeat_label};
use serde::{Deserialize, Serialize};

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct LoadState {
    pub level: u8,
    pub label: String,
    pub note: String,
    /// Seconds per full beam rotation. Zero means hold the scene still.
    pub spin_secs: f64,
    pub tone: Tone,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Verdict {
    pub label: String,
    pub tone: Tone,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct ServiceSummary {
    pub tone: Tone,
    pub text: String,
    pub running: usize,
    pub total: usize,
    pub off: usize,
    pub crashed: usize,
    pub degraded: usize,
    pub unhealthy: usize,
    pub busy: usize,
    pub slow: usize,
    pub restarts: u32,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct SecuritySummary {
    pub tone: Tone,
    pub text: String,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Health {
    pub tone: Tone,
    pub stale: bool,
    pub age_secs: u64,
    pub reason: String,
    pub load: LoadState,
    pub service_summary: ServiceSummary,
    pub ollama: Verdict,
    pub ngrok: Verdict,
    pub security_summary: SecuritySummary,
    pub fire_reasons: Vec<String>,
    pub warn_reasons: Vec<String>,
    pub scene_note: String,
}

impl Health {
    pub fn status(&self) -> &'static str {
        self.tone.status_label()
    }

    pub fn is_live(&self) -> bool {
        !self.stale
    }
}

pub fn tone_for_pct(value: Option<f64>, warn: f64, fire: f64, stale: bool) -> Tone {
    if stale {
        return Tone::Stale;
    }
    match value {
        Some(v) if v >= fire => Tone::Fire,
        Some(v) if v >= warn => Tone::Warn,
        _ => Tone::Good,
    }
}

/// Evaluate freshness first. When stale, we evaluate a copy as if fresh only
/// to describe the last known readings; the returned tone stays Stale.
pub fn evaluate(snapshot: &Snapshot, cfg: &Config, now_unix: u64) -> Health {
    let t = &cfg.thresholds;
    let age = now_unix.saturating_sub(snapshot.collected_at_unix);
    if age > t.stale_after_secs {
        let mut last_known = snapshot.clone();
        last_known.collected_at_unix = now_unix;
        let fresh = evaluate_fresh(&last_known, cfg, now_unix);
        let summary = stale_service_summary(snapshot, cfg, age);
        // Design Critic: Ollama stale verdict is simply LAST KNOWN; ngrok
        // distinguishes LAST KNOWN · UP from LAST KNOWN. Both helpers below
        // derive that from real availability, never from fabricated state.
        let ollama = ollama_verdict(&snapshot.ollama, t, true);
        let ngrok = ngrok_verdict(&snapshot.ngrok, t, true);
        let sec_text = format!("STALE · LAST KNOWN · {}", fresh.security_summary.text);
        return Health {
            tone: Tone::Stale,
            stale: true,
            age_secs: age,
            reason: format!(
                "No heartbeat for {}s. Last known: {}. Actions are paused.",
                age,
                fresh.reason.trim_end_matches('.')
            ),
            load: LoadState {
                level: 0,
                label: "UNKNOWN".into(),
                note: "heartbeat overdue · last known readings only".into(),
                spin_secs: 0.0,
                tone: Tone::Stale,
            },
            service_summary: summary,
            ollama,
            ngrok,
            security_summary: SecuritySummary {
                tone: Tone::Stale,
                text: sec_text,
            },
            fire_reasons: fresh.fire_reasons,
            warn_reasons: fresh.warn_reasons,
            scene_note: "lamp dark, fog over last known waters".into(),
        };
    }
    evaluate_fresh(snapshot, cfg, now_unix)
}

fn push_resource(
    fires: &mut Vec<String>,
    warns: &mut Vec<String>,
    load_tone: &mut Tone,
    load_note: &mut String,
    tone: Tone,
    reason: String,
    load_reason: String,
) {
    match tone {
        Tone::Fire => {
            fires.push(reason);
            if *load_tone != Tone::Fire {
                *load_tone = Tone::Fire;
                *load_note = load_reason;
            }
        }
        Tone::Warn => {
            warns.push(reason);
            if *load_tone == Tone::Good {
                *load_tone = Tone::Warn;
                *load_note = load_reason;
            }
        }
        _ => {}
    }
}

fn evaluate_fresh(snapshot: &Snapshot, cfg: &Config, now_unix: u64) -> Health {
    let t = &cfg.thresholds;
    let age = now_unix.saturating_sub(snapshot.collected_at_unix);
    let mut fires: Vec<String> = Vec::new();
    let mut warns: Vec<String> = Vec::new();
    let mut load_tone = Tone::Good;
    let mut load_note = String::new();

    // Resource metrics. Overall severity and load state come from the same facts.
    macro_rules! resource {
        ($tone:expr, $reason:expr, $load_reason:expr) => {
            push_resource(
                &mut fires,
                &mut warns,
                &mut load_tone,
                &mut load_note,
                $tone,
                $reason,
                $load_reason,
            )
        };
    }
    if let (Some(pct), Some(cores)) = (snapshot.cpu.pct, snapshot.cpu.cores) {
        let tone = tone_for_pct(Some(pct), t.cpu_warn, t.cpu_fire, false);
        let load = snapshot
            .cpu
            .load1
            .map(|l| format!(", load {l:.2}"))
            .unwrap_or_default();
        let temp = snapshot
            .cpu
            .temp_c
            .map(|c| format!(", {c:.0}°C"))
            .unwrap_or_default();
        let context = format!("{cores} cores{load}{temp}");
        match tone {
            Tone::Fire => resource!(
                Tone::Fire,
                format!("CPU is at {pct:.0}%. {context}."),
                format!("CPU at {pct:.0}%")
            ),
            Tone::Warn => resource!(
                Tone::Warn,
                format!("CPU is high at {pct:.0}%. {context}."),
                format!("CPU at {pct:.0}%")
            ),
            _ => {}
        }
    } else if let Some(err) = &snapshot.cpu.error {
        warns.push(format!("CPU metrics unavailable: {err}"));
    }
    if let Some(pct) = snapshot.gpu.vram_pct() {
        let tone = tone_for_pct(Some(pct), t.vram_warn, t.vram_fire, false);
        match tone {
            Tone::Fire => resource!(
                Tone::Fire,
                format!("GPU memory is at {pct:.0}%."),
                format!("VRAM at {pct:.0}%")
            ),
            Tone::Warn => resource!(
                Tone::Warn,
                format!("GPU memory is high at {pct:.0}%."),
                format!("VRAM at {pct:.0}%")
            ),
            _ => {}
        }
    }
    if let Some(pct) = snapshot.gpu.utilization_pct {
        let tone = tone_for_pct(Some(pct), t.gpu_warn, t.gpu_fire, false);
        match tone {
            Tone::Fire => resource!(
                Tone::Fire,
                format!("GPU is at {pct:.0}%."),
                format!("GPU at {pct:.0}%")
            ),
            Tone::Warn => resource!(
                Tone::Warn,
                format!("GPU is busy at {pct:.0}%."),
                format!("GPU at {pct:.0}%")
            ),
            _ => {}
        }
    }
    if let Some(pct) = snapshot.memory.ram_pct {
        let tone = tone_for_pct(Some(pct), t.ram_warn, t.ram_fire, false);
        let used = snapshot.memory.ram_used_bytes.unwrap_or(0);
        let total = snapshot.memory.ram_total_bytes.unwrap_or(0);
        let note = format!("{:.1} / {} used", gib(used), gib_label(total));
        match tone {
            Tone::Fire => resource!(
                Tone::Fire,
                format!("RAM is at {pct:.0}% ({note})."),
                format!("RAM at {pct:.0}%")
            ),
            Tone::Warn => resource!(
                Tone::Warn,
                format!("RAM is high at {pct:.0}% ({note})."),
                format!("RAM at {pct:.0}%")
            ),
            _ => {}
        }
    }
    if let Some(pct) = snapshot.memory.swap_pct {
        let tone = tone_for_pct(Some(pct), t.swap_warn, t.swap_fire, false);
        match tone {
            Tone::Fire => resource!(
                Tone::Fire,
                format!("Swap is at {pct:.0}%."),
                format!("swap at {pct:.0}%")
            ),
            Tone::Warn => resource!(
                Tone::Warn,
                format!("Swap is high at {pct:.0}%."),
                format!("swap at {pct:.0}%")
            ),
            _ => {}
        }
    }
    if let Some(err) = &snapshot.memory.error {
        warns.push(format!("Memory metrics unavailable: {err}"));
    }
    for d in &snapshot.disks {
        let tone = tone_for_pct(Some(d.pct), t.disk_warn, t.disk_fire, false);
        let name = if d.mount == "/" {
            "Root disk".to_string()
        } else {
            format!("Disk {}", d.mount)
        };
        match tone {
            Tone::Fire => resource!(
                Tone::Fire,
                format!("{name} is {:.0}% full.", d.pct),
                format!("{} at {:.0}%", d.mount, d.pct)
            ),
            Tone::Warn => resource!(
                Tone::Warn,
                format!("{name} is {:.0}% full.", d.pct),
                format!("{} at {:.0}%", d.mount, d.pct)
            ),
            _ => {}
        }
    }

    // Services, probes, security and backups have their own summaries and
    // panels. Home status is strictly about host compute and memory/storage,
    // so an intentionally stopped or missing container (for example Ollama)
    // never turns the resource verdict ON FIRE on its own.
    let service_summary = service_summary(snapshot, &cfg.thresholds);
    let ollama = ollama_verdict(&snapshot.ollama, t, false);
    let ngrok = ngrok_verdict(&snapshot.ngrok, t, false);
    let security_summary = evaluate_security(snapshot, cfg, now_unix);

    let tone = if !fires.is_empty() {
        Tone::Fire
    } else if !warns.is_empty() {
        Tone::Warn
    } else {
        Tone::Good
    };
    let reason = if tone == Tone::Good {
        "Nothing needs you. Compute and memory/storage are comfortably within thresholds."
            .to_string()
    } else if tone == Tone::Fire {
        join_reasons(&fires)
    } else {
        join_reasons(&warns)
    };
    let (load, _) = load_state(load_tone, &load_note);
    let scene_note = match tone {
        Tone::Good => "beam turning slow, calm sea",
        Tone::Warn => "clouds gathering, beam turning faster",
        Tone::Fire => "flames on the tower, beam racing",
        Tone::Stale => "lamp dark, fog over last known waters",
    }
    .to_string();
    Health {
        tone,
        stale: false,
        age_secs: age,
        reason,
        load,
        service_summary,
        ollama,
        ngrok,
        security_summary,
        fire_reasons: fires,
        warn_reasons: warns,
        scene_note,
    }
}

fn join_reasons(items: &[String]) -> String {
    let take = items.len().min(4);
    let cleaned: Vec<String> = items
        .iter()
        .take(take)
        .map(|item| item.trim().trim_end_matches('.').to_string())
        .collect();
    let mut s = String::new();
    for (i, clean) in cleaned.iter().enumerate() {
        if i == 0 {
            s.push_str(clean);
        } else if take == 2 {
            s.push_str(" and ");
            s.push_str(clean);
        } else if i + 1 == take {
            s.push_str(", and ");
            s.push_str(clean);
        } else {
            s.push_str(". ");
            s.push_str(clean);
        }
    }
    if take > 0 {
        s.push('.');
    }
    if items.len() > take {
        s.push_str(&format!(" (+{} more)", items.len() - take));
    }
    s
}

fn load_state(tone: Tone, note: &str) -> (LoadState, ()) {
    match tone {
        Tone::Good => (
            LoadState {
                level: 0,
                label: "NORMAL".into(),
                note: "within resource thresholds".into(),
                spin_secs: 5.2,
                tone: Tone::Good,
            },
            (),
        ),
        Tone::Warn => (
            LoadState {
                level: 1,
                label: "HANDLING HEAVY LOAD".into(),
                note: if note.is_empty() {
                    "resources are working hard".into()
                } else {
                    note.into()
                },
                spin_secs: 3.0,
                tone: Tone::Warn,
            },
            (),
        ),
        Tone::Fire => (
            LoadState {
                level: 2,
                label: "UNDER PRESSURE".into(),
                note: if note.is_empty() {
                    "resources are under pressure".into()
                } else {
                    note.into()
                },
                spin_secs: 1.4,
                tone: Tone::Fire,
            },
            (),
        ),
        Tone::Stale => (
            LoadState {
                level: 0,
                label: "UNKNOWN".into(),
                note: "heartbeat overdue · last known readings only".into(),
                spin_secs: 0.0,
                tone: Tone::Stale,
            },
            (),
        ),
    }
}

pub fn service_summary(snapshot: &Snapshot, t: &Thresholds) -> ServiceSummary {
    let mut s = ServiceSummary::default();
    for c in &snapshot.docker.containers {
        s.total += 1;
        s.restarts += c.restarts;
        if c.state == "restarting" {
            s.busy += 1;
            continue;
        }
        if !c.is_running() {
            if c.expected_running {
                s.crashed += 1;
            } else {
                s.off += 1;
            }
            continue;
        }
        s.running += 1;
        let mut bad = false;
        if c.health == "unhealthy" {
            s.unhealthy += 1;
            bad = true;
        } else if c.health == "degraded" || c.health == "starting" {
            s.degraded += 1;
        }
        if let Some(http) = &c.http {
            if !http.ok() || http.error.is_some() {
                if !bad {
                    s.unhealthy += 1;
                }
            } else if let Some(ms) = http.latency_ms {
                if ms >= t.http_slow_ms {
                    s.slow += 1;
                }
            }
        }
    }
    if !snapshot.docker.available {
        s.tone = if snapshot.docker.enabled {
            Tone::Warn
        } else {
            Tone::Good
        };
        s.text = if snapshot.docker.enabled {
            format!(
                "Docker unavailable · {}",
                snapshot
                    .docker
                    .reason
                    .as_deref()
                    .unwrap_or("collector unavailable")
            )
        } else {
            "Docker monitoring disabled".into()
        };
        return s;
    }
    s.tone = if s.unhealthy > 0 || s.crashed > 0 {
        Tone::Fire
    } else if s.degraded > 0 || s.busy > 0 || s.slow > 0 {
        Tone::Warn
    } else {
        Tone::Good
    };
    let mut parts: Vec<String> = vec![format!("{} / {} containers up", s.running, s.total)];
    if s.off > 0 {
        parts.push(format!("{} off", s.off));
    }
    if s.crashed > 0 {
        parts.push(format!("{} offline", s.crashed));
    }
    if s.degraded > 0 {
        parts.push(format!("{} degraded", s.degraded));
    }
    if s.unhealthy > 0 {
        parts.push(format!("{} unhealthy", s.unhealthy));
    }
    if s.busy > 0 {
        parts.push(format!("{} restarting", s.busy));
    }
    if s.slow > 0 {
        parts.push(format!("{} slow HTTP check", s.slow));
    }
    let word = if s.restarts == 1 {
        "restart"
    } else {
        "restarts"
    };
    parts.push(format!("{} {}", s.restarts, word));

    s.text = parts.join(", ");
    s
}

fn stale_service_summary(snapshot: &Snapshot, cfg: &Config, age: u64) -> ServiceSummary {
    let mut s = service_summary(snapshot, &cfg.thresholds);
    s.tone = Tone::Stale;
    if snapshot.docker.enabled && !snapshot.docker.available {
        s.text = "STALE · LAST KNOWN · Docker unavailable · actions paused".to_string();
    } else {
        s.text = format!(
            "STALE · LAST KNOWN {} / {} were up, {} off, {} {} · not refreshed for {}s · actions paused",
            s.running,
            s.total,
            s.off,
            s.restarts,
            if s.restarts == 1 { "restart" } else { "restarts" },
            age
        );
    }
    s
}

pub fn ollama_verdict(o: &OllamaFacts, t: &Thresholds, stale: bool) -> Verdict {
    if stale {
        return Verdict {
            label: "LAST KNOWN".into(),
            tone: Tone::Stale,
        };
    }
    if !o.enabled {
        return Verdict {
            label: "NOT CONFIGURED".into(),
            tone: Tone::Stale,
        };
    }
    if !o.available {
        return Verdict {
            label: "UNAVAILABLE".into(),
            tone: Tone::Stale,
        };
    }
    if let Some(pct) = o.vram_pct() {
        if pct >= t.ollama_vram_fire {
            return Verdict {
                label: "VRAM CRITICAL".into(),
                tone: Tone::Fire,
            };
        }
        if pct >= t.ollama_vram_warn {
            return Verdict {
                label: "VRAM HIGH".into(),
                tone: Tone::Warn,
            };
        }
    }
    if o.response_ms
        .map(|ms| ms >= t.ollama_slow_ms)
        .unwrap_or(false)
    {
        return Verdict {
            label: "SLOW ANSWERS".into(),
            tone: Tone::Warn,
        };
    }
    Verdict {
        label: "HEALTHY".into(),
        tone: Tone::Good,
    }
}

pub fn ngrok_verdict(g: &NgrokFacts, t: &Thresholds, stale: bool) -> Verdict {
    if stale {
        let fresh = ngrok_verdict(g, t, false);
        let label = if fresh.label == "UP" || fresh.label == "UP · WATCH" {
            "LAST KNOWN · UP"
        } else if g.enabled && g.available {
            "LAST KNOWN"
        } else {
            &fresh.label
        };
        return Verdict {
            label: label.to_string(),
            tone: Tone::Stale,
        };
    }
    if !g.enabled {
        return Verdict {
            label: "NOT CONFIGURED".into(),
            tone: Tone::Stale,
        };
    }
    if !g.available {
        return Verdict {
            label: "UNAVAILABLE".into(),
            tone: Tone::Stale,
        };
    }
    if g.tunnels == 0 {
        return Verdict {
            label: "DOWN".into(),
            tone: Tone::Fire,
        };
    }
    if let Some(rate) = g.error_rate_pct() {
        if rate >= t.ngrok_error_rate_fire {
            return Verdict {
                label: "ERROR SPIKE".into(),
                tone: Tone::Fire,
            };
        }
        if rate >= t.ngrok_error_rate_warn {
            return Verdict {
                label: "UP · WATCH".into(),
                tone: Tone::Warn,
            };
        }
    }
    Verdict {
        label: "UP".into(),
        tone: Tone::Good,
    }
}

pub fn sorted_sessions(security: &SecurityFacts, stale: bool) -> Vec<SessionFacts> {
    let mut rows = security.sessions.clone();
    rows.sort_by_key(|s| {
        let active_new = s.is_new && !stale;
        let root_remote = s.is_remote_root();
        let bucket = if active_new && root_remote {
            0
        } else if active_new {
            1
        } else if root_remote {
            2
        } else {
            3
        };
        (bucket, s.user.clone(), s.terminal.clone(), s.since.clone())
    });
    rows
}

pub fn active_new_sessions(security: &SecurityFacts, stale: bool) -> usize {
    if stale {
        0
    } else {
        security.sessions.iter().filter(|s| s.is_new).count()
    }
}

pub fn new_ports(security: &SecurityFacts, stale: bool) -> Vec<&PortFacts> {
    if stale {
        Vec::new()
    } else {
        security.ports.iter().filter(|p| p.is_new).collect()
    }
}

fn evaluate_security(snapshot: &Snapshot, cfg: &Config, now_unix: u64) -> SecuritySummary {
    let sec = &snapshot.security;
    let t = &cfg.thresholds;
    let mut sec_fires: Vec<String> = Vec::new();
    let mut sec_warns: Vec<String> = Vec::new();

    // Access control checks that cannot run are not silently treated as clean.
    if !sec.ssh_available {
        sec_warns.push(format!(
            "SSH login audit unavailable: {}",
            sec.ssh_error.as_deref().unwrap_or("journal unavailable")
        ));
    } else if let Some(count) = sec.ssh_failed_24h {
        let avg_daily = sec.ssh_failed_7d.map(|w| w as f64 / 7.0).unwrap_or(0.0);
        let threshold = (avg_daily * t.ssh_spike_multiplier).max(t.ssh_spike_min as f64);
        if count as f64 >= threshold * 2.0 {
            sec_fires.push(format!(
                "{count} failed SSH logins in 24h (7-day average {avg_daily:.1}/day)."
            ));
        } else if count as f64 >= threshold {
            sec_warns.push(format!(
                "{count} failed SSH logins in 24h, above the 7-day baseline."
            ));
        }
    }

    // Sessions: remote root first, then other new sessions. Known rows stay quiet.
    let ordered = sorted_sessions(sec, false);
    let new_rows: Vec<&SessionFacts> = ordered.iter().filter(|s| s.is_new).collect();
    if sec.sessions_available {
        if let Some(root) = new_rows.iter().find(|s| s.is_remote_root()) {
            let others = new_rows.len().saturating_sub(1);
            let extra = if others > 0 {
                format!(
                    ", plus {others} other new session{}",
                    if others == 1 { "" } else { "s" }
                )
            } else {
                String::new()
            };
            sec_fires.push(format!(
                "New root session from {} ({}){extra}.",
                root.remote.as_deref().unwrap_or("unknown host"),
                root.terminal
            ));
        } else if !new_rows.is_empty() {
            sec_fires.push(format!(
                "{} new login session(s) not in the baseline.",
                new_rows.len()
            ));
        }
    } else {
        sec_warns.push(format!(
            "Active sessions unavailable: {}",
            sec.sessions_error.as_deref().unwrap_or("who failed")
        ));
    }

    if sec.ports_available {
        let fresh_ports: Vec<&PortFacts> = sec.ports.iter().filter(|p| p.is_new).collect();
        if !fresh_ports.is_empty() {
            let p = fresh_ports[0];
            let bind_note = if p.is_exposed() {
                " (all interfaces)"
            } else {
                ""
            };
            sec_fires.push(if fresh_ports.len() == 1 {
                format!(
                    "New listening port {}/{} on {}{bind_note}.",
                    p.port, p.protocol, p.bind
                )
            } else {
                format!(
                    "{} new listening ports, including {}/{} on {}{bind_note}.",
                    fresh_ports.len(),
                    p.port,
                    p.protocol,
                    p.bind
                )
            });
        }
    } else {
        sec_warns.push(format!(
            "Listening-port audit unavailable: {}",
            sec.ports_error.as_deref().unwrap_or("ss failed")
        ));
    }

    if sec.ufw_available {
        if let Some(blocks) = sec.ufw_blocks_24h {
            if blocks >= t.ufw_fire {
                sec_fires.push(format!("{blocks} UFW blocks in 24h."));
            } else if blocks >= t.ufw_warn {
                sec_warns.push(format!("UFW blocks rose to {blocks} in 24h."));
            }
        }
    }

    if sec.failed_units_available {
        let critical: Vec<&String> = sec
            .failed_units
            .iter()
            .filter(|u| cfg.critical_units.iter().any(|c| c == *u))
            .collect();
        if let Some(unit) = critical.first() {
            sec_fires.push(format!("Critical unit {unit} failed."));
        } else if sec.failed_units.len() >= 2 {
            sec_fires.push(format!("{} systemd units failed.", sec.failed_units.len()));
        } else if let Some(unit) = sec.failed_units.first() {
            sec_warns.push(format!("Unit {unit} failed."));
        }
    } else {
        sec_warns.push(format!(
            "systemd unit check unavailable: {}",
            sec.failed_units_error
                .as_deref()
                .unwrap_or("systemctl failed")
        ));
    }

    if sec.error_logs_available {
        if let Some(count) = sec.error_logs_24h {
            let avg = sec.error_logs_7d_avg.unwrap_or(0.0);
            let threshold = (avg * t.error_logs_spike_multiplier).max(t.error_logs_min_warn as f64);
            if count as f64 >= threshold * 2.0 {
                sec_fires.push(format!(
                    "{count} error-priority logs in 24h, far above baseline."
                ));
            } else if count as f64 >= threshold {
                sec_warns.push(format!(
                    "{count} error-priority logs in 24h, above baseline."
                ));
            }
        }
    } else {
        sec_warns.push(format!(
            "Error-log audit unavailable: {}",
            sec.error_logs_error
                .as_deref()
                .unwrap_or("journalctl failed")
        ));
    }

    if sec.smart_available {
        for d in &sec.smart_devices {
            if d.passed == Some(false) {
                sec_fires.push(format!("SMART health failed on {}.", d.device));
            }
        }
    }

    if sec.updates_available {
        if let Some(count) = sec.updates_pending {
            if count >= t.updates_fire {
                sec_fires.push(format!("{count} package updates pending."));
            } else if count >= t.updates_warn {
                sec_warns.push(format!("{count} package updates pending."));
            }
        }
    }

    if sec.reboot_required_available && sec.reboot_required {
        sec_warns.push("Reboot required to finish updates.".into());
    }

    let tone = if !sec_fires.is_empty() {
        Tone::Fire
    } else if !sec_warns.is_empty() {
        Tone::Warn
    } else {
        Tone::Good
    };
    let text = if !sec_fires.is_empty() {
        join_reasons(&sec_fires)
    } else if !sec_warns.is_empty() {
        join_reasons(&sec_warns)
    } else {
        let backup = backup_summary(&snapshot.backup, now_unix);
        format!(
            "0 new ports, {} failed units, last backup {}",
            sec.failed_units.len(),
            backup
        )
    };
    SecuritySummary { tone, text }
}

pub fn backup_age_hours(backup: &BackupFacts, now_unix: u64) -> Option<f64> {
    backup
        .last_success_unix
        .map(|t| now_unix.saturating_sub(t) as f64 / 3600.0)
}

fn backup_summary(backup: &BackupFacts, now_unix: u64) -> String {
    if !backup.configured {
        return "not configured".into();
    }
    if !backup.available {
        return "unavailable".into();
    }
    backup_age_hours(backup, now_unix)
        .map(|h| format!("{}h ago", h.round() as u64))
        .unwrap_or_else(|| "unavailable".into())
}

pub fn evaluate_backup(
    backup: &BackupFacts,
    cfg: &Config,
    now_unix: u64,
) -> Option<(Tone, String)> {
    if !backup.configured {
        return None;
    }
    if !backup.available {
        return Some((
            Tone::Fire,
            format!(
                "Last backup check failed: {}.",
                backup.error.as_deref().unwrap_or("backup path unavailable")
            ),
        ));
    }
    let age = backup_age_hours(backup, now_unix)?;
    let t = &cfg.thresholds;
    if age >= t.backup_fire_hours {
        Some((
            Tone::Fire,
            format!("Last backup was {}h ago.", age.round() as u64),
        ))
    } else if age >= t.backup_warn_hours {
        Some((
            Tone::Warn,
            format!("Last backup was {}h ago.", age.round() as u64),
        ))
    } else {
        None
    }
}

/// A status strip like the sticky summary line.
pub fn stripe_text(
    snapshot: &Snapshot,
    health: &Health,
    now_unix: u64,
    label: Option<&str>,
) -> String {
    let age = now_unix.saturating_sub(snapshot.collected_at_unix);
    let hb = if health.stale {
        format!("heartbeat {age}s ago")
    } else {
        format!("heartbeat {}", heartbeat_label(age))
    };
    let mark = if health.stale { "[|]" } else { "[!]" };
    if health.stale {
        format!("{mark} STALE · {hb} · actions paused")
    } else {
        let summary = match health.tone {
            Tone::Good => "host is healthy".to_string(),
            Tone::Warn => health
                .warn_reasons
                .first()
                .cloned()
                .unwrap_or_else(|| "attention needed".into())
                .trim_end_matches('.')
                .to_string(),
            Tone::Fire => {
                let count = health.fire_reasons.len();
                format!(
                    "{count} signal{} need attention",
                    if count == 1 { "" } else { "s" }
                )
            }
            Tone::Stale => unreachable!(),
        };
        let prefix = label.map(|l| format!("{l} · ")).unwrap_or_default();
        format!(
            "{mark} {} · {prefix}{summary} · {hb}",
            health.tone.status_label()
        )
    }
}

pub fn stale_limit_label(age_secs: u64) -> String {
    format!("{}s", age_secs)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::Config;
    use crate::fixture;

    const NOW: u64 = 1_800_000_000;

    fn eval(state: &str) -> (Snapshot, Config, Health) {
        let snap = fixture::fixture(state, NOW);
        let cfg = Config::default();
        let health = evaluate(&snap, &cfg, NOW);
        (snap, cfg, health)
    }

    #[test]
    fn good_is_quiet_and_fire_beats_warn() {
        let (_, _, good) = eval("good");
        assert_eq!(good.tone, Tone::Good);
        assert!(!good.stale);
        assert!(good.fire_reasons.is_empty());
        assert!(good.warn_reasons.is_empty());
        assert_eq!(good.ollama.label, "HEALTHY");
        assert_eq!(good.ngrok.label, "UP");
        assert_eq!(good.service_summary.tone, Tone::Good);

        let (_, _, warn) = eval("warn");
        assert_eq!(warn.tone, Tone::Warn);
        assert!(warn.fire_reasons.is_empty(), "{:?}", warn.fire_reasons);
        assert!(!warn.warn_reasons.is_empty());
        assert!(warn.reason.contains("CPU"), "{}", warn.reason);

        let (_, _, fire) = eval("fire");
        assert_eq!(fire.tone, Tone::Fire);
        assert!(fire.reason.contains("CPU is at 94%"), "{}", fire.reason);
        assert!(fire.fire_reasons.len() > 1);
        assert!(
            !fire.warn_reasons.is_empty(),
            "warnings stay recorded under fire"
        );
    }

    #[test]
    fn stale_overrides_fire_and_only_after_the_limit() {
        // Exactly at stale_after the snapshot is still fresh.
        let mut snap = fixture::fixture("fire", NOW);
        let cfg = Config::default();
        assert_eq!(cfg.thresholds.stale_after_secs, 30);
        snap.collected_at_unix = NOW - 30;
        let at_limit = evaluate(&snap, &cfg, NOW);
        assert_eq!(at_limit.tone, Tone::Fire);
        assert!(!at_limit.stale);

        // One second past the limit, the heartbeat overrides even ON FIRE.
        snap.collected_at_unix = NOW - 31;
        let stale = evaluate(&snap, &cfg, NOW);
        assert_eq!(stale.tone, Tone::Stale);
        assert!(stale.stale);
        assert_eq!(stale.age_secs, 31);
        assert!(
            stale.reason.starts_with("No heartbeat for 31s."),
            "{}",
            stale.reason
        );
        assert!(
            stale.reason.contains("Actions are paused"),
            "{}",
            stale.reason
        );
        assert!(
            !stale.reason.contains(".."),
            "no doubled punctuation: {}",
            stale.reason
        );
        assert!(
            stale.service_summary.text.starts_with("STALE · LAST KNOWN"),
            "{}",
            stale.service_summary.text
        );
        assert!(
            stale.service_summary.text.contains("actions paused"),
            "{}",
            stale.service_summary.text
        );
        assert_eq!(stale.service_summary.tone, Tone::Stale);
        assert!(
            stale
                .security_summary
                .text
                .starts_with("STALE · LAST KNOWN"),
            "{}",
            stale.security_summary.text
        );
        assert_eq!(stale.ollama.label, "LAST KNOWN");
        // The fire snapshot had an ngrok error spike, so stale never claims UP.
        assert_eq!(stale.ngrok.label, "LAST KNOWN");
        assert_eq!(stale.load.label, "UNKNOWN");
        assert_eq!(
            stale.scene_note.to_lowercase(),
            "lamp dark, fog over last known waters"
        );

        // A stale snapshot whose last known ngrok state was healthy keeps the
        // UP qualifier: LAST KNOWN · UP.
        let fixture_stale = evaluate(&fixture::fixture("stale", NOW), &cfg, NOW);
        assert_eq!(fixture_stale.tone, Tone::Stale);
        assert_eq!(fixture_stale.ollama.label, "LAST KNOWN");
        assert_eq!(fixture_stale.ngrok.label, "LAST KNOWN · UP");
    }

    #[test]
    fn thresholds_are_configurable() {
        let mut snap = fixture::fixture("good", NOW);
        snap.cpu.pct = Some(60.0);
        let cfg = Config::default();
        assert_eq!(evaluate(&snap, &cfg, NOW).tone, Tone::Good);

        let mut warn_cfg = cfg.clone();
        warn_cfg.thresholds.cpu_warn = 55.0;
        let warn = evaluate(&snap, &warn_cfg, NOW);
        assert_eq!(warn.tone, Tone::Warn);
        assert!(warn.reason.contains("CPU"), "{}", warn.reason);

        let mut fire_cfg = cfg.clone();
        fire_cfg.thresholds.cpu_warn = 55.0;
        fire_cfg.thresholds.cpu_fire = 58.0;
        assert_eq!(evaluate(&snap, &fire_cfg, NOW).tone, Tone::Fire);

        // Raising the stale limit makes the same heartbeat fresh again.
        let stale_snap = fixture::fixture("stale", NOW);
        let mut relaxed = cfg.clone();
        relaxed.thresholds.stale_after_secs = 300;
        assert_eq!(evaluate(&stale_snap, &relaxed, NOW).tone, Tone::Good);
        let mut strict = cfg.clone();
        strict.thresholds.stale_after_secs = 10;
        assert_eq!(
            evaluate(&fixture::fixture("good", NOW).clone(), &strict, NOW).tone,
            Tone::Good
        );
        let mut aged = fixture::fixture("good", NOW);
        aged.collected_at_unix = NOW - 11;
        assert_eq!(evaluate(&aged, &strict, NOW).tone, Tone::Stale);
    }

    #[test]
    fn ollama_verdicts_follow_real_conditions() {
        let t = Thresholds::default();
        let (mut snap, _, _) = eval("good");
        let o = &mut snap.ollama;
        assert_eq!(ollama_verdict(o, &t, false).label, "HEALTHY");
        let total = 100u64;
        o.vram_total_bytes = Some(total);
        o.vram_used_bytes = Some(85);
        let high = ollama_verdict(o, &t, false);
        assert_eq!(high.label, "VRAM HIGH");
        assert_eq!(high.tone, Tone::Warn);
        o.vram_used_bytes = Some(95);
        let crit = ollama_verdict(o, &t, false);
        assert_eq!(crit.label, "VRAM CRITICAL");
        assert_eq!(crit.tone, Tone::Fire);
        let stale = ollama_verdict(o, &t, true);
        assert_eq!(stale.label, "LAST KNOWN");
        assert_eq!(stale.tone, Tone::Stale);
        o.available = false;
        assert_eq!(ollama_verdict(o, &t, false).label, "UNAVAILABLE");
    }

    #[test]
    fn ngrok_verdicts_follow_real_conditions() {
        let t = Thresholds::default();
        let (mut snap, _, _) = eval("good");
        let g = &mut snap.ngrok;
        assert_eq!(ngrok_verdict(g, &t, false).label, "UP");
        g.errors = Some(4);
        g.requests = Some(200);
        let watch = ngrok_verdict(g, &t, false);
        assert_eq!(watch.label, "UP · WATCH");
        assert_eq!(watch.tone, Tone::Warn);
        g.errors = Some(30);
        let spike = ngrok_verdict(g, &t, false);
        assert_eq!(spike.label, "ERROR SPIKE");
        assert_eq!(spike.tone, Tone::Fire);
        let stale = ngrok_verdict(g, &t, true);
        assert_eq!(stale.label, "LAST KNOWN");
        assert_eq!(stale.tone, Tone::Stale);
        g.errors = Some(0);
        assert_eq!(ngrok_verdict(g, &t, true).label, "LAST KNOWN · UP");
        g.tunnels = 0;
        assert_eq!(ngrok_verdict(g, &t, false).label, "DOWN");
        let stale_down = ngrok_verdict(g, &t, true);
        assert_eq!(stale_down.label, "LAST KNOWN");
        g.available = false;
        assert_eq!(ngrok_verdict(g, &t, true).label, "UNAVAILABLE");
    }

    #[test]
    fn security_summary_leads_with_new_root_session_and_new_sessions_sort_first() {
        let (snap, _, fire) = eval("fire");
        assert_eq!(fire.security_summary.tone, Tone::Fire);
        assert!(
            fire.security_summary
                .text
                .starts_with("New root session from 198.51.100.77"),
            "summary must lead with the root session: {}",
            fire.security_summary.text
        );
        let sorted = sorted_sessions(&snap.security, false);
        assert_eq!(sorted[0].user, "root");
        assert!(sorted[0].is_new && sorted[0].is_remote_root());
        assert_eq!(sorted[1].user, "deploy");
        assert!(sorted[1].is_new);
        assert_eq!(sorted[2].user, "seaf");
        assert!(!sorted[2].is_new);
        assert_eq!(active_new_sessions(&snap.security, false), 2);
        assert_eq!(
            active_new_sessions(&snap.security, true),
            0,
            "stale hides NEW flags"
        );
        let ports = new_ports(&snap.security, false);
        assert!(
            ports.iter().any(|p| p.port == 3000),
            "new port should be listed"
        );
        assert!(new_ports(&snap.security, true).is_empty());
    }

    #[test]
    fn home_resource_status_ignores_containers_services_and_security() {
        // A stopped/missing container, even a required service such as Ollama,
        // belongs on the Services view and must not make Home say ON FIRE.
        let mut snap = fixture::fixture("good", NOW);
        let cfg = Config::default();
        let ollama = snap
            .docker
            .containers
            .iter_mut()
            .find(|c| c.service_id == "ollama")
            .unwrap();
        ollama.state = "missing".into();
        ollama.health = "unavailable".into();
        let health = evaluate(&snap, &cfg, NOW);
        assert_eq!(health.tone, Tone::Good, "{}", health.reason);
        assert!(health.fire_reasons.is_empty(), "{:?}", health.fire_reasons);
        assert!(health.warn_reasons.is_empty(), "{:?}", health.warn_reasons);
        assert!(
            health.reason.contains("Compute and memory/storage"),
            "{}",
            health.reason
        );

        // Security findings still have their own dedicated summary/tone.
        let mut snap = fixture::fixture("good", NOW);
        snap.security.ports.push(PortFacts {
            port: 3000,
            protocol: "tcp".into(),
            bind: "0.0.0.0".into(),
            process: Some("node".into()),
            is_new: true,
        });
        let health = evaluate(&snap, &cfg, NOW);
        assert_eq!(health.tone, Tone::Good, "{}", health.reason);
        assert_eq!(health.security_summary.tone, Tone::Fire);
        assert!(
            health
                .security_summary
                .text
                .contains("New listening port 3000/tcp"),
            "{}",
            health.security_summary.text
        );

        // An unhealthy required container escalates Services, not Home.
        let mut snap = fixture::fixture("good", NOW);
        let n8n = snap
            .docker
            .containers
            .iter_mut()
            .find(|c| c.service_id == "n8n")
            .unwrap();
        n8n.health = "unhealthy".into();
        n8n.restarts = 3;
        let health = evaluate(&snap, &cfg, NOW);
        assert_eq!(health.tone, Tone::Good, "{}", health.reason);
        assert_eq!(health.service_summary.tone, Tone::Fire);
        assert!(
            health.service_summary.text.contains("1 unhealthy"),
            "{}",
            health.service_summary.text
        );
    }

    #[test]
    fn probe_verdicts_are_independent_of_home_resource_status() {
        let mut snap = fixture::fixture("good", NOW);
        snap.ngrok.errors = Some(30);
        snap.ngrok.requests = Some(200);
        let cfg = Config::default();
        let health = evaluate(&snap, &cfg, NOW);
        assert_eq!(health.ngrok.label, "ERROR SPIKE");
        assert_eq!(health.ngrok.tone, Tone::Fire);
        assert_eq!(health.tone, Tone::Good, "{}", health.reason);

        let mut snap = fixture::fixture("good", NOW);
        snap.ollama.vram_used_bytes = Some(12_000_000_000);
        snap.ollama.vram_total_bytes = Some(12 * 1_073_741_824);
        let health = evaluate(&snap, &cfg, NOW);
        assert_eq!(health.ollama.label, "VRAM CRITICAL");
        assert_eq!(health.ollama.tone, Tone::Fire);
        assert_eq!(health.tone, Tone::Good, "{}", health.reason);

        // Turning off optional monitors must not be reported as healthy live data.
        let mut snap = fixture::fixture("good", NOW);
        snap.ollama.enabled = false;
        let health = evaluate(&snap, &cfg, NOW);
        assert_eq!(health.ollama.label, "NOT CONFIGURED");
    }
}
