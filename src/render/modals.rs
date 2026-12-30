use super::*;
use crate::actions::{precheck, ActionKind};
use crate::config::Config;
use crate::model::*;
use crate::util::mib_label;

/// Actions offered for a container row. An intentionally/paused or crashed
/// container only offers Start; a running container offers Restart and Stop.
pub fn menu_actions(container: &ContainerFacts) -> Vec<ActionKind> {
    if container.is_busy() || container.state == "missing" {
        Vec::new()
    } else if container.is_running() {
        vec![ActionKind::Restart, ActionKind::Stop]
    } else {
        vec![ActionKind::Start]
    }
}

fn action_explainer(action: ActionKind) -> &'static str {
    match action {
        ActionKind::Restart => "stop then start the container; brief downtime is expected",
        ActionKind::Stop => "leave the container off until you start it again",
        ActionKind::Start => "start this stopped container if it still exists",
        ActionKind::ComposeEdit => "save the edited Compose file after validation and confirmation",
    }
}

fn action_past(action: ActionKind) -> &'static str {
    match action {
        ActionKind::Restart => "restart",
        ActionKind::Stop => "stop",
        ActionKind::Start => "start",
        ActionKind::ComposeEdit => "edit compose",
    }
}

fn help_lines(cfg: &Config, width: usize) -> Vec<Line> {
    let mut out = Vec::new();
    out.push(Line {
        spans: vec![Span::new("WATCHTOWER HELP", b(Ink::Paper))],
    });
    let note = |out: &mut Vec<Line>, text: &str| {
        out.extend(wrapped_lines("", text, width, s(Ink::Ink), s(Ink::Ink)));
        out.push(Line::new());
    };
    note(
        &mut out,
        "A local, single-binary Rust terminal watchtower. Every value comes from a real local collector; missing sources say unavailable instead of showing a clean guess.",
    );
    let keys: &[(&str, &str)] = &[
        (
            "1 / 2 / 3",
            "home, services, security (each opens at the top)",
        ),
        ("Tab / Shift-Tab", "next or previous view"),
        (
            "↑ / ↓ or j / k",
            "scroll; in Services, move the active selection",
        ),
        ("PgUp / PgDn", "page the current view"),
        ("Home / End", "jump to the top or bottom of the view"),
        (
            "R",
            "refresh now; re-runs Docker, app probes and slow security checks",
        ),
        ("O", "open the action audit log"),
        ("P", "pause or resume the Home watchtower animation"),
        (
            "← / →",
            "Services: switch between System Services and Docker Containers",
        ),
        (
            "/ then Enter/Esc",
            "Services: search systemd unit name/description (typing blocks shortcuts)",
        ),
        (
            "F",
            "Services focus System Services: cycle All/Active/Inactive/Failed filter",
        ),
        (
            "Enter",
            "Services: open container details or read-only systemd unit detail",
        ),
        (
            "A",
            "open actions for the selected container or system service",
        ),
        ("L", "container detail: open bounded read-only Docker logs"),
        (
            "E",
            "container detail: guarded Compose editor (validated diff, Y to save)",
        ),
        (
            "Y",
            "confirm the pending action or Compose save; any other key cancels",
        ),
        (
            "T",
            "Security: toggle Startup splash animation ON/OFF persistently",
        ),
        ("Esc", "return to parent view, close a panel or cancel"),
        ("Q", "quit (Ctrl-C always works)"),
    ];
    for (key, desc) in keys {
        let key_w = 19usize.min(width / 3).max(8);
        let mut l = Line::new();
        l.push("  ", s(Ink::Ink));
        l.push(pad_right(key, key_w), b(Ink::Paper));
        let room = width.saturating_sub(2 + key_w + 1);
        l.push(clip(desc, room.max(1)), s(Ink::Dim));
        out.push(l.fitted(width));
    }
    out.push(Line::new());
    note(
        &mut out,
        "System services require actions.systemd_enabled, actions.enabled and interactive sudo. Actions are off by default. A Docker service must be allowlisted in config with allow_actions = true and [actions].enabled = true. Watchtower sends a local Docker Engine API request over the configured Unix socket, never a shell command. It writes an intent record before touching anything, checks the container afterwards, and writes a result record. Stale data, a busy container, a missing Docker socket or a failed audit write blocks the action. Compose editing only accepts real Docker Compose labels and files whose canonical path is inside compose_edit_roots; it validates with docker compose config, shows a diff, requires Y, makes a backup, audits the edit, and never restarts or redeploys.",
    );
    note(
        &mut out,
        &format!(
            "State: actions are {} in this config. Audit path: {}. Refresh every {}s; security every {}s; stale after {}s.",
            if cfg.actions.enabled { "enabled" } else { "disabled" },
            cfg.audit_path().display(),
            cfg.refresh_secs,
            cfg.security_refresh_secs,
            cfg.thresholds.stale_after_secs
        ),
    );
    note(
        &mut out,
        "Use --no-art, --no-splash, --no-color or --reduced-motion to change presentation.",
    );
    note(
        &mut out,
        "Baseline: the first run records listening ports and login sessions to the state directory. A new port or a new session is flagged against that baseline. Accept a new baseline from the CLI with: watchtower baseline accept.",
    );
    out
}

