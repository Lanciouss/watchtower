use super::*;
use crate::collector::systemd::filter_units;
use crate::logic::tone_for_pct;
use crate::model::*;
use crate::util::mib_label;

#[derive(Clone, Copy, Debug)]
struct Cols {
    name: usize,
    state: usize,
    health: usize,
    restarts: usize,
    cpu: usize,
    ram: usize,
    http: usize,
    actions: usize,
}

fn cols_for(width: usize) -> Cols {
    if width >= 92 {
        Cols {
            name: (width - 68).min(46),
            state: 9,
            health: 9,
            restarts: 3,
            cpu: 6,
            ram: 9,
            http: 14,
            actions: 10,
        }
    } else if width >= 72 {
        Cols {
            name: width - 59,
            state: 9,
            health: 8,
            restarts: 3,
            cpu: 5,
            ram: 8,
            http: 13,
            actions: 0,
        }
    } else if width >= 56 {
        Cols {
            name: 10,
            state: 8,
            health: 8,
            restarts: 2,
            cpu: 5,
            ram: 7,
            http: 8,
            actions: 0,
        }
    } else {
        let name = width.saturating_sub(2 + 7 + 7 + 8 + 3).max(6);
        Cols {
            name,
            state: 7,
            health: 7,
            restarts: 0,
            cpu: 0,
            ram: 0,
            http: 8,
            actions: 0,
        }
    }
}

fn summary_box(snapshot: &Snapshot, summary: &str, tone: Tone, width: usize) -> Vec<Line> {
    let inner = width.saturating_sub(4).max(8);
    let mut body = Vec::new();
    body.extend(wrapped_lines(
        "",
        summary,
        inner,
        tone_style(tone, true),
        s(Ink::Ink),
    ));
    let sys = if snapshot.systemd.available {
        if snapshot.systemd.units.is_empty() {
            "systemd: 0 services discovered".to_string()
        } else {
            let failed = snapshot
                .systemd
                .units
                .iter()
                .filter(|u| u.state.eq_ignore_ascii_case("failed"))
                .count();
            if failed > 0 {
                format!(
                    "systemd: {} discovered   {} failed",
                    snapshot.systemd.units.len(),
                    failed
                )
            } else {
                format!(
                    "systemd: {} services discovered",
                    snapshot.systemd.units.len()
                )
            }
        }
    } else {
        "systemd: unavailable".to_string()
    };
    let mut meta = Line::new();
    meta.push(
        sys,
        if snapshot.systemd.units.iter().any(|u| u.state == "failed") {
            b(Ink::Warn)
        } else {
            s(Ink::Dim)
        },
    );
    meta.push("    ← System    → Docker    A Actions", s(Ink::Ink));
    body.push(meta.fitted(inner));
    // No global severity badge in the Services summary; the summary text and
    // per-row states carry the detail.
    boxed("services", None, body, width)
}

fn http_cell(c: &ContainerFacts, health: &Health) -> (String, Ink, bool) {
    let map =
        |tone: Tone, bold: bool| -> (Ink, bool) { (tone_ink(tone_or_stale(tone, health)), bold) };
    if !c.is_running() {
        if c.is_crashed() {
            let (ink, bold) = map(Tone::Fire, true);
            return ("refused".into(), ink, bold);
        }
        return ("n/a".into(), Ink::Dim, false);
    }
    match &c.http {
        Some(http) if http.ok() => {
            let ms = http.latency_ms;
            let text = match (http.status_code, ms) {
                (Some(code), Some(ms)) => format!("{code}   {ms}ms"),
                (Some(code), None) => format!("{code}"),
                (None, _) => "ok".into(),
            };
            let tone = if ms.map(|m| m >= 1000).unwrap_or(false) {
                Tone::Warn
            } else {
                Tone::Good
            };
            let (ink, bold) = map(tone, false);
            (text, ink, bold)
        }
        Some(http) => {
            let text = http
                .status_code
                .map(|c| format!("{c} error"))
                .unwrap_or_else(|| "unreachable".into());
            let (ink, bold) = map(Tone::Fire, true);
            (text, ink, bold)
        }
        None => ("n/a".into(), Ink::Dim, false),
    }
}

