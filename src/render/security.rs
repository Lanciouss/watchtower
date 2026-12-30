use super::*;
use crate::collector::probes::backup_age_label;
use crate::logic::{evaluate_backup, sorted_sessions};
use crate::model::*;

fn summary_box(summary: &str, tone: Tone, width: usize) -> Vec<Line> {
    let inner = width.saturating_sub(4).max(8);
    let body = wrapped_lines("", summary, inner, tone_style(tone, true), s(Ink::Ink));
    // No global severity badge in the Security summary. Findings keep their
    // individual colors inside the sections, and the summary text carries tone.
    boxed("security", None, body, width)
}

fn ssh_tone(sec: &SecurityFacts, cfg: &Config, health: &Health) -> Tone {
    if health.stale {
        return Tone::Stale;
    }
    if !sec.ssh_available {
        return Tone::Warn;
    }
    let count = sec.ssh_failed_24h.unwrap_or(0) as f64;
    let t = &cfg.thresholds;
    let avg = sec.ssh_failed_7d.map(|w| w as f64 / 7.0).unwrap_or(0.0);
    let threshold = (avg * t.ssh_spike_multiplier).max(t.ssh_spike_min as f64);
    if count >= threshold * 2.0 {
        Tone::Fire
    } else if count >= threshold {
        Tone::Warn
    } else {
        Tone::Good
    }
}

fn ufw_tone(sec: &SecurityFacts, cfg: &Config, health: &Health) -> Tone {
    if health.stale {
        return Tone::Stale;
    }
    if !sec.ufw_available {
        return Tone::Warn;
    }
    let n = sec.ufw_blocks_24h.unwrap_or(0);
    if n >= cfg.thresholds.ufw_fire {
        Tone::Fire
    } else if n >= cfg.thresholds.ufw_warn {
        Tone::Warn
    } else {
        Tone::Good
    }
}

fn sessions_tone(sec: &SecurityFacts, health: &Health) -> Tone {
    if health.stale {
        return Tone::Stale;
    }
    if !sec.sessions_available {
        return Tone::Warn;
    }
    let new_rows: Vec<&SessionFacts> = sec.sessions.iter().filter(|s| s.is_new).collect();
    if new_rows.iter().any(|s| s.is_remote_root()) {
        Tone::Fire
    } else if !new_rows.is_empty() {
        Tone::Warn
    } else {
        Tone::Good
    }
}

fn access_box(
    label: &str,
    value: &str,
    tone: Tone,
    note: &str,
    width: usize,
    min_body_h: usize,
) -> Vec<Line> {
    let inner = width.saturating_sub(4).max(8);
    let mut body = Vec::new();
    body.push(Line {
        spans: vec![Span::new(value.to_string(), b(tone_ink(tone)))],
    });
    body.extend(wrapped_lines("", note, inner, s(Ink::Dim), s(Ink::Ink)));
    while body.len() < min_body_h {
        body.push(Line::new());
    }
    boxed(label, None, body, width)
}

fn access_box_height(note: &str, width: usize) -> usize {
    let inner = width.saturating_sub(4).max(8);
    1 + wrapped_lines("", note, inner, s(Ink::Dim), s(Ink::Ink)).len()
}