fn audit_lines(cfg: &Config, ui: &UiState, width: usize) -> Vec<Line> {
    let mut out = Vec::new();
    out.push(Line {
        spans: vec![Span::new("SERVICE ACTION AUDIT", b(Ink::Paper))],
    });
    out.extend(wrapped_lines(
        "  ",
        &format!(
            "{}   read-only JSONL, newest last",
            cfg.audit_path().display()
        ),
        width,
        s(Ink::Dim),
        s(Ink::Ink),
    ));
    out.push(Line::new());
    match &ui.modal {
        Modal::Audit { lines, error } => {
            if let Some(err) = error {
                out.extend(wrapped_lines(
                    "  ",
                    &format!("Audit log unavailable: {err}"),
                    width,
                    s(Ink::Warn),
                    s(Ink::Ink),
                ));
                out.push(Line::new());
                out.extend(wrapped_lines(
                    "  ",
                    "Actions are refused when the audit log cannot be written, so this does not hide a pending change.",
                    width,
                    s(Ink::Dim),
                    s(Ink::Ink),
                ));
                return out;
            }
            if lines.is_empty() {
                out.extend(wrapped_lines(
                    "  ",
                    "No service actions have been recorded yet. Only real, confirmed actions appear here.",
                    width,
                    s(Ink::Dim),
                    s(Ink::Ink),
                ));
                return out;
            }
            for raw in lines {
                let wrapped = wrap_text(raw, width.saturating_sub(2).max(8));
                for (i, part) in wrapped.into_iter().enumerate() {
                    let mut l = Line::new();
                    l.push("  ", s(Ink::Ink));
                    if i == 0 {
                        l.push(part, s(Ink::Ink));
                    } else {
                        // Hanging indent keeps wrapped detail lines under the record.
                        let pad = raw.find("  ").map(|p| p.min(14)).unwrap_or(0);
                        l.push(" ".repeat(pad), s(Ink::Dim));
                        l.push(part, s(Ink::Dim));
                    }
                    out.push(l.fitted(width));
                }
            }
            out
        }
        _ => out,
    }
}