fn state_cell(c: &ContainerFacts, health: &Health) -> (String, Ink, bool) {
    if c.is_running() {
        if c.state == "restarting" {
            (
                c.state.clone(),
                tone_ink(tone_or_stale(Tone::Warn, health)),
                true,
            )
        } else {
            (
                c.state.clone(),
                tone_ink(tone_or_stale(Tone::Good, health)),
                false,
            )
        }
    } else if c.is_crashed() {
        (
            "offline".into(),
            tone_ink(tone_or_stale(Tone::Fire, health)),
            true,
        )
    } else {
        ("off".into(), Ink::Dim, false)
    }
}

fn health_cell(c: &ContainerFacts, health: &Health) -> (String, Ink, bool) {
    if !c.is_running() {
        return ("n/a".into(), Ink::Dim, false);
    }
    let raw = if c.health.trim().is_empty() {
        "n/a"
    } else {
        c.health.as_str()
    };
    match raw {
        "healthy" => (
            raw.into(),
            tone_ink(tone_or_stale(Tone::Good, health)),
            false,
        ),
        "unhealthy" => (
            raw.into(),
            tone_ink(tone_or_stale(Tone::Fire, health)),
            true,
        ),
        "starting" | "degraded" => (
            raw.into(),
            tone_ink(tone_or_stale(Tone::Warn, health)),
            false,
        ),
        other => (other.into(), Ink::Dim, false),
    }
}

fn table_header(cols: &Cols, width: usize) -> Line {
    let mut l = Line::new();
    l.push("  ", s(Ink::Dim));
    l.push(pad_right("SERVICE", cols.name), s(Ink::Dim));
    l.push(" ", s(Ink::Dim));
    l.push(pad_right("STATE", cols.state), s(Ink::Dim));
    l.push(" ", s(Ink::Dim));
    l.push(pad_right("HEALTH", cols.health), s(Ink::Dim));
    if cols.restarts > 0 {
        l.push(" ", s(Ink::Dim));
        l.push(pad_left("RST", cols.restarts), s(Ink::Dim));
    }
    if cols.cpu > 0 {
        l.push(" ", s(Ink::Dim));
        l.push(pad_left("CPU", cols.cpu), s(Ink::Dim));
    }
    if cols.ram > 0 {
        l.push(" ", s(Ink::Dim));
        l.push(pad_left("RAM", cols.ram), s(Ink::Dim));
    }
    l.push(" ", s(Ink::Dim));
    l.push(pad_right("HTTP CHECK", cols.http), s(Ink::Dim));
    if cols.actions > 0 {
        l.push(" ", s(Ink::Dim));
        l.push(pad_right("ACTIONS", cols.actions), s(Ink::Dim));
    }
    l.fitted(width)
}