fn access_grid(sec: &SecurityFacts, cfg: &Config, health: &Health, width: usize) -> Vec<Line> {
    // Failed SSH logins.
    let ssh_tone = ssh_tone(sec, cfg, health);
    let (ssh_value, ssh_note) = if !sec.ssh_available {
        (
            "unavailable".to_string(),
            sec.ssh_error
                .as_deref()
                .unwrap_or("journal unavailable; failed logins cannot be counted")
                .to_string(),
        )
    } else {
        let count = sec.ssh_failed_24h.unwrap_or(0);
        let mut note = match sec.ssh_failed_7d {
            Some(w) => format!("last 24h · 7-day avg {:.1}/day", w as f64 / 7.0),
            None => "last 24h · 7-day baseline unavailable".to_string(),
        };
        if let Some(ip) = sec.ssh_last_ip.as_deref().filter(|s| !s.is_empty()) {
            note.push_str(&format!(" · last remote {ip}"));
        }
        (count.to_string(), note)
    };

    // Active sessions.
    let ses_tone = sessions_tone(sec, health);
    let (ses_value, ses_note) = if !sec.sessions_available {
        (
            "unavailable".to_string(),
            sec.sessions_error
                .clone()
                .unwrap_or_else(|| "who failed".into()),
        )
    } else {
        let total = sec.sessions.len();
        let remote = sec.sessions.iter().filter(|s| s.remote.is_some()).count();
        let new_count = if health.stale {
            0
        } else {
            sec.sessions.iter().filter(|s| s.is_new).count()
        };
        let mut parts = Vec::new();
        if total == 0 {
            parts.push("no sessions reported".to_string());
        } else if remote == 0 {
            parts.push("local console only".to_string());
        } else {
            parts.push(format!("{remote} remote, {} local", total - remote));
        }
        if new_count > 0 {
            parts.push(format!("{new_count} new vs baseline"));
        }
        (total.to_string(), parts.join(" · "))
    };

    // UFW blocks.
    let ufw_tone = ufw_tone(sec, cfg, health);
    let (ufw_value, ufw_note) = if !sec.ufw_available {
        (
            "unavailable".to_string(),
            sec.ufw_error
                .clone()
                .unwrap_or_else(|| "UFW journal unavailable".into()),
        )
    } else {
        let n = sec.ufw_blocks_24h.unwrap_or(0);
        (
            n.to_string(),
            if n == 0 {
                "last 24h, no blocks".to_string()
            } else {
                "last 24h · blocked traffic".to_string()
            },
        )
    };

    let specs = [
        (
            "failed SSH logins",
            ssh_value.as_str(),
            ssh_tone,
            ssh_note.as_str(),
        ),
        (
            "active sessions",
            ses_value.as_str(),
            ses_tone,
            ses_note.as_str(),
        ),
        (
            "UFW blocks",
            ufw_value.as_str(),
            ufw_tone,
            ufw_note.as_str(),
        ),
    ];
    if width >= 68 {
        let gap = 2usize;
        let each = (width - 2 * gap) / 3;
        let last = width - 2 * gap - 2 * each;
        let widths = [each, each, last];
        // Equalize the card bodies so all three borders line up on the same
        // row instead of ending at jagged heights when one note wraps.
        let body_h = specs
            .iter()
            .zip(widths)
            .map(|((_, _, _, note), w)| access_box_height(note, w))
            .max()
            .unwrap_or(1);
        let cols: Vec<Vec<Line>> = specs
            .iter()
            .zip(widths)
            .map(|((label, value, tone, note), w)| access_box(label, value, *tone, note, w, body_h))
            .collect();
        join_columns(cols, &widths, gap)
    } else {
        let mut out = Vec::new();
        for (i, (label, value, tone, note)) in specs.iter().enumerate() {
            if i > 0 {
                out.push(Line::new());
            }
            out.extend(access_box(label, value, *tone, note, width, 0));
        }
        out
    }
}

fn sessions_section(sec: &SecurityFacts, health: &Health, width: usize) -> Vec<Line> {
    let mut out = Vec::new();
    let new_count = if health.stale {
        0
    } else {
        sec.sessions.iter().filter(|s| s.is_new).count()
    };
    let right = if !sec.sessions_available {
        "unavailable".to_string()
    } else if health.stale {
        "last known".to_string()
    } else if new_count > 0 {
        format!("{} open, {} new", sec.sessions.len(), new_count)
    } else {
        format!("{} open", sec.sessions.len())
    };
    out.push(heading("active sessions", &right, width));
    if !sec.sessions_available {
        out.extend(wrapped_lines(
            "  ",
            &format!(
                "sessions unavailable · {}",
                sec.sessions_error.as_deref().unwrap_or("who failed")
            ),
            width,
            s(tone_ink(tone_or_stale(Tone::Warn, health))),
            s(Ink::Ink),
        ));
        return out;
    }
    let rows = sorted_sessions(sec, health.stale);
    if rows.is_empty() {
        out.push(Line::plain("  no active login sessions reported by who"));
        return out;
    }
    let user_w = 12usize.min(width / 4).max(8);
    let term_w = 10usize.min(width / 5).max(7);
    for sess in rows {
        let is_new = sess.is_new && !health.stale;
        let where_txt = match sess.remote.as_deref().filter(|r| !r.is_empty()) {
            Some(ip) => format!("{ip} · remote"),
            None => "local console".to_string(),
        };
        let mut since_txt = format!("since {}", sess.since);
        if sess.since.trim().is_empty() {
            since_txt = "since unknown".into();
        }
        let fixed = 2 + user_w + 1 + term_w + 1 + 2 + since_txt.chars().count() + 6;
        let where_w = width.saturating_sub(fixed + 1).max(8);
        let root_new = is_new && sess.is_remote_root();
        let mut l = Line::new();
        l.push("  ", s(Ink::Ink));
        l.push(
            pad_right(&clip(&sess.user, user_w), user_w),
            if root_new {
                b(Ink::Fire)
            } else if is_new {
                b(Ink::Warn)
            } else if health.stale {
                b(Ink::Stale)
            } else {
                b(Ink::Paper)
            },
        );
        l.push(" ", s(Ink::Ink));
        l.push(
            pad_right(&clip(&sess.terminal, term_w), term_w),
            s(Ink::Dim),
        );
        l.push(" ", s(Ink::Ink));
        l.push(pad_right(&clip(&where_txt, where_w), where_w), s(Ink::Ink));
        l.push(" ", s(Ink::Ink));
        l.push(since_txt, s(Ink::Dim));
        if is_new {
            l.push(" ", s(Ink::Ink));
            l.push("[NEW]", b(if root_new { Ink::Fire } else { Ink::Warn }));
        }
        out.push(l.fitted(width));
    }
    out
}