fn menu_panel(
    snapshot: &Snapshot,
    cfg: &Config,
    health: &Health,
    _ui: &UiState,
    service_idx: usize,
    choice: usize,
    width: usize,
) -> Vec<Line> {
    let inner = width.saturating_sub(4).max(8);
    let Some(c) = snapshot.docker.containers.get(service_idx) else {
        return boxed(
            "service actions",
            None,
            wrapped_lines(
                "",
                "That service row no longer exists. Press Esc to return.",
                inner,
                s(Ink::Warn),
                s(Ink::Ink),
            ),
            width,
        );
    };
    let mut body = Vec::new();
    if health.stale {
        body.extend(wrapped_lines(
            "",
            &format!(
                "PAUSED   heartbeat is {}s old (limit {}s). Last known: {}. Actions are locked until fresh data returns.",
                health.age_secs,
                cfg.thresholds.stale_after_secs,
                health.service_summary.text
            ),
            inner,
            s(Ink::Stale),
            s(Ink::Ink),
        ));
        return boxed(
            &format!("actions   {}", c.name),
            Some(Line {
                spans: vec![Span::new("PAUSED", b(Ink::Stale))],
            }),
            body,
            width,
        );
    }
    let service_id = if c.service_id.is_empty() {
        c.container_name.as_str()
    } else {
        c.service_id.as_str()
    };
    let allowed = if c.service_id.is_empty() {
        Err(format!(
            "'{}' is not a configured service, so it is not allowlisted",
            c.container_name
        ))
    } else {
        precheck(cfg, service_id).map(|_| ())
    };
    let allowed_ok = allowed.is_ok();
    let mut header = Line::new();
    header.push(c.name.clone(), b(Ink::Paper));
    header.push(
        format!(
            "   {}   {}",
            c.state,
            if c.health.trim().is_empty() {
                "n/a"
            } else {
                c.health.as_str()
            }
        ),
        s(Ink::Dim),
    );
    body.push(header);
    body.push(Line::new());
    match allowed {
        Err(reason) => {
            body.push(Line {
                spans: vec![Span::new("LOCKED", b(Ink::Warn))],
            });
            body.extend(wrapped_lines(
                "  ",
                &reason,
                inner,
                s(Ink::Warn),
                s(Ink::Ink),
            ));
            body.push(Line::new());
            body.extend(wrapped_lines(
                "",
                "This row is read-only. To enable actions, add the service and its container with allow_actions = true under [services], and set [actions].enabled = true.",
                inner,
                s(Ink::Dim),
                s(Ink::Ink),
            ));
        }
        Ok(()) => {
            let actions = menu_actions(c);
            if actions.is_empty() {
                body.extend(wrapped_lines(
                    "",
                    "No lifecycle action is available in this state. Refresh to check again.",
                    inner,
                    s(Ink::Warn),
                    s(Ink::Ink),
                ));
            } else {
                let choice = choice.min(actions.len() - 1);
                for (i, action) in actions.iter().enumerate() {
                    let selected = i == choice;
                    let mut l = Line::new();
                    l.push(
                        if selected { "› " } else { "  " },
                        b(if selected { Ink::Paper } else { Ink::Dim }),
                    );
                    let label_w = 10usize.min(inner / 4).max(6);
                    l.push(
                        pad_right(&action.as_str().to_uppercase(), label_w),
                        if selected { b(Ink::Paper) } else { s(Ink::Ink) },
                    );
                    let room = inner.saturating_sub(2 + label_w + 1);
                    l.push(clip(action_explainer(*action), room.max(1)), s(Ink::Dim));
                    body.push(l.fitted(inner));
                }
                body.push(Line::new());
                let mut detail = Line::new();
                detail.push(
                    format!(
                        "service {} → container {}   local Docker socket {}",
                        if c.service_id.is_empty() {
                            &c.container_name
                        } else {
                            &c.service_id
                        },
                        c.container_name,
                        cfg.collectors.docker_socket
                    ),
                    s(Ink::Dim),
                );
                body.extend(wrapped_lines(
                    "",
                    &detail.text(),
                    inner,
                    s(Ink::Dim),
                    s(Ink::Ink),
                ));
                body.push(Line::new());
                body.extend(wrapped_lines(
                    "",
                    "Choosing an action opens a confirmation. Nothing changes until you press Y. Every intent and result is written to the audit log.",
                    inner,
                    s(Ink::Dim),
                    s(Ink::Ink),
                ));
            }
        }
    }
    let badge = if allowed_ok {
        Some(Line {
            spans: vec![Span::new("ALLOWLISTED", b(Ink::Good))],
        })
    } else {
        Some(Line {
            spans: vec![Span::new("READ ONLY", b(Ink::Warn))],
        })
    };
    boxed(&format!("actions   {}", c.name), badge, body, width)
}