fn container_row(
    c: &ContainerFacts,
    idx: usize,
    selected: bool,
    cols: &Cols,
    cfg: &Config,
    health: &Health,
    width: usize,
) -> Line {
    let t = &cfg.thresholds;
    let dim_all = !c.is_running() && !c.is_crashed();
    let name = if c.name.trim().is_empty() {
        c.container_name.as_str()
    } else {
        c.name.as_str()
    };
    let selected_style = if selected {
        b(Ink::Paper)
    } else if dim_all {
        s(Ink::Dim)
    } else {
        b(Ink::Ink)
    };
    let mut l = Line::new();
    l.push(
        if selected { "› " } else { "  " },
        b(if selected { Ink::Paper } else { Ink::Dim }),
    );
    l.push(pad_right(name, cols.name), selected_style);
    l.push(" ", s(Ink::Ink));

    let (st, st_ink, st_bold) = state_cell(c, health);
    l.push(
        pad_right(&st, cols.state),
        Style {
            ink: st_ink,
            bold: st_bold,
            underline: false,
        },
    );
    l.push(" ", s(Ink::Ink));

    let (hl, hl_ink, hl_bold) = health_cell(c, health);
    l.push(
        pad_right(&hl, cols.health),
        Style {
            ink: hl_ink,
            bold: hl_bold,
            underline: false,
        },
    );

    if cols.restarts > 0 {
        l.push(" ", s(Ink::Ink));
        let rt_ink = if dim_all {
            Ink::Dim
        } else if c.restarts == 0 {
            tone_ink(tone_or_stale(Tone::Good, health))
        } else {
            tone_ink(tone_or_stale(
                if c.is_crashed() {
                    Tone::Fire
                } else {
                    Tone::Warn
                },
                health,
            ))
        };
        l.push(
            pad_left(&c.restarts.to_string(), cols.restarts),
            Style {
                ink: rt_ink,
                bold: c.restarts > 0,
                underline: false,
            },
        );
    }
    if cols.cpu > 0 {
        l.push(" ", s(Ink::Ink));
        let (txt, ink, bold) = match c.cpu_pct {
            Some(v) if c.is_running() => (
                format!("{v:.1}%"),
                tone_ink(tone_or_stale(
                    tone_for_pct(Some(v), t.cpu_warn, t.cpu_fire, false),
                    health,
                )),
                false,
            ),
            _ => ("n/a".into(), Ink::Dim, false),
        };
        l.push(
            pad_left(&txt, cols.cpu),
            Style {
                ink,
                bold,
                underline: false,
            },
        );
    }
    if cols.ram > 0 {
        l.push(" ", s(Ink::Ink));
        let (txt, ink) = match c.mem_bytes {
            Some(v) if c.is_running() => {
                let ink = if health.stale { Ink::Stale } else { Ink::Ink };
                (mib_label(v), ink)
            }
            _ => ("n/a".into(), Ink::Dim),
        };
        l.push(pad_left(&txt, cols.ram), s(ink));
    }
    l.push(" ", s(Ink::Ink));
    let (htxt, hink, hbold) = http_cell(c, health);
    l.push(
        pad_right(&htxt, cols.http),
        Style {
            ink: hink,
            bold: hbold,
            underline: false,
        },
    );

    if cols.actions > 0 {
        l.push(" ", s(Ink::Ink));
        let (txt, ink) = if health.stale {
            ("paused".to_string(), Ink::Stale)
        } else if !cfg.actions.enabled {
            ("disabled".to_string(), Ink::Dim)
        } else if !c.allow_actions || c.state == "missing" {
            ("locked".to_string(), Ink::Dim)
        } else if c.is_busy() {
            ("busy".to_string(), Ink::Warn)
        } else {
            ("A menu".to_string(), Ink::Dim)
        };
        l.push(pad_right(&txt, cols.actions), s(ink));
    }
    let _ = idx;
    l.fitted(width)
}