fn sorted_ports(sec: &SecurityFacts, stale: bool) -> Vec<&PortFacts> {
    let mut rows: Vec<&PortFacts> = sec.ports.iter().collect();
    rows.sort_by_key(|p| {
        let new_bucket = if !stale && p.is_new { 0 } else { 1 };
        (new_bucket, p.port, p.protocol.clone())
    });
    rows
}

fn ports_section(sec: &SecurityFacts, health: &Health, width: usize) -> Vec<Line> {
    let mut out = Vec::new();
    let new_count = if health.stale {
        0
    } else {
        sec.ports.iter().filter(|p| p.is_new).count()
    };
    let right = if !sec.ports_available {
        "unavailable".to_string()
    } else if health.stale {
        "last known".to_string()
    } else if new_count > 0 {
        format!(
            "{} known, {} new",
            sec.ports.len().saturating_sub(new_count),
            new_count
        )
    } else {
        format!("{} known, 0 new", sec.ports.len())
    };
    out.push(heading("listening ports", &right, width));
    if !sec.ports_available {
        out.extend(wrapped_lines(
            "  ",
            &format!(
                "listening-port audit unavailable · {}",
                sec.ports_error.as_deref().unwrap_or("ss failed")
            ),
            width,
            s(tone_ink(tone_or_stale(Tone::Warn, health))),
            s(Ink::Ink),
        ));
        return out;
    }
    let rows = sorted_ports(sec, health.stale);
    if rows.is_empty() {
        out.push(Line::plain("  no listening TCP or UDP sockets reported"));
        return out;
    }
    let narrow = width < 74;
    let (port_w, bind_w, proc_w) = if narrow { (9, 14, 10) } else { (10, 18, 16) };
    let status_w = width
        .saturating_sub(2 + port_w + 1 + bind_w + 1 + proc_w + 1)
        .max(8);

    let mut head = Line::new();
    head.push("  ", s(Ink::Dim));
    head.push(pad_right("PORT", port_w), s(Ink::Dim));
    head.push(" ", s(Ink::Dim));
    head.push(pad_right("BIND", bind_w), s(Ink::Dim));
    head.push(" ", s(Ink::Dim));
    head.push(pad_right("PROCESS", proc_w), s(Ink::Dim));
    head.push(" ", s(Ink::Dim));
    head.push(pad_right("STATUS", status_w), s(Ink::Dim));
    out.push(head.fitted(width));

    for p in rows {
        let is_new = p.is_new && !health.stale;
        let mut l = Line::new();
        l.push("  ", s(Ink::Ink));
        let port_txt = format!("{}/{}", p.port, p.protocol);
        let (port_ink, port_bold) = if is_new {
            (tone_ink(tone_or_stale(Tone::Fire, health)), true)
        } else if health.stale {
            (Ink::Stale, false)
        } else {
            (Ink::Paper, true)
        };
        l.push(
            pad_right(&port_txt, port_w),
            Style {
                ink: port_ink,
                bold: port_bold,
                underline: false,
            },
        );
        l.push(" ", s(Ink::Ink));
        l.push(pad_right(&clip(&p.bind, bind_w), bind_w), s(Ink::Ink));
        l.push(" ", s(Ink::Ink));
        let proc_txt = p.process.as_deref().unwrap_or("unknown");
        l.push(pad_right(&clip(proc_txt, proc_w), proc_w), s(Ink::Dim));
        l.push(" ", s(Ink::Ink));
        let (status_txt, status_style) = if is_new {
            (
                "NEW".to_string(),
                b(tone_ink(tone_or_stale(Tone::Fire, health))),
            )
        } else if health.stale {
            ("last known".to_string(), s(Ink::Stale))
        } else {
            ("known".to_string(), s(Ink::Dim))
        };
        l.push(
            pad_right(&clip(&status_txt, status_w), status_w),
            status_style,
        );
        out.push(l.fitted(width));
    }
    out
}