fn confirm_panel(
    snapshot: &Snapshot,
    cfg: &Config,
    health: &Health,
    service_idx: usize,
    action: ActionKind,
    width: usize,
) -> Vec<Line> {
    let inner = width.saturating_sub(4).max(8);
    let Some(c) = snapshot.docker.containers.get(service_idx) else {
        return boxed(
            &format!("confirm {}", action.as_str()),
            None,
            wrapped_lines(
                "",
                "That service row no longer exists. Press Esc or any key to cancel.",
                inner,
                s(Ink::Warn),
                s(Ink::Ink),
            ),
            width,
        );
    };
    let mut body = Vec::new();
    if health.stale {
        body.extend(wrapped_lines(
            "",
            &format!(
                "PAUSED   heartbeat is {}s old (limit {}s). Actions are locked until fresh data returns. Press any key to cancel.",
                health.age_secs, cfg.thresholds.stale_after_secs
            ),
            inner,
            s(Ink::Stale),
            s(Ink::Ink),
        ));
        return boxed(
            &format!("confirm {}", action.as_str()),
            Some(Line {
                spans: vec![Span::new("PAUSED", b(Ink::Stale))],
            }),
            body,
            width,
        );
    }
    let service_id = if c.service_id.is_empty() {
        c.container_name.as_str()
    } else {
        c.service_id.as_str()
    };
    if let Err(reason) = precheck(cfg, service_id) {
        body.extend(wrapped_lines(
            "",
            &format!("BLOCKED   {reason}"),
            inner,
            s(Ink::Warn),
            s(Ink::Ink),
        ));
        return boxed(
            &format!("confirm {}", action.as_str()),
            Some(Line {
                spans: vec![Span::new("BLOCKED", b(Ink::Warn))],
            }),
            body,
            width,
        );
    }
    let tone = match action {
        ActionKind::Restart => Tone::Warn,
        ActionKind::Stop => Tone::Fire,
        ActionKind::Start => Tone::Good,
        ActionKind::ComposeEdit => Tone::Warn,
    };
    let verb = action_past(action);
    body.push(Line {
        spans: vec![
            Span::new(format!("{verb} "), b(tone_ink(tone))),
            Span::new(c.name.clone(), b(Ink::Paper)),
            Span::new(format!(" on {}?", snapshot.hostname), s(Ink::Ink)),
        ],
    });
    body.push(Line::new());
    body.extend(wrapped_lines(
        "",
        action_explainer(action),
        inner,
        s(Ink::Ink),
        s(Ink::Ink),
    ));
    body.push(Line::new());
    let mut facts = vec![
        format!(
            "service: {}",
            if c.service_id.is_empty() {
                &c.container_name
            } else {
                &c.service_id
            }
        ),
        format!("container: {}", c.container_name),
        format!(
            "backend: Docker Engine API via {}",
            cfg.collectors.docker_socket
        ),
        format!("audit: {}", cfg.audit_path().display()),
    ];
    facts.push(format!(
        "current state: {}   health {}",
        c.state,
        if c.health.trim().is_empty() {
            "n/a"
        } else {
            c.health.as_str()
        }
    ));
    for fact in facts {
        body.extend(wrapped_lines("  ", &fact, inner, s(Ink::Dim), s(Ink::Ink)));
    }
    body.push(Line::new());
    let mut yes = Line::new();
    yes.push("Press ", s(Ink::Ink));
    yes.push("Y", b(tone_ink(tone)));
    yes.push(
        format!(" to {verb} {}. Any other key cancels.", c.name),
        s(Ink::Ink),
    );
    body.extend(wrapped_lines(
        "",
        &yes.text(),
        inner,
        s(Ink::Ink),
        s(Ink::Ink),
    ));
    boxed(
        &format!("confirm {verb}   {}", c.name),
        Some(Line {
            spans: vec![Span::new("CONFIRMATION REQUIRED", b(tone_ink(tone)))],
        }),
        body,
        width,
    )
}