fn render_systemd(
    snapshot: &Snapshot,
    health: &Health,
    ui: &UiState,
    width: usize,
    out: &mut Vec<Line>,
    limit: usize,
) {
    let facts = &snapshot.systemd;
    if !facts.available {
        out.push(heading("system services", "unavailable", width));
        let reason = facts
            .reason
            .as_deref()
            .unwrap_or("systemctl is not accessible on this host");
        out.extend(wrapped_lines(
            "  ",
            &format!("systemd inventory unavailable   {reason}"),
            width,
            s(tone_ink(tone_or_stale(Tone::Warn, health))),
            s(Ink::Ink),
        ));
        return;
    }
    let rows = filter_units(facts, &ui.systemd_search, ui.systemd_filter);
    let right = if health.stale {
        format!("last known   {} of {} shown", rows.len(), facts.units.len())
    } else {
        format!(
            "{}–{} of {} matched",
            window_start(ui.systemd_selected, limit) + usize::from(!rows.is_empty()),
            (window_start(ui.systemd_selected, limit) + limit).min(rows.len()),
            rows.len()
        )
    };
    out.push(heading("system services", &right, width));
    let mut controls = Line::new();
    controls.push("  filter ", s(Ink::Dim));
    controls.push(
        ui.systemd_filter.label(),
        b(if ui.services_focus == ServicesPane::Systemd {
            Ink::Paper
        } else {
            Ink::Ink
        }),
    );
    controls.push("    search ", s(Ink::Dim));
    if ui.systemd_searching {
        controls.push("▌", b(Ink::Good));
    }
    let query = if ui.systemd_search.is_empty() {
        if ui.systemd_searching {
            "type to search".to_string()
        } else {
            "(press /)".to_string()
        }
    } else {
        format!("\"{}\"", ui.systemd_search)
    };
    controls.push(
        query,
        s(if ui.systemd_search.is_empty() {
            Ink::Faint
        } else {
            Ink::Paper
        }),
    );
    controls.push("    F filter    Enter details    A actions", s(Ink::Faint));
    out.push(controls.fitted(width));
    if rows.is_empty() {
        out.push(
            Line::plain(if facts.units.is_empty() {
                "  systemd answered, but no service units were discovered"
            } else {
                "  no systemd units match this filter/search"
            })
            .fitted(width),
        );
        return;
    }
    let (unit_w, state_w, enabled_w) = if width >= 96 {
        (30, 11, 11)
    } else if width >= 72 {
        (22, 10, 10)
    } else {
        (14, 8, 8)
    };
    let desc_w = width
        .saturating_sub(2 + unit_w + 1 + state_w + 1 + enabled_w + 1)
        .max(4);
    let mut head = Line::new();
    head.push("  ", s(Ink::Dim));
    head.push(pad_right("UNIT", unit_w), s(Ink::Dim));
    head.push(" ", s(Ink::Dim));
    head.push(pad_right("STATE", state_w), s(Ink::Dim));
    head.push(" ", s(Ink::Dim));
    head.push(pad_right("ENABLED", enabled_w), s(Ink::Dim));
    head.push(" ", s(Ink::Dim));
    head.push(pad_right("DESCRIPTION", desc_w), s(Ink::Dim));
    out.push(head.fitted(width));
    for (idx, u) in rows
        .iter()
        .enumerate()
        .skip(window_start(ui.systemd_selected, limit))
        .take(limit)
    {
        let selected = ui.services_focus == ServicesPane::Systemd && idx == ui.systemd_selected;
        let mut l = Line::new();
        l.push(
            if selected { "› " } else { "  " },
            b(if selected { Ink::Paper } else { Ink::Dim }),
        );
        l.push(
            pad_right(&clip(&u.unit, unit_w), unit_w),
            if selected { b(Ink::Paper) } else { b(Ink::Ink) },
        );
        l.push(" ", s(Ink::Ink));
        let state_ink = tone_ink(tone_or_stale(systemd_state_tone(&u.state), health));
        l.push(
            pad_right(&clip(&u.state, state_w), state_w),
            if u.state.eq_ignore_ascii_case("failed") {
                Style {
                    ink: state_ink,
                    bold: true,
                    underline: false,
                }
            } else {
                s(state_ink)
            },
        );
        l.push(" ", s(Ink::Ink));
        let en_ink = if health.stale {
            Ink::Stale
        } else {
            match u.enabled.to_ascii_lowercase().as_str() {
                "enabled" => Ink::Good,
                "masked" => Ink::Fire,
                "disabled" => Ink::Dim,
                _ => Ink::Ink,
            }
        };
        l.push(
            pad_right(&clip(&u.enabled, enabled_w), enabled_w),
            s(en_ink),
        );
        l.push(" ", s(Ink::Ink));
        l.push(clip(&u.description, desc_w), s(Ink::Dim));
        out.push(l.fitted(width));
    }
}

fn systemd_state_tone(state: &str) -> Tone {
    match state.to_ascii_lowercase().as_str() {
        "active" | "reloading" => Tone::Good,
        "failed" => Tone::Fire,
        "activating" | "deactivating" => Tone::Warn,
        _ => Tone::Stale,
    }
}

fn render_containers(
    snapshot: &Snapshot,
    cfg: &Config,
    health: &Health,
    ui: &UiState,
    width: usize,
    out: &mut Vec<Line>,
    limit: usize,
) {
    let d = &snapshot.docker;
    let right = if health.stale {
        "last known".to_string()
    } else if d.available {
        format!(
            "{}–{} of {}",
            window_start(ui.selected, limit) + usize::from(!d.containers.is_empty()),
            (window_start(ui.selected, limit) + limit).min(d.containers.len()),
            d.containers.len()
        )
    } else {
        "unavailable".to_string()
    };
    out.push(heading("docker containers", &right, width));
    if !d.available {
        let (text, ink) = if d.enabled {
            (
                format!(
                    "Docker unavailable   {}. No container rows are shown because no real data was collected.",
                    d.reason.as_deref().unwrap_or("no reason reported")
                ),
                Ink::Warn,
            )
        } else {
            (
                "Docker monitoring disabled in config ([collectors].docker_enabled = false)."
                    .to_string(),
                Ink::Dim,
            )
        };
        out.extend(wrapped_lines("  ", &text, width, s(ink), s(Ink::Ink)));
        return;
    }
    if d.containers.is_empty() {
        out.push(
            Line::plain("  Docker answered, but no containers exist on this host.").fitted(width),
        );
        return;
    }
    let cols = cols_for(width);
    out.push(table_header(&cols, width));
    for (idx, c) in d
        .containers
        .iter()
        .enumerate()
        .skip(window_start(ui.selected, limit))
        .take(limit)
    {
        let selected = ui.services_focus == ServicesPane::Docker && idx == ui.selected;
        out.push(container_row(c, idx, selected, &cols, cfg, health, width));
    }
}

