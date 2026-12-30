//! Machine-readable reports and the non-TTY one-shot plain report.
//!
//! The JSON shape is stable for `snapshot --json` and the read-only local API:
//! facts live under `snapshot`, the evaluation lives under `health`.

use crate::actions::{format_audit_record, AuditRecord};
use crate::collector::probes::backup_age_label;
use crate::config::Config;
use crate::logic::{self, Health};
use crate::model::*;
use crate::util::{
    gib_label, heartbeat_label, iso_utc, mib_label, pct_label, rate_label, uptime_label,
};
use serde::{Deserialize, Serialize};

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Report {
    pub schema: u32,
    pub generated_at_unix: u64,
    pub snapshot: Snapshot,
    pub health: Health,
}

pub fn build_report(snapshot: &Snapshot, cfg: &Config, now: u64) -> Report {
    let health = logic::evaluate(snapshot, cfg, now);
    Report {
        schema: 2,
        generated_at_unix: now,
        snapshot: snapshot.clone(),
        health,
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct AuditResponse {
    pub schema: u32,
    pub path: String,
    pub records: Vec<AuditRecord>,
    pub lines: Vec<String>,
}

pub fn audit_response(cfg: &Config, limit: usize) -> Result<AuditResponse, String> {
    let path = cfg.audit_path();
    let records = crate::actions::read_audit(&path, limit)?;
    let lines = records.iter().map(format_audit_record).collect();
    Ok(AuditResponse {
        schema: 1,
        path: path.display().to_string(),
        records,
        lines,
    })
}

fn push_wrapped(out: &mut String, label: &str, text: &str, width: usize) {
    let indent = " ".repeat(label.chars().count() + 2);
    let body_w = width.saturating_sub(indent.len()).max(24);
    let mut first = true;
    for part in crate::render::wrap_text(text, body_w) {
        if first {
            out.push_str(label);
            out.push_str("  ");
            first = false;
        } else {
            out.push('\n');
            out.push_str(&indent);
        }
        out.push_str(&part);
    }
    if text.trim().is_empty() {
        out.push_str(label);
        out.push_str("  ");
    }
    out.push('\n');
}

fn push_section(out: &mut String, title: &str) {
    out.push('\n');
    out.push_str(title);
    out.push('\n');
}

fn label_tone(tone: Tone, stale: bool) -> &'static str {
    if stale {
        "last known"
    } else {
        match tone {
            Tone::Good => "ok",
            Tone::Warn => "warning",
            Tone::Fire => "fire",
            Tone::Stale => "stale",
        }
    }
}

/// One-shot plain-text report for non-TTY stdout, CI logs, and `watchtower snapshot`.
/// Contains only data from the host.
pub fn plain_report(snapshot: &Snapshot, cfg: &Config, now: u64) -> String {
    let h = logic::evaluate(snapshot, cfg, now);
    let t = &cfg.thresholds;
    let width = 100usize;
    let mut out = String::new();
    let stamp = iso_utc(now);
    out.push_str(&format!(
        "WATCHTOWER  {}  {} UTC  refresh {}s  stale_after {}s\n",
        snapshot.hostname, stamp, cfg.refresh_secs, t.stale_after_secs
    ));
    out.push_str("MODE: LIVE - collected from this host\n");
    out.push('\n');
    out.push_str(&format!("STATUS: {}\n", h.tone.status_label()));
    push_wrapped(&mut out, "Reason:", &h.reason, width);
    let hb = if h.stale {
        format!("{}s ago", h.age_secs)
    } else {
        heartbeat_label(h.age_secs)
    };
    let up = snapshot
        .uptime_secs
        .map(uptime_label)
        .unwrap_or_else(|| "unavailable".into());
    out.push_str(&format!("Heartbeat: {hb} · uptime {up}\n"));
    out.push_str(&format!(
        "System load: {} · {}\n",
        h.load.label, h.load.note
    ));
    push_wrapped(&mut out, "Services:", &h.service_summary.text, width);
    push_wrapped(&mut out, "Security:", &h.security_summary.text, width);

    push_section(&mut out, "HOME");
    let cpu = &snapshot.cpu;
    out.push_str(&format!(
        "  CPU: {}",
        cpu.pct
            .map(pct_label)
            .unwrap_or_else(|| "unavailable".into())
    ));
    if let Some(cores) = cpu.cores {
        out.push_str(&format!(" · {cores} cores"));
    }
    if let Some(l1) = cpu.load1 {
        out.push_str(&format!(" · load {l1:.2}"));
        if let (Some(l5), Some(l15)) = (cpu.load5, cpu.load15) {
            out.push_str(&format!(" {l5:.2} {l15:.2}"));
        }
    }
    if let Some(temp) = cpu.temp_c {
        out.push_str(&format!(" · {temp:.0}°C"));
    }
    if let Some(err) = &cpu.error {
        out.push_str(&format!(" · {err}"));
    }
    out.push('\n');

    let gpu = &snapshot.gpu;
    if gpu.available {
        out.push_str(&format!(
            "  GPU: {}%",
            gpu.utilization_pct
                .map(|v| format!("{v:.0}"))
                .unwrap_or_else(|| "n/a".into())
        ));
        if let Some(v) = gpu.temp_c {
            out.push_str(&format!(" · {v:.0}°C"));
        }
        if let Some(v) = gpu.power_w {
            out.push_str(&format!(" · {v:.0} W"));
        }
        if let Some(v) = gpu.fan_pct {
            out.push_str(&format!(" · fan {v:.0}%"));
        }
        out.push('\n');
        out.push_str(&format!(
            "  VRAM: {}\n",
            match (gpu.vram_used_bytes, gpu.vram_total_bytes) {
                (Some(u), Some(t)) => format!(
                    "{} / {} ({} used)",
                    gib_label(u),
                    gib_label(t),
                    gpu.vram_pct()
                        .map(pct_label)
                        .unwrap_or_else(|| "n/a".into())
                ),
                (Some(u), None) => format!("{} used · total unknown", gib_label(u)),
                _ => "unavailable".into(),
            }
        ));
    } else {
        out.push_str(&format!(
            "  GPU: unavailable · {}\n",
            gpu.reason.as_deref().unwrap_or("no NVIDIA GPU detected")
        ));
        out.push_str("  VRAM: unavailable\n");
    }
    let mem = &snapshot.memory;
    out.push_str(&format!(
        "  RAM: {} · {}\n",
        mem.ram_pct
            .map(pct_label)
            .unwrap_or_else(|| "unavailable".into()),
        match (mem.ram_used_bytes, mem.ram_total_bytes) {
            (Some(u), Some(t)) => format!("{} / {}", gib_label(u), gib_label(t)),
            _ => mem
                .error
                .clone()
                .unwrap_or_else(|| "reading unavailable".into()),
        }
    ));
    out.push_str(&format!(
        "  Swap: {} · {}\n",
        if mem.swap_total_bytes == Some(0) {
            "0%".to_string()
        } else {
            mem.swap_pct
                .map(pct_label)
                .unwrap_or_else(|| "unavailable".into())
        },
        match (mem.swap_used_bytes, mem.swap_total_bytes) {
            (Some(_), Some(0)) => "not configured".to_string(),
            (Some(u), Some(t)) => format!("{} / {}", gib_label(u), gib_label(t)),
            _ => mem
                .error
                .clone()
                .unwrap_or_else(|| "reading unavailable".into()),
        }
    ));
    if snapshot.disks.is_empty() {
        out.push_str("  Disks: no mounted filesystems reported\n");
    }
    for d in &snapshot.disks {
        out.push_str(&format!(
            "  Disk {}: {} · {} / {} ({})\n",
            d.mount,
            pct_label(d.pct),
            gib_label(d.used_bytes),
            gib_label(d.total_bytes),
            d.device
        ));
    }
    let net = &snapshot.network;
    if net.available {
        out.push_str(&format!(
            "  Network: download {} · upload {}\n",
            rate_label(net.down_bps),
            rate_label(net.up_bps)
        ));
    } else {
        out.push_str(&format!(
            "  Network: unavailable · {}\n",
            net.reason.as_deref().unwrap_or("no reading")
        ));
    }

    push_section(&mut out, "SERVICES");
    out.push_str(&format!(
        "  Containers: {}\n",
        if !snapshot.docker.enabled {
            "disabled in config".to_string()
        } else if !snapshot.docker.available {
            format!(
                "unavailable · {}",
                snapshot
                    .docker
                    .reason
                    .as_deref()
                    .unwrap_or("Docker socket failed")
            )
        } else {
            format!("{} total", snapshot.docker.containers.len())
        }
    ));
    if snapshot.docker.enabled && snapshot.docker.available {
        for c in &snapshot.docker.containers {
            let http = match &c.http {
                Some(p) if p.ok() => format!(
                    "http {} {}",
                    p.status_code.unwrap_or(0),
                    p.latency_ms.map(|m| format!("{m}ms")).unwrap_or_default()
                ),
                Some(p) => format!(
                    "http error {}",
                    p.status_code
                        .map(|c| c.to_string())
                        .unwrap_or_else(|| "unreachable".into())
                ),
                None => "http n/a".into(),
            };
            let state = if c.is_running() {
                c.state.clone()
            } else if c.is_crashed() {
                "offline".into()
            } else {
                "off".into()
            };
            out.push_str(&format!(
                "  {:<12} {:<10} health {:<10} restarts {}  cpu {}  ram {}  {}\n",
                c.name,
                state,
                if c.health.trim().is_empty() {
                    "n/a"
                } else {
                    c.health.as_str()
                },
                c.restarts,
                c.cpu_pct
                    .map(|v| format!("{v:.1}%"))
                    .unwrap_or_else(|| "n/a".into()),
                c.mem_bytes.map(mib_label).unwrap_or_else(|| "n/a".into()),
                http
            ));
        }
    }
    let n8n = &snapshot.n8n;
    let n8n_last = if !n8n.enabled {
        "not configured".to_string()
    } else if !n8n.available {
        format!(
            "unavailable · {}",
            n8n.reason.as_deref().unwrap_or("n8n API failed")
        )
    } else if let Some(ts) = n8n.last_success_unix {
        format!("{} ago", crate::util::age_short(now.saturating_sub(ts)))
    } else {
        "no successful run yet".to_string()
    };
    out.push_str(&format!(
        "  n8n: last success {n8n_last} · failed {} · stuck {} · window {}h\n",
        n8n.failed, n8n.stuck, n8n.window_hours
    ));
    out.push_str(&format!(
        "  Ollama: {} · {}\n",
        h.ollama.label,
        if !snapshot.ollama.enabled {
            "disabled in config".to_string()
        } else if !snapshot.ollama.available {
            snapshot
                .ollama
                .reason
                .clone()
                .unwrap_or_else(|| "unavailable".into())
        } else {
            let vram = match (
                snapshot.ollama.vram_used_bytes,
                snapshot.ollama.vram_total_bytes,
            ) {
                (Some(u), Some(t)) => format!("{} / {}", gib_label(u), gib_label(t)),
                (Some(u), None) => format!("{} used · total unknown", gib_label(u)),
                _ => "no VRAM reported".into(),
            };
            format!(
                "vram {vram} · {} model(s) loaded · {}",
                snapshot.ollama.models.len(),
                snapshot
                    .ollama
                    .response_ms
                    .map(|ms| format!("answers in {ms}ms"))
                    .unwrap_or_else(|| "response time unavailable".into())
            )
        }
    ));
    let g = &snapshot.ngrok;
    out.push_str(&format!(
        "  ngrok: {} · {}\n",
        h.ngrok.label,
        if !g.enabled {
            "disabled in config".to_string()
        } else if !g.available {
            g.reason.clone().unwrap_or_else(|| "unavailable".into())
        } else {
            format!(
                "{} tunnel(s) · {} error(s) of {} request(s) · {}",
                g.tunnels,
                g.errors
                    .map(|v| v.to_string())
                    .unwrap_or_else(|| "n/a".into()),
                g.requests
                    .map(|v| v.to_string())
                    .unwrap_or_else(|| "n/a".into()),
                g.note.clone().unwrap_or_default()
            )
        }
    ));

    push_section(&mut out, "SECURITY & MAINTENANCE");
    let sec = &snapshot.security;
    out.push_str(&format!(
        "  Failed SSH logins: {} (24h) · {} (7d source)\n",
        if sec.ssh_available {
            sec.ssh_failed_24h
                .map(|v| v.to_string())
                .unwrap_or_else(|| "unavailable".into())
        } else {
            "unavailable".into()
        },
        if sec.ssh_available {
            sec.ssh_failed_7d
                .map(|v| v.to_string())
                .unwrap_or_else(|| "n/a".into())
        } else {
            sec.ssh_error
                .clone()
                .unwrap_or_else(|| "unavailable".into())
        }
    ));
    if sec.sessions_available {
        out.push_str(&format!("  Active sessions ({}):\n", sec.sessions.len()));
        for s in logic::sorted_sessions(sec, h.stale) {
            let flag = if s.is_new && !h.stale { " [NEW]" } else { "" };
            out.push_str(&format!(
                "    {} {} {} since {}{}\n",
                s.user,
                s.terminal,
                s.remote.clone().unwrap_or_else(|| "local console".into()),
                s.since,
                flag
            ));
        }
    } else {
        out.push_str(&format!(
            "  Active sessions: unavailable · {}\n",
            sec.sessions_error.as_deref().unwrap_or("who failed")
        ));
    }
    out.push_str(&format!(
        "  UFW blocks: {}\n",
        if sec.ufw_available {
            sec.ufw_blocks_24h
                .map(|v| v.to_string())
                .unwrap_or_else(|| "unavailable".into())
        } else {
            format!(
                "unavailable · {}",
                sec.ufw_error
                    .as_deref()
                    .unwrap_or("UFW journal unavailable")
            )
        }
    ));
    if sec.ports_available {
        let new_ports: Vec<&PortFacts> = if h.stale {
            Vec::new()
        } else {
            sec.ports.iter().filter(|p| p.is_new).collect()
        };
        out.push_str(&format!(
            "  Listening ports: {} total, {} new{}\n",
            sec.ports.len(),
            new_ports.len(),
            if h.stale { " (last known)" } else { "" }
        ));
        for p in &sec.ports {
            let mark = if p.is_new && !h.stale { " NEW" } else { "" };
            out.push_str(&format!(
                "    {}/{} {} {} {}{}\n",
                p.port,
                p.protocol,
                p.bind,
                p.process.as_deref().unwrap_or("unknown"),
                if h.stale { "last known" } else { "known" },
                mark
            ));
        }
    } else {
        out.push_str(&format!(
            "  Listening ports: unavailable · {}\n",
            sec.ports_error.as_deref().unwrap_or("ss failed")
        ));
    }
    out.push_str(&format!(
        "  Failed systemd units: {}\n",
        if sec.failed_units_available {
            if sec.failed_units.is_empty() {
                "0 · all units active".to_string()
            } else {
                format!(
                    "{} · {}",
                    sec.failed_units.len(),
                    sec.failed_units.join(", ")
                )
            }
        } else {
            format!(
                "unavailable · {}",
                sec.failed_units_error
                    .as_deref()
                    .unwrap_or("systemctl failed")
            )
        }
    ));
    out.push_str(&format!(
        "  Error-priority logs (24h): {}\n",
        if sec.error_logs_available {
            sec.error_logs_24h
                .map(|v| v.to_string())
                .unwrap_or_else(|| "unavailable".into())
        } else {
            format!(
                "unavailable · {}",
                sec.error_logs_error
                    .as_deref()
                    .unwrap_or("journalctl failed")
            )
        }
    ));
    out.push_str(&format!(
        "  SMART: {}\n",
        if sec.smart_available {
            if sec.smart_devices.is_empty() {
                "no drives reported by smartctl".to_string()
            } else {
                sec.smart_devices
                    .iter()
                    .map(|d| {
                        format!(
                            "{} {}",
                            d.device,
                            match d.passed {
                                Some(true) => "PASSED",
                                Some(false) => "FAILED",
                                None => "CHECK",
                            }
                        )
                    })
                    .collect::<Vec<_>>()
                    .join(", ")
            }
        } else {
            format!(
                "unavailable · {}",
                sec.smart_error.as_deref().unwrap_or("smartctl unavailable")
            )
        }
    ));
    out.push_str(&format!(
        "  Pending updates: {} · Reboot required: {}\n",
        if sec.updates_available {
            sec.updates_pending
                .map(|v| v.to_string())
                .unwrap_or_else(|| "unavailable".into())
        } else {
            format!(
                "unavailable ({})",
                sec.updates_error.as_deref().unwrap_or("apt failed")
            )
        },
        if sec.reboot_required_available {
            if sec.reboot_required {
                "yes"
            } else {
                "no"
            }
        } else {
            "unavailable"
        }
    ));
    let backup = &snapshot.backup;
    out.push_str(&format!(
        "  Last backup: {}\n",
        if !backup.configured {
            "not configured".to_string()
        } else if !backup.available {
            format!(
                "unavailable · {}",
                backup.error.as_deref().unwrap_or("backup path missing")
            )
        } else {
            format!(
                "{} · {}",
                backup_age_label(backup, now),
                backup.path.as_deref().unwrap_or("")
            )
        }
    ));
    if h.stale {
        out.push_str(&format!(
            "\nSTALE: heartbeat is {}s old (limit {}s). Values above are last known, not live. Actions are paused.\n",
            h.age_secs, t.stale_after_secs
        ));
    }
    let _ = label_tone(Tone::Good, false);
    out
}

pub fn audit_plain(cfg: &Config, limit: usize) -> Result<String, String> {
    let resp = audit_response(cfg, limit)?;
    if resp.lines.is_empty() {
        return Ok(format!("No service actions recorded in {}\n", resp.path));
    }
    Ok(format!("{}\n", resp.lines.join("\n")))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::fixture;

    #[test]
    fn plain_report_is_plain_and_covers_all_sections() {
        let now = 1_800_000_000;
        let snap = fixture::fixture("good", now);
        let cfg = Config::default();
        let text = plain_report(&snap, &cfg, now);
        assert!(!text.contains('\u{1b}'));
        for needle in [
            "STATUS: ALL GOOD",
            "MODE: LIVE",
            "CPU:",
            "GPU:",
            "VRAM:",
            "RAM:",
            "Swap:",
            "Disk /",
            "Network:",
            "Containers:",
            "n8n:",
            "Ollama:",
            "ngrok:",
            "Failed SSH logins",
            "Listening ports",
            "SMART:",
            "Pending updates",
            "Last backup:",
        ] {
            assert!(text.contains(needle), "missing {needle} in:\n{text}");
        }
    }

    #[test]
    fn plain_report_marks_stale_and_unavailable() {
        let now = 1_800_000_000;
        let mut snap = fixture::fixture("good", now);
        snap.gpu.available = false;
        snap.gpu.reason = Some("nvidia-smi not installed".into());
        snap.n8n.available = false;
        snap.n8n.reason = Some("read-only API key not set".into());
        snap.collected_at_unix = now - 94;
        let cfg = Config::default();
        let text = plain_report(&snap, &cfg, now);
        assert!(text.contains("STATUS: STALE"));
        assert!(text.contains("GPU: unavailable · nvidia-smi not installed"));
        assert!(text.contains("n8n: last success unavailable · read-only API key not set"));
        assert!(text.contains("Actions are paused"));
    }

    #[test]
    fn report_json_contains_facts_and_health() {
        let now = 1_800_000_000;
        let snap = fixture::fixture("warn", now);
        let cfg = Config::default();
        let report = build_report(&snap, &cfg, now);
        let v = serde_json::to_value(&report).unwrap();
        assert_eq!(v["health"]["tone"], "warn");
        assert_eq!(v["snapshot"]["hostname"], "fixture-watchtower");
    }
}