fn container_detail_panel(
    snapshot: &Snapshot,
    cfg: &Config,
    health: &Health,
    service_idx: usize,
    width: usize,
) -> Vec<Line> {
    let inner = width.saturating_sub(4).max(8);
    let Some(c) = snapshot.docker.containers.get(service_idx) else {
        return boxed(
            "container details",
            None,
            wrapped_lines(
                "",
                "That container row no longer exists. Press Esc to return.",
                inner,
                s(Ink::Warn),
                s(Ink::Ink),
            ),
            width,
        );
    };
    let mut out = Vec::new();
    out.push(Line {
        spans: vec![Span::new(c.name.clone(), b(Ink::Paper))],
    });
    let dim = if health.stale { Ink::Stale } else { Ink::Dim };
    let kv = |label: &str, value: &str, ink: Ink| -> Line {
        let mut l = Line::new();
        let lw = 14usize.min(inner / 3).max(8);
        l.push(pad_right(label, lw), s(Ink::Dim));
        l.push(clip(value, inner.saturating_sub(lw + 1).max(1)), s(ink));
        l.fitted(inner)
    };
    let id = c
        .container_id
        .as_deref()
        .filter(|s| !s.trim().is_empty())
        .unwrap_or("unavailable");
    out.push(kv("container id", id, dim));
    out.push(kv(
        "image",
        if c.image.trim().is_empty() {
            "unknown"
        } else {
            &c.image
        },
        Ink::Ink,
    ));
    out.push(kv(
        "state",
        if c.state.trim().is_empty() {
            "unknown"
        } else {
            &c.state
        },
        Ink::Ink,
    ));
    out.push(kv(
        "health",
        if c.health.trim().is_empty() {
            "n/a"
        } else {
            &c.health
        },
        Ink::Ink,
    ));
    out.push(kv("restarts", &c.restarts.to_string(), Ink::Ink));
    let cpu = c
        .cpu_pct
        .map(|v| format!("{v:.1}%"))
        .unwrap_or_else(|| "n/a".into());
    let ram = c.mem_bytes.map(mib_label).unwrap_or_else(|| "n/a".into());
    out.push(kv("cpu / ram", &format!("{cpu}     {ram}"), Ink::Ink));
    let networks = if c.networks.is_empty() {
        "none reported".to_string()
    } else {
        c.networks.join(", ")
    };
    out.push(kv("networks", &networks, Ink::Ink));
    let ports = if c.ports.is_empty() {
        "none published".to_string()
    } else {
        c.ports.join(", ")
    };
    out.push(kv("ports", &ports, Ink::Ink));
    let http = match &c.http {
        Some(h) if h.ok() => format!(
            "{}   {}ms",
            h.status_code
                .map(|v| v.to_string())
                .unwrap_or_else(|| "ok".into()),
            h.latency_ms
                .map(|v| v.to_string())
                .unwrap_or_else(|| "?".into())
        ),
        Some(h) => h
            .status_code
            .map(|v| format!("{v} error"))
            .unwrap_or_else(|| h.error.clone().unwrap_or_else(|| "unreachable".into())),
        None => "no HTTP probe configured".into(),
    };
    out.push(kv("http probe", &http, Ink::Ink));
    if let Some(compose) = &c.compose {
        let project = if compose.project.trim().is_empty() {
            "(unknown project)"
        } else {
            &compose.project
        };
        let svc = if compose.service.trim().is_empty() {
            "(unknown service)"
        } else {
            &compose.service
        };
        out.push(kv("compose", &format!("{project} / {svc}"), Ink::Ink));
        let files = if compose.config_files.is_empty() {
            "no config_files label".to_string()
        } else {
            compose.config_files.join(", ")
        };
        for l in wrapped_lines(
            "  ",
            &format!("files: {files}"),
            inner,
            s(Ink::Dim),
            s(Ink::Ink),
        ) {
            out.push(l.fitted(inner));
        }
    } else {
        out.push(kv("compose", "not Compose-managed", dim));
    }
    out.push(Line::new());
    out.push(Line {
        spans: vec![Span::new("ACTIONS", b(Ink::Paper))],
    });
    let service_id = if c.service_id.is_empty() {
        c.container_name.as_str()
    } else {
        c.service_id.as_str()
    };
    let pre = if health.stale {
        Err(format!(
            "monitoring data is stale ({}s old, limit {}s); actions are paused",
            health.age_secs, cfg.thresholds.stale_after_secs
        ))
    } else {
        precheck(cfg, service_id)
            .map(|_| ())
            .map_err(|e| e.to_string())
    };
    let action_state = |kind: &str, available: bool| -> Line {
        let mut l = Line::new();
        l.push("  ", s(Ink::Ink));
        l.push(
            pad_right(kind, 13),
            if available {
                b(Ink::Paper)
            } else {
                s(Ink::Dim)
            },
        );
        match &pre {
            Ok(()) if available => {
                l.push("available via A menu", s(Ink::Good));
            }
            Ok(()) => {
                l.push("unavailable in this container state", s(Ink::Dim));
            }
            Err(reason) => {
                l.push(format!("disabled   {reason}"), s(Ink::Warn));
            }
        }
        l.fitted(inner)
    };
    out.push(action_state("Start", !c.is_running() && !c.is_busy()));
    out.push(action_state("Stop", c.is_running() && !c.is_busy()));
    out.push(action_state("Restart", c.is_running() && !c.is_busy()));
    {
        let mut l = Line::new();
        l.push("  ", s(Ink::Ink));
        l.push(pad_right("View Logs", 13), b(Ink::Paper));
        if !cfg.collectors.docker_enabled || !snapshot.docker.available {
            l.push("L   Docker logs unavailable", s(Ink::Warn));
        } else {
            l.push(
                "L   bounded read-only logs (200 lines / 64 KiB)",
                s(Ink::Good),
            );
        }
        out.push(l.fitted(inner));
    }
    {
        let mut l = Line::new();
        l.push("  ", s(Ink::Ink));
        l.push(
            pad_right("Edit Compose", 13),
            if c.compose.is_some() {
                b(Ink::Paper)
            } else {
                s(Ink::Dim)
            },
        );
        match &c.compose {
            None => {
                l.push("E   not a Compose-managed container", s(Ink::Dim));
            }
            Some(info) => {
                let reason = if cfg.compose_edit_roots.is_empty() {
                    Some("read-only: no compose_edit_roots authorized".to_string())
                } else if info.config_files.is_empty() {
                    Some("read-only: no config file path in Compose labels".to_string())
                } else {
                    None
                };
                match reason {
                    Some(r) => l.push(format!("E   {r}"), s(Ink::Warn)),
                    None => l.push(
                        "E   authorized root configured; validates diff before save",
                        s(Ink::Good),
                    ),
                };
            }
        };
        out.push(l.fitted(inner));
    }
    out.push(Line::new());
    out.push(
        Line {
            spans: vec![Span::new(
                "Esc returns to the Docker table. Saving Compose never restarts or redeploys.",
                s(Ink::Dim),
            )],
        }
        .fitted(inner),
    );
    boxed(&format!("container   {}", c.name), None, out, width)
}