fn window_start(selected: usize, capacity: usize) -> usize {
    selected.saturating_add(1).saturating_sub(capacity)
}

pub fn render_services(
    snapshot: &Snapshot,
    cfg: &Config,
    health: &Health,
    ui: &UiState,
    view_h: usize,
    width: usize,
    _now: u64,
) -> Vec<Line> {
    let compact = view_h < 32;
    let mut out: Vec<Line> = Vec::new();
    let summary = &health.service_summary;
    out.extend(summary_box(snapshot, &summary.text, summary.tone, width));
    if health.stale {
        let mut cap = Line::new();
        cap.push("LAST KNOWN", b(Ink::Stale));
        cap.push(
            format!(
                "   last refreshed {}s ago   actions paused: heartbeat exceeds stale_after {}s",
                health.age_secs, cfg.thresholds.stale_after_secs
            ),
            s(Ink::Stale),
        );
        out.extend(wrapped_lines(
            "",
            &cap.text(),
            width,
            s(Ink::Stale),
            s(Ink::Ink),
        ));
    }
    if !compact {
        out.push(Line::new());
    }
    // Keep both tables and the summary fixed. Only the row windows move.
    let units = filter_units(&snapshot.systemd, &ui.systemd_search, ui.systemd_filter)
        .len()
        .max(1);
    let containers = snapshot.docker.containers.len().max(1);
    let budget = view_h.saturating_sub(out.len() + 5 + usize::from(!compact));
    let system = ui.services_focus == ServicesPane::Systemd;
    let (active, other) = if system {
        (units, containers)
    } else {
        (containers, units)
    };
    let other_h = other
        .min((budget / 3).max(budget.saturating_sub(active)))
        .max(1);
    let active_h = budget.saturating_sub(other_h).max(1);
    let (sh, dh) = if system {
        (active_h, other_h)
    } else {
        (other_h, active_h)
    };
    if budget < 2 {
        out.clear();
        out.push(
            Line::plain(if system {
                "← System services      → Docker"
            } else {
                "← System services      → Docker containers"
            })
            .fitted(width),
        );
        if system {
            render_systemd(
                snapshot,
                health,
                ui,
                width,
                &mut out,
                view_h.saturating_sub(4).max(1),
            );
        } else {
            render_containers(
                snapshot,
                cfg,
                health,
                ui,
                width,
                &mut out,
                view_h.saturating_sub(3).max(1),
            );
        }
        return out;
    }
    let start = out.len();
    render_systemd(snapshot, health, ui, width, &mut out, sh);
    out.truncate(start + 3 + sh);
    if !compact {
        out.push(Line::new());
    }
    render_containers(snapshot, cfg, health, ui, width, &mut out, dh);
    out.truncate(view_h);
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::Config;
    use crate::fixture;
    use crate::logic;

    fn screen(state: &str, view: View, w: usize, h: usize) -> Screen {
        let now = 1_800_000_000;
        let snap = fixture::fixture(state, now);
        let cfg = Config::default();
        let health = logic::evaluate(&snap, &cfg, now);
        let ui = UiState {
            view,
            ..Default::default()
        };
        render_screen(&snap, &cfg, &health, &ui, now, w, h)
    }

    #[test]
    fn long_inventories_pin_summary_and_columns_through_last_row() {
        let now = 1_800_000_000;
        let mut snap = fixture::fixture("good", now);
        snap.systemd
            .units
            .resize(400, snap.systemd.units[0].clone());
        snap.docker
            .containers
            .resize(60, snap.docker.containers[0].clone());
        snap.systemd.units[399].unit = "last.service".into();
        snap.docker.containers[59].name = "last-docker".into();
        let cfg = Config::default();
        let health = logic::evaluate(&snap, &cfg, now);
        for (w, h) in [(80, 24), (100, 30), (120, 40), (160, 45)] {
            for pane in [ServicesPane::Docker, ServicesPane::Systemd] {
                let mut ui = UiState {
                    view: View::Services,
                    services_focus: pane,
                    ..Default::default()
                };
                let first = render_screen(&snap, &cfg, &health, &ui, now, w, h);
                ui.systemd_selected = 399;
                ui.selected = 59;
                let last = render_screen(&snap, &cfg, &health, &ui, now, w, h);
                assert_eq!(last.max_scroll, 0);
                assert!(last.focus_row.is_some());
                for label in ["─ SERVICES ", "UNIT ", "SERVICE "] {
                    let pos = |screen: &Screen| {
                        screen
                            .lines
                            .iter()
                            .position(|l| l.text().contains(label))
                            .unwrap()
                    };
                    assert_eq!(pos(&first), pos(&last));
                }
                assert!(last.plain().contains("last.service"));
                assert!(last.plain().contains("last-docker"));
            }
        }
    }

    #[test]
    fn services_view_lists_systemd_and_docker_without_n8n_runs_cards() {
        let text = screen("good", View::Services, 140, 64).plain();
        for needle in [
            "SYSTEM SERVICES",
            "DOCKER CONTAINERS",
            "UNIT",
            "STATE",
            "ENABLED",
            "DESCRIPTION",
            "ssh.service",
            "SERVICE",
            "HEALTH",
            "HTTP CHECK",
            "chromadb",
            "searxng",
            "portainer",
        ] {
            assert!(text.contains(needle), "missing {needle} in:\n{text}");
        }
        assert!(!text.contains("LAST SUCCESSFUL RUN"), "{text}");
        assert!(!text.contains("n8n runs"), "{text}");
        assert!(!text.contains("VRAM IN USE"), "{text}");
        assert!(!text.contains("ON FIRE"), "{text}");
        assert!(!text.contains("● ALL GOOD"), "{text}");
    }

    #[test]
    fn systemd_inventory_scrolls_complete_inventory_and_filters() {
        let now = 1_800_000_000;
        let snap = fixture::fixture("good", now);
        let cfg = Config::default();
        let health = logic::evaluate(&snap, &cfg, now);
        let mut ui = UiState {
            view: View::Services,
            services_focus: ServicesPane::Systemd,
            ..Default::default()
        };
        ui.systemd_filter = crate::collector::systemd::SystemdFilter::Failed;
        let text = render_screen(&snap, &cfg, &health, &ui, now, 120, 80).plain();
        assert!(text.contains("FAILED") || text.contains("Failed"));
        let mut ui2 = ui.clone();
        ui2.systemd_filter = crate::collector::systemd::SystemdFilter::All;
        ui2.systemd_search = "ssh".into();
        let text2 = render_screen(&snap, &cfg, &health, &ui2, now, 120, 80).plain();
        assert!(text2.contains("ssh.service"), "{text2}");
    }

    #[test]
    fn stale_services_use_caption_and_lock_reason_not_question_marks() {
        let text = screen("stale", View::Services, 120, 70).plain();
        assert!(text.contains("LAST KNOWN"), "{text}");
        assert!(text.contains("actions paused"), "{text}");
        assert!(text.contains("last refreshed 94s ago"), "{text}");
        assert!(!text.contains("? running"), "{text}");
        assert!(!text.contains("? healthy"), "{text}");
        assert!(text.contains("paused"), "{text}");
    }

    #[test]
    fn docker_unavailable_never_synthesizes_rows() {
        let now = 1_800_000_000;
        let mut snap = fixture::fixture("good", now);
        snap.docker.available = false;
        snap.docker.reason = Some("socket not found".into());
        snap.docker.containers.clear();
        let cfg = Config::default();
        let health = logic::evaluate(&snap, &cfg, now);
        let ui = UiState {
            view: View::Services,
            ..Default::default()
        };
        let text = render_screen(&snap, &cfg, &health, &ui, now, 120, 50).plain();
        assert!(text.contains("Docker unavailable"), "{text}");
        assert!(text.contains("socket not found"), "{text}");
    }
}