fn maint_item(label: &str, value: &str, tone: Option<Tone>, note: &str, width: usize) -> Vec<Line> {
    let label_up = label.to_uppercase();
    let style = match tone {
        Some(t) => b(tone_ink(t)),
        None => s(Ink::Dim),
    };
    let mut first = Line::new();
    first.push(label_up.clone(), s(Ink::Dim));
    first.push("  ", s(Ink::Ink));
    let room_for_value = width.saturating_sub(label_up.chars().count() + 2).max(4);
    let shown_value = clip(value, room_for_value.min(width / 2).max(4));
    first.push(shown_value.clone(), style);
    let used = label_up.chars().count() + 2 + shown_value.chars().count();
    let note = note.trim();
    if !note.is_empty() {
        let room = width.saturating_sub(used + 2);
        if room >= 4 && note.chars().count() <= room {
            first.push("  ", s(Ink::Ink));
            first.push(note.to_string(), s(Ink::Dim));
            return vec![first.fitted(width)];
        }
        let mut out = vec![first.fitted(width)];
        out.extend(wrapped_lines("    ", note, width, s(Ink::Dim), s(Ink::Dim)));
        return out;
    }
    vec![first.fitted(width)]
}

fn maintenance_grid(
    snapshot: &Snapshot,
    cfg: &Config,
    health: &Health,
    now: u64,
    width: usize,
) -> Vec<Line> {
    let sec = &snapshot.security;
    let t = &cfg.thresholds;
    let stale_tone = |tone: Option<Tone>| -> Option<Tone> {
        if health.stale {
            tone.map(|_| Tone::Stale)
        } else {
            tone
        }
    };

    // systemd units
    let units = if !sec.failed_units_available {
        (
            "unavailable".to_string(),
            Some(Tone::Warn),
            sec.failed_units_error
                .clone()
                .unwrap_or_else(|| "systemctl failed".into()),
        )
    } else if sec.failed_units.is_empty() {
        (
            "0 failed".to_string(),
            Some(Tone::Good),
            "all units active".to_string(),
        )
    } else {
        let critical = sec
            .failed_units
            .iter()
            .any(|u| cfg.critical_units.iter().any(|c| c == u));
        let tone = if critical || sec.failed_units.len() >= 2 {
            Tone::Fire
        } else {
            Tone::Warn
        };
        (
            format!("{} failed", sec.failed_units.len()),
            Some(tone),
            sec.failed_units.join(", "),
        )
    };

    // error-priority journal lines
    let logs = if !sec.error_logs_available {
        (
            "unavailable".to_string(),
            Some(Tone::Warn),
            sec.error_logs_error
                .clone()
                .unwrap_or_else(|| "journalctl failed".into()),
        )
    } else {
        let count = sec.error_logs_24h.unwrap_or(0);
        let avg = sec.error_logs_7d_avg.unwrap_or(0.0);
        let threshold = (avg * t.error_logs_spike_multiplier).max(t.error_logs_min_warn as f64);
        let tone = if count as f64 >= threshold * 2.0 {
            Tone::Fire
        } else if count as f64 >= threshold {
            Tone::Warn
        } else {
            Tone::Good
        };
        let baseline = match sec.error_logs_7d_avg {
            Some(a) => format!("7-day avg {a:.1}/day"),
            None => "7-day baseline unavailable".into(),
        };
        (format!("{count} in 24h"), Some(tone), baseline)
    };

    // SMART
    let smart = if !sec.smart_available {
        (
            "unavailable".to_string(),
            None,
            sec.smart_error
                .clone()
                .unwrap_or_else(|| "smartctl unavailable".into()),
        )
    } else if sec.smart_devices.is_empty() {
        (
            "no drives".to_string(),
            None,
            "smartctl returned no devices".into(),
        )
    } else {
        let failed: Vec<&str> = sec
            .smart_devices
            .iter()
            .filter(|d| d.passed == Some(false))
            .map(|d| d.device.as_str())
            .collect();
        let unknown: Vec<&str> = sec
            .smart_devices
            .iter()
            .filter(|d| d.passed.is_none())
            .map(|d| d.device.as_str())
            .collect();
        if !failed.is_empty() {
            (
                "FAILED".to_string(),
                Some(Tone::Fire),
                format!("health check failed: {}", failed.join(", ")),
            )
        } else if !unknown.is_empty() {
            (
                "CHECK".to_string(),
                Some(Tone::Warn),
                format!("health status unclear: {}", unknown.join(", ")),
            )
        } else {
            (
                "PASSED".to_string(),
                Some(Tone::Good),
                format!(
                    "{} device{} healthy",
                    sec.smart_devices.len(),
                    if sec.smart_devices.len() == 1 {
                        ""
                    } else {
                        "s"
                    }
                ),
            )
        }
    };

    // pending updates
    let updates = if !sec.updates_available {
        (
            "unavailable".to_string(),
            Some(Tone::Warn),
            sec.updates_error
                .clone()
                .unwrap_or_else(|| "apt list failed".into()),
        )
    } else {
        let n = sec.updates_pending.unwrap_or(0);
        let tone = if n >= t.updates_fire {
            Tone::Fire
        } else if n >= t.updates_warn {
            Tone::Warn
        } else {
            Tone::Good
        };
        (
            format!("{n} pending"),
            Some(tone),
            "apt list --upgradable".to_string(),
        )
    };

    // reboot marker
    let reboot = if !sec.reboot_required_available {
        (
            "unavailable".to_string(),
            None,
            sec.reboot_error
                .clone()
                .unwrap_or_else(|| "/run unavailable".into()),
        )
    } else if sec.reboot_required {
        (
            "yes".to_string(),
            Some(Tone::Warn),
            "reboot required to finish updates".to_string(),
        )
    } else {
        (
            "no".to_string(),
            Some(Tone::Good),
            "no kernel change waiting".to_string(),
        )
    };

    // backup age
    let backup = &snapshot.backup;
    let backup_item = if !backup.configured {
        (
            "not configured".to_string(),
            None,
            "set backup_path in [collectors] or config".to_string(),
        )
    } else if !backup.available {
        (
            "unavailable".to_string(),
            Some(Tone::Fire),
            backup
                .error
                .clone()
                .unwrap_or_else(|| "backup path unavailable".into()),
        )
    } else {
        let tone = evaluate_backup(backup, cfg, now)
            .map(|(tone, _)| tone)
            .unwrap_or(Tone::Good);
        let note = backup
            .path
            .clone()
            .unwrap_or_else(|| "last modification time".into());
        (backup_age_label(backup, now), Some(tone), note)
    };

    type MaintenanceItem = (&'static str, (String, Option<Tone>, String));
    let items: Vec<MaintenanceItem> = vec![
        ("systemd units", units),
        ("error logs in 24h", logs),
        ("disk SMART", smart),
        ("pending updates", updates),
        ("reboot needed", reboot),
        ("last backup", backup_item),
    ];

    let col_w = if width >= 86 { (width - 2) / 2 } else { width };
    let mut rendered: Vec<Vec<Line>> = items
        .iter()
        .map(|(label, (value, tone, note))| {
            maint_item(label, value, stale_tone(*tone), note, col_w)
        })
        .collect();
    if width >= 86 {
        let mut out = Vec::new();
        let right_w = width - 2 - col_w;
        let left_rows = col_w;
        let right_rows = right_w;
        let pairs: Vec<Vec<Vec<Line>>> = rendered.chunks(2).map(|pair| pair.to_vec()).collect();
        // Each pair shares the taller item's height so the next row pair starts
        // on a clean line even when one note wraps to an extra line.
        for mut pair in pairs {
            let h = pair.iter().map(|p| p.len()).max().unwrap_or(0);
            for p in &mut pair {
                while p.len() < h {
                    p.push(Line::new());
                }
            }
            if pair.len() == 2 {
                let l = pair.remove(0);
                let r = pair.remove(0);
                for (ll, rr) in l.into_iter().zip(r) {
                    let mut row = Line::new();
                    row.extend_line(&ll.fitted(left_rows));
                    row.push("  ", s(Ink::Ink));
                    row.extend_line(&rr.fitted(right_rows));
                    out.push(row.fitted(width));
                }
            } else if let Some(only) = pair.into_iter().next() {
                for ll in only {
                    let mut row = Line::new();
                    row.extend_line(&ll.fitted(left_rows));
                    out.push(row.fitted(width));
                }
            }
            out.push(Line::new());
        }
        if out
            .last()
            .map(|l| l.text().trim().is_empty())
            .unwrap_or(false)
        {
            out.pop();
        }
        out
    } else {
        let mut out = Vec::new();
        for (i, item) in rendered.iter_mut().enumerate() {
            if i > 0 {
                out.push(Line::new());
            }
            out.extend(item.clone());
        }
        out
    }
}

pub fn render_security(
    snapshot: &Snapshot,
    cfg: &Config,
    health: &Health,
    _ui: &UiState,
    _view_h: usize,
    width: usize,
    now: u64,
) -> Vec<Line> {
    let sec = &snapshot.security;
    let mut out: Vec<Line> = Vec::new();
    out.extend(summary_box(
        &health.security_summary.text,
        health.security_summary.tone,
        width,
    ));
    if health.stale {
        out.extend(wrapped_lines(
            "",
            &format!(
                "LAST KNOWN · last refreshed {}s ago · security values are cached from the last heartbeat, not live",
                health.age_secs
            ),
            width,
            s(Ink::Stale),
            s(Ink::Ink),
        ));
    }
    out.push(Line::new());
    out.push(heading("access", "last 24h", width));
    out.extend(access_grid(sec, cfg, health, width));
    out.push(Line::new());
    out.extend(sessions_section(sec, health, width));
    out.push(Line::new());
    out.extend(ports_section(sec, health, width));
    out.push(Line::new());
    out.push(heading(
        "maintenance",
        if health.stale { "last known" } else { "" },
        width,
    ));
    out.extend(maintenance_grid(snapshot, cfg, health, now, width));
    out.push(Line::new());
    out.push(heading("watchtower settings", "", width));
    let mut setting = Line::new();
    setting.push("  Startup splash animation", s(Ink::Ink));
    setting.push("  ", s(Ink::Ink));
    let state = if cfg.startup_splash { "ON" } else { "OFF" };
    setting.push(
        state,
        b(if cfg.startup_splash {
            Ink::Good
        } else {
            Ink::Dim
        }),
    );
    setting.push("   [T toggles]", s(Ink::Dim));
    out.push(setting.fitted(width));
    out.extend(wrapped_lines(
        "  ",
        "Controls only the startup logo/wordmark animation; the Home watchtower animation is unaffected. --no-splash always wins for this run.",
        width,
        s(Ink::Dim),
        s(Ink::Ink),
    ));
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::Config;
    use crate::fixture;
    use crate::logic;

    fn render(state: &str, w: usize, h: usize) -> Screen {
        let now = 1_800_000_000;
        let snap = fixture::fixture(state, now);
        let cfg = Config::default();
        let health = logic::evaluate(&snap, &cfg, now);
        let ui = UiState {
            view: View::Security,
            ..Default::default()
        };
        render_screen(&snap, &cfg, &health, &ui, now, w, h)
    }

    #[test]
    fn security_view_has_access_sessions_ports_and_maintenance() {
        let text = render("good", 120, 70).plain();
        for needle in [
            "FAILED SSH LOGINS",
            "ACTIVE SESSIONS",
            "UFW BLOCKS",
            "LISTENING PORTS",
            "MAINTENANCE",
            "SYSTEMD UNITS",
            "DISK SMART",
            "PENDING UPDATES",
            "REBOOT NEEDED",
            "LAST BACKUP",
        ] {
            assert!(text.contains(needle), "missing {needle} in:\n{text}");
        }
    }

    #[test]
    fn new_sessions_sort_first_and_summary_leads_with_remote_root() {
        let now = 1_800_000_000;
        let mut snap = fixture::fixture("good", now);
        snap.security.sessions.insert(
            0,
            SessionFacts {
                user: "seaf".into(),
                terminal: "pts/4".into(),
                remote: Some("203.0.113.9".into()),
                since: "09:01".into(),
                is_new: true,
            },
        );
        snap.security.sessions.push(SessionFacts {
            user: "root".into(),
            terminal: "pts/7".into(),
            remote: Some("198.51.100.77".into()),
            since: "09:02".into(),
            is_new: true,
        });
        snap.security.ports.push(PortFacts {
            port: 6789,
            protocol: "tcp".into(),
            bind: "0.0.0.0".into(),
            process: Some("rogue".into()),
            is_new: true,
        });
        snap.security.ports.push(PortFacts {
            port: 6788,
            protocol: "tcp".into(),
            bind: "127.0.0.1".into(),
            process: None,
            is_new: true,
        });
        let cfg = Config::default();
        let health = logic::evaluate(&snap, &cfg, now);
        assert_eq!(
            health.tone,
            Tone::Good,
            "security findings stay on the Security view"
        );
        assert_eq!(health.security_summary.tone, Tone::Fire);
        assert!(
            health
                .security_summary
                .text
                .starts_with("New root session from 198.51.100.77"),
            "{}",
            health.security_summary.text
        );
        let ui = UiState {
            view: View::Security,
            ..Default::default()
        };
        let text = render_screen(&snap, &cfg, &health, &ui, now, 130, 80).plain();
        let root_pos = text.find("root").expect("root row");
        let seaf_remote_pos = text
            .find("203.0.113.9 · remote")
            .expect("new remote seaf row");
        assert!(
            root_pos < seaf_remote_pos,
            "new remote root must be listed before other new sessions:\n{text}"
        );
        let new_port_pos = text.find("6788/tcp").expect("new loopback port");
        let old_port_pos = text.find("22/tcp").expect("known port");
        assert!(
            new_port_pos < old_port_pos,
            "new ports should appear before known ports:\n{text}"
        );
        let p6789 = text.find("6789/tcp").expect("new exposed port");
        assert!(p6789 < old_port_pos);
    }

    #[test]
    fn stale_security_uses_stale_labels_and_never_shows_new_flags() {
        let text = render("stale", 120, 70).plain();
        assert!(text.contains("LAST KNOWN"), "{text}");
        assert!(text.contains("not live"), "{text}");
        assert!(!text.contains("[NEW]"), "{text}");
        assert!(!text.contains(" NEW "), "{text}");
        assert!(!text.contains("? running"), "{text}");
        assert!(!text.contains("? healthy"), "{text}");
        assert!(!text.contains("? known"), "{text}");
    }

    #[test]
    fn security_arrow_down_scrolls_line_by_line_to_the_bottom() {
        let now = 1_800_000_000;
        let snap = fixture::fixture("good", now);
        let cfg = Config::default();
        let health = logic::evaluate(&snap, &cfg, now);
        for (w, h) in [(100, 30), (80, 24)] {
            let ui = UiState {
                view: View::Security,
                ..Default::default()
            };
            let first = render_screen(&snap, &cfg, &health, &ui, now, w, h);
            assert!(first.max_scroll > 0, "{w}x{h} should overflow");
            let mut previous = first.plain();
            for step in 1..=first.max_scroll {
                let next_ui = UiState {
                    scroll: step,
                    ..ui.clone()
                };
                let screen = render_screen(&snap, &cfg, &health, &next_ui, now, w, h);
                assert_eq!(screen.max_scroll, first.max_scroll);
                let text = screen.plain();
                assert_ne!(text, previous, "{w}x{h} scroll step {step} repeated");
                previous = text;
            }
            let bottom_ui = UiState {
                scroll: first.max_scroll,
                ..ui.clone()
            };
            let bottom = render_screen(&snap, &cfg, &health, &bottom_ui, now, w, h).plain();
            assert!(
                bottom.contains("--no-splash always wins"),
                "{w}x{h} bottom page must reach the final note:
{bottom}"
            );
            // Going past the bottom clamps to the same final page.
            let clamped_ui = UiState {
                scroll: first.max_scroll + 50,
                ..ui
            };
            let clamped = render_screen(&snap, &cfg, &health, &clamped_ui, now, w, h).plain();
            assert_eq!(clamped, bottom);
        }
    }
}