fn logs_panel(
    service_idx: usize,
    lines: &[String],
    error: &Option<String>,
    width: usize,
) -> Vec<Line> {
    let inner = width.saturating_sub(4).max(8);
    let mut body = Vec::new();
    if let Some(err) = error {
        body.extend(wrapped_lines(
            "",
            &format!("Logs unavailable: {err}"),
            inner,
            s(Ink::Warn),
            s(Ink::Ink),
        ));
    } else if lines.is_empty() {
        body.push(Line::plain("No log output returned by Docker."));
    } else {
        body.push(Line {
            spans: vec![Span::new(
                format!("{} lines   newest last   read-only", lines.len()),
                s(Ink::Dim),
            )],
        });
        for line in lines {
            body.push(Line::plain(clip(line, inner)));
        }
    }
    let _ = service_idx;
    boxed("container logs", None, body, width)
}

fn unit_detail_panel(unit: &SystemdUnit, width: usize) -> Vec<Line> {
    let inner = width.saturating_sub(4).max(8);
    let mut body = Vec::new();
    body.push(Line {
        spans: vec![Span::new(unit.unit.clone(), b(Ink::Paper))],
    });
    let mut kv = |label: &str, value: &str, ink: Ink| {
        let mut l = Line::new();
        let lw = 14usize.min(inner / 3).max(8);
        l.push(pad_right(label, lw), s(Ink::Dim));
        l.push(clip(value, inner.saturating_sub(lw + 1).max(1)), s(ink));
        body.push(l.fitted(inner));
    };
    let state_tone = match unit.state.to_ascii_lowercase().as_str() {
        "active" | "reloading" => Tone::Good,
        "failed" => Tone::Fire,
        "activating" | "deactivating" => Tone::Warn,
        _ => Tone::Stale,
    };
    kv("unit", &unit.unit, Ink::Ink);
    kv(
        "state",
        if unit.state.trim().is_empty() {
            "unknown"
        } else {
            &unit.state
        },
        tone_ink(state_tone),
    );
    kv(
        "enabled",
        if unit.enabled.trim().is_empty() {
            "unknown"
        } else {
            &unit.enabled
        },
        Ink::Ink,
    );
    kv(
        "description",
        if unit.description.trim().is_empty() {
            "no description"
        } else {
            &unit.description
        },
        Ink::Ink,
    );
    body.push(Line::new());
    body.extend(wrapped_lines(
        "",
        "A  Service actions require systemd access and sudo. Startup settings stay unchanged.",
        inner,
        s(Ink::Dim),
        s(Ink::Ink),
    ));
    boxed("system service", None, body, width)
}

fn compose_confirm_panel(
    snapshot: &Snapshot,
    service_idx: usize,
    file: &std::path::Path,
    added: usize,
    removed: usize,
    preview: &[String],
    width: usize,
) -> Vec<Line> {
    let inner = width.saturating_sub(4).max(8);
    let name = snapshot
        .docker
        .containers
        .get(service_idx)
        .map(|c| c.name.as_str())
        .unwrap_or("container");
    let mut body = Vec::new();
    body.push(Line {
        spans: vec![Span::new(
            format!("Save validated changes to {}?", file.display()),
            b(Ink::Paper),
        )],
    });
    body.push(Line::new());
    let mut summary = Line::new();
    summary.push("added ", s(Ink::Dim));
    summary.push(added.to_string(), b(Ink::Good));
    summary.push("  removed ", s(Ink::Dim));
    summary.push(removed.to_string(), b(Ink::Fire));
    body.push(summary.fitted(inner));
    body.push(Line::new());
    if preview.is_empty() {
        body.push(Line::plain("No textual changes detected."));
    } else {
        for p in preview.iter().take(40) {
            let mut l = Line::new();
            let ink = if p.starts_with('+') {
                Ink::Good
            } else if p.starts_with('-') {
                Ink::Fire
            } else {
                Ink::Dim
            };
            l.push(clip(p, inner), s(ink));
            body.push(l.fitted(inner));
        }
    }
    body.push(Line::new());
    body.extend(wrapped_lines(
        "",
        &format!(
            "Container: {name}. A backup is created before the original is atomically replaced. Validation already passed `docker compose config`. Saving never restarts or redeploys the stack."
        ),
        inner,
        s(Ink::Dim),
        s(Ink::Ink),
    ));
    body.push(Line::new());
    let mut yes = Line::new();
    yes.push("Press ", s(Ink::Ink));
    yes.push("Y", b(Ink::Warn));
    yes.push(
        " to save the file. Any other key cancels and discards the candidate.",
        s(Ink::Ink),
    );
    body.extend(wrapped_lines(
        "",
        &yes.text(),
        inner,
        s(Ink::Ink),
        s(Ink::Ink),
    ));
    boxed("confirm compose save", None, body, width)
}

/// Render the active modal in full; `render_screen` applies the shared scroll
/// offset and viewport slice so modal content can scroll like any other view.
pub fn render_modal(
    snapshot: &Snapshot,
    cfg: &Config,
    health: &Health,
    ui: &UiState,
    _view_h: usize,
    width: usize,
    _now: u64,
) -> Vec<Line> {
    let all: Vec<Line> = match &ui.modal {
        Modal::None => Vec::new(),
        Modal::Help => help_lines(cfg, width),
        Modal::Audit { .. } => audit_lines(cfg, ui, width),
        Modal::Menu {
            service_idx,
            choice,
        } => menu_panel(snapshot, cfg, health, ui, *service_idx, *choice, width),
        Modal::Confirm {
            service_idx,
            action,
        } => confirm_panel(snapshot, cfg, health, *service_idx, *action, width),
        Modal::ContainerDetail { service_idx } => {
            container_detail_panel(snapshot, cfg, health, *service_idx, width)
        }
        Modal::Logs {
            service_idx,
            lines,
            error,
        } => logs_panel(*service_idx, lines, error, width),
        Modal::UnitAction {
            unit,
            choice,
            confirm,
        } => {
            let inner = width.saturating_sub(4).max(1);
            let mut body = wrapped_lines("", &unit.unit, inner, b(Ink::Paper), b(Ink::Paper));
            for (i, action) in crate::actions::unit_actions(unit).iter().enumerate() {
                if *choice == i {
                    body.push(Line {
                        spans: vec![Span::new(format!("› {}", action.as_str()), b(Ink::Warn))],
                    });
                } else if !confirm {
                    body.push(Line::plain(format!("  {}", action.as_str())));
                }
            }
            body.extend(wrapped_lines("",if *confirm {"Y to proceed with sudo. This can interrupt connections and dependent services. Any other key cancels."} else {"Select an operation. Enter to review."},inner,s(Ink::Dim),s(Ink::Ink)));
            boxed(
                if *confirm {
                    "confirm service action"
                } else {
                    "service actions"
                },
                None,
                body,
                width,
            )
        }
        Modal::UnitDetail { unit } => unit_detail_panel(unit, width),
        Modal::ComposeConfirm {
            service_idx,
            file,
            added,
            removed,
            preview,
            ..
        } => compose_confirm_panel(
            snapshot,
            *service_idx,
            file,
            *added,
            *removed,
            preview,
            width,
        ),
    };
    all
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::Config;
    use crate::fixture;
    use crate::logic;

    fn base_ui(modal: Modal) -> UiState {
        UiState {
            view: View::Services,
            modal,
            ..Default::default()
        }
    }

    #[test]
    fn menu_offers_only_safe_actions_for_state() {
        let now = 1_800_000_000;
        let snap = fixture::fixture("good", now);
        let n8n = snap
            .docker
            .containers
            .iter()
            .find(|c| c.name == "n8n")
            .unwrap();
        assert_eq!(
            menu_actions(n8n),
            vec![ActionKind::Restart, ActionKind::Stop]
        );
        let paperless = snap
            .docker
            .containers
            .iter()
            .find(|c| c.name == "paperless")
            .unwrap();
        assert_eq!(menu_actions(paperless), vec![ActionKind::Start]);
        let mut busy = n8n.clone();
        busy.state = "restarting".into();
        assert!(menu_actions(&busy).is_empty());
    }

    #[test]
    fn confirm_modal_requires_explicit_y_and_names_target() {
        let now = 1_800_000_000;
        let snap = fixture::fixture("good", now);
        let mut cfg = Config {
            services: crate::config::default_services(),
            ..Config::default()
        };
        cfg.actions.enabled = true;
        let health = logic::evaluate(&snap, &cfg, now);
        let ui = base_ui(Modal::Confirm {
            service_idx: 0,
            action: ActionKind::Restart,
        });
        let text = render_screen(&snap, &cfg, &health, &ui, now, 110, 38).plain();
        assert!(text.contains("restart n8n"), "{text}");
        assert!(text.contains("Press Y to restart n8n"), "{text}");
        assert!(text.contains("Any other key cancels"), "{text}");
        assert!(text.contains("CONFIRMATION REQUIRED"), "{text}");
        assert!(text.contains("audit:"), "{text}");
    }

    #[test]
    fn read_only_service_menu_explains_the_lock() {
        let now = 1_800_000_000;
        let snap = fixture::fixture("good", now);
        let mut cfg = Config {
            services: crate::config::default_services(),
            ..Config::default()
        };
        cfg.actions.enabled = true;
        let health = logic::evaluate(&snap, &cfg, now);
        let portainer = snap
            .docker
            .containers
            .iter()
            .position(|c| c.name == "portainer")
            .unwrap();
        let ui = base_ui(Modal::Menu {
            service_idx: portainer,
            choice: 0,
        });
        let text = render_screen(&snap, &cfg, &health, &ui, now, 110, 40).plain();
        assert!(text.contains("READ ONLY"), "{text}");
        assert!(text.contains("not allowlisted"), "{text}");
        assert!(text.contains("LOCKED"), "{text}");
    }

    #[test]
    fn help_and_audit_panels_are_keyboard_discoverable() {
        let now = 1_800_000_000;
        let snap = fixture::fixture("good", now);
        let cfg = Config::default();
        let health = logic::evaluate(&snap, &cfg, now);
        let help = render_screen(&snap, &cfg, &health, &base_ui(Modal::Help), now, 100, 36).plain();
        assert!(help.contains("WATCHTOWER HELP"));
        assert!(help.contains("Esc"));
        let audit = render_screen(
            &snap,
            &cfg,
            &health,
            &base_ui(Modal::Audit {
                lines: vec!["22:13:20 UTC  result  restart".into()],
                error: None,
            }),
            now,
            100,
            36,
        )
        .plain();
        assert!(audit.contains("22:13:20 UTC"));
    }

    #[test]
    fn stale_confirm_panel_shows_lock_reason() {
        let now = 1_800_000_000;
        let snap = fixture::fixture("stale", now);
        let cfg = Config::default();
        let health = logic::evaluate(&snap, &cfg, now);
        let ui = base_ui(Modal::Confirm {
            service_idx: 0,
            action: ActionKind::Restart,
        });
        let text = render_screen(&snap, &cfg, &health, &ui, now, 110, 38).plain();
        assert!(text.contains("PAUSED"));
        assert!(text.contains("Actions are locked until fresh data returns"));
    }
    #[test]
    fn container_logs_modal_scrolls_with_pinned_chrome() {
        let now = 1_800_000_000;
        let snap = fixture::fixture("good", now);
        let cfg = Config::default();
        let health = logic::evaluate(&snap, &cfg, now);
        let lines: Vec<String> = (0..100).map(|i| format!("log line {i:03}")).collect();
        let ui = UiState {
            view: View::Services,
            modal: Modal::Logs {
                service_idx: 0,
                lines,
                error: None,
            },
            scroll: 0,
            ..Default::default()
        };
        let top = render_screen(&snap, &cfg, &health, &ui, now, 80, 24);
        assert!(top.max_scroll > 0);
        assert!(top.plain().contains("log line 000"));
        assert!(!top.plain().contains("log line 099"));

        let mut mid = ui.clone();
        mid.scroll = 10;
        let mid_screen = render_screen(&snap, &cfg, &health, &mid, now, 80, 24);
        let mid_text = mid_screen.plain();
        assert!(!mid_text.contains("log line 000"), "{mid_text}");
        assert!(mid_text.contains("log line 010"), "{mid_text}");
        assert!(mid_text.lines().last().unwrap().contains("Esc back"));

        let mut end = ui.clone();
        end.scroll = top.max_scroll;
        let end_screen = render_screen(&snap, &cfg, &health, &end, now, 80, 24);
        let end_text = end_screen.plain();
        assert!(end_text.contains("log line 099"), "{end_text}");
        assert!(end_text.lines().last().unwrap().contains("Esc back"));

        let mut beyond = ui;
        beyond.scroll = top.max_scroll + 100;
        let beyond_text = render_screen(&snap, &cfg, &health, &beyond, now, 80, 24).plain();
        assert_eq!(beyond_text, end_text, "scroll clamps at the final page");
    }
}
