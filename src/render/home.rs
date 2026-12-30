use super::*;
use crate::art::{mini_scene_grid, scene_grid, COMPACT_HEIGHT, MINI_HEIGHT, SCENE_HEIGHT};
use crate::logic::tone_for_pct;
use crate::model::{Snapshot, Tone};
use crate::util::{age_short, gib_label, heartbeat_label, pct_label, rate_label, uptime_label};

fn scene_style(kind: SceneKind) -> Style {
    use SceneKind::*;
    match kind {
        Tower => s(Ink::Rgb(186, 194, 187)),
        Lamp => b(Ink::Rgb(255, 227, 155)),
        Gallery | Lantern | Window => s(Ink::Rgb(225, 229, 222)),
        Rail => s(Ink::Rgb(140, 150, 144)),
        Band => s(Ink::Rgb(104, 118, 111)),
        StripeDark | Rock => s(Ink::Rgb(78, 92, 85)),
        Door => s(Ink::Rgb(144, 156, 149)),
        LampDim => s(Ink::Rgb(204, 171, 115)),
        LampOff => b(Ink::Rgb(120, 130, 124)),
        TowerGlow => b(Ink::Rgb(255, 226, 160)),
        TowerGlowDim => s(Ink::Rgb(214, 190, 135)),
        Star => s(Ink::Rgb(127, 137, 131)),
        StarBright => b(Ink::Rgb(230, 232, 225)),
        Beam => b(Ink::Rgb(183, 191, 184)),
        BeamDim => s(Ink::Rgb(103, 115, 108)),
        Cloud => s(Ink::Rgb(154, 163, 157)),
        Fog => s(Ink::Rgb(127, 137, 146)),
        Flame => b(Ink::Warn),
        FlameHot => b(Ink::Fire),
        FlameEmber => s(Ink::Rgb(201, 131, 59)),
        Wave => s(Ink::Rgb(86, 104, 96)),
        WaveBright => s(Ink::Rgb(124, 141, 133)),
        WaveDim => s(Ink::Rgb(58, 71, 65)),
        Blank => s(Ink::Dim),
    }
}

fn scene_caption(health: &Health) -> &'static str {
    if health.stale {
        "BEACON LOST   LAST KNOWN"
    } else {
        match health.tone {
            Tone::Good => "BEACON ACTIVE",
            Tone::Warn => "BEACON WARNING   CLOUDS GATHERING",
            Tone::Fire => "BEACON ALERT   TOWER UNDER PRESSURE",
            Tone::Stale => "BEACON LOST   LAST KNOWN",
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum SceneVariant {
    Full,
    Compact,
    Mini,
}

fn scene_lines(health: &Health, ui: &UiState, variant: SceneVariant) -> Vec<Line> {
    let stale = health.stale;
    let fire = !stale && health.tone == Tone::Fire;
    let warn = !stale && health.tone == Tone::Warn;
    let phase = if ui.paused || stale {
        0.0
    } else if fire {
        (ui.frame as f64 * 0.11) % std::f64::consts::TAU
    } else if warn {
        (ui.frame as f64 * 0.055) % std::f64::consts::TAU
    } else {
        (ui.frame as f64 * 0.045) % std::f64::consts::TAU
    };
    let tick = if ui.paused { 0 } else { ui.frame };
    let grid = match variant {
        SceneVariant::Full => scene_grid(stale, warn, fire, phase, tick, false, false),
        SceneVariant::Compact => scene_grid(stale, warn, fire, phase, tick, true, false),
        SceneVariant::Mini => mini_scene_grid(stale, warn, fire, phase, tick, false),
    };
    let mut out = Vec::with_capacity(grid.len());
    for row in grid {
        let mut line = Line::new();
        let mut cur_style: Option<Style> = None;
        let mut buf = String::new();
        for (ch, kind) in row {
            let st = match kind {
                SceneKind::Beam | SceneKind::Lamp | SceneKind::TowerGlow if warn || fire => {
                    b(tone_ink(health.tone))
                }
                SceneKind::Beam => b(Ink::Rgb(255, 216, 134)),
                SceneKind::BeamDim => s(Ink::Rgb(157, 126, 78)),
                _ => scene_style(kind),
            };
            if cur_style != Some(st) {
                if let Some(prev) = cur_style {
                    line.push(std::mem::take(&mut buf), prev);
                }
                cur_style = Some(st);
            }
            buf.push(ch);
        }
        if let Some(prev) = cur_style {
            line.push(buf, prev);
        }
        out.push(line);
    }
    out
}

fn centered(line: Line, width: usize) -> Line {
    let w = line.width();
    if w >= width {
        return line.fitted(width);
    }
    let left = (width - w) / 2;
    let mut out = Line::new();
    if left > 0 {
        out.push(" ".repeat(left), s(Ink::Ink));
    }
    out.extend_line(&line);
    out.fitted(width)
}

fn right_scene(line: Line, width: usize) -> Line {
    let mut result = Line::new();
    result.push(" ".repeat(width.saturating_sub(SCENE_WIDTH)), s(Ink::Ink));
    result.extend_line(&centered(line, SCENE_WIDTH));
    result.fitted(width)
}

// Five pixels high, packed into three terminal rows with half blocks.
fn host_banner(name: &str, width: usize, compact: bool) -> Vec<Line> {
    let name = name.trim();
    let name = if name.is_empty() {
        "unknown host"
    } else {
        name
    };
    let plain = || wrapped_lines("", name, width, b(Ink::Paper), b(Ink::Paper));
    if compact || name.len().saturating_mul(4).saturating_sub(1) > width {
        return plain();
    }
    let mut lines = [String::new(), String::new(), String::new()];
    for (i, ch) in name.chars().enumerate() {
        // Each octal digit encodes a three-pixel horizontal scanline.
        let bits: u16 = match ch.to_ascii_uppercase() {
            'A' => 0o25755,
            'B' => 0o65656,
            'C' => 0o34443,
            'D' => 0o65556,
            'E' => 0o74647,
            'F' => 0o74644,
            'G' => 0o34553,
            'H' => 0o55755,
            'I' => 0o72227,
            'J' => 0o11152,
            'K' => 0o55655,
            'L' => 0o44447,
            'M' => 0o57755,
            'N' => 0o57555,
            'O' => 0o25552,
            'P' => 0o65644,
            'Q' => 0o25573,
            'R' => 0o65655,
            'S' => 0o34216,
            'T' => 0o72222,
            'U' => 0o55557,
            'V' => 0o55552,
            'W' => 0o55775,
            'X' => 0o55255,
            'Y' => 0o55222,
            'Z' => 0o71247,
            '0' => 0o75557,
            '1' => 0o26227,
            '2' => 0o71247,
            '3' => 0o71217,
            '4' => 0o55711,
            '5' => 0o74616,
            '6' => 0o34652,
            '7' => 0o71122,
            '8' => 0o25252,
            '9' => 0o25316,
            '-' => 0o00700,
            '.' => 0o00002,
            '_' => 0o00007,
            _ => return plain(),
        };
        for (r, line) in lines.iter_mut().enumerate() {
            if i > 0 {
                line.push(' ');
            }
            for x in (0..3).rev() {
                let pair = (bits as usize) << 3;
                let high = (pair >> (15 - r * 6 + x)) & 1;
                let low = (pair >> (12 - r * 6 + x)) & 1;
                line.push([' ', '▄', '▀', '█'][high * 2 + low]);
            }
        }
    }
    lines
        .into_iter()
        .map(|row| Line {
            spans: vec![Span::new(row, b(Ink::Paper))],
        })
        .collect()
}

fn hero_copy(snapshot: &Snapshot, health: &Health, width: usize, compact: bool) -> Vec<Line> {
    let tone = health.tone;
    let mut out = Vec::new();
    for row in crate::art::block_text(health.status()) {
        let mut l = Line::new();
        l.push(row, tone_style(tone, true));
        out.push(l);
    }
    if !compact {
        out.push(Line::new());
    }
    out.extend(host_banner(&snapshot.hostname, width, compact));
    for l in wrapped_lines("", &health.reason, width, s(Ink::Ink), s(Ink::Ink)) {
        out.push(l);
    }
    out.push(Line::new());

    let hb = if health.stale {
        format!("{}s ago", health.age_secs)
    } else {
        heartbeat_label(health.age_secs)
    };
    let uptime = snapshot
        .uptime_secs
        .map(uptime_label)
        .unwrap_or_else(|| "unavailable".into());
    let mut meta = Line::new();
    meta.push(
        "♥ ",
        Style {
            ink: tone_ink(tone),
            bold: true,
            underline: false,
        },
    );
    meta.push("heartbeat ", s(Ink::Dim));
    meta.push(
        hb.clone(),
        b(if health.stale { Ink::Stale } else { Ink::Paper }),
    );
    if health.stale {
        meta.push("  ", s(Ink::Ink));
        meta.push("last known", b(Ink::Stale));
    }
    let mut tail = Line::new();
    tail.push("   uptime ", s(Ink::Dim));
    tail.push(
        uptime,
        b(if health.stale { Ink::Stale } else { Ink::Paper }),
    );
    if meta.width() + tail.width() <= width {
        meta.extend_line(&tail);
        out.push(meta);
    } else {
        out.push(meta);
        let mut u = Line::new();
        u.push("  ", s(Ink::Ink));
        u.push("uptime ", s(Ink::Dim));
        u.push(
            snapshot
                .uptime_secs
                .map(uptime_label)
                .unwrap_or_else(|| "unavailable".into()),
            b(if health.stale { Ink::Stale } else { Ink::Paper }),
        );
        out.push(u);
    }
    out
}

fn recent_activity(snapshot: &Snapshot, now: u64, width: usize) -> Vec<Line> {
    let mut out = Vec::new();
    out.push(right_heading("recent activity", width));
    out.push(Line::plain("  WHEN       EVENT").fitted(width));
    if snapshot.activity.is_empty() {
        out.push(Line::plain("  no recorded events yet").fitted(width));
        return out;
    }
    for ev in snapshot
        .activity
        .iter()
        .take(crate::activity::HOME_EVENT_LIMIT)
    {
        let age = now.saturating_sub(ev.at_unix);
        let when = format!("{} ago", age_short(age));
        let mut l = Line::new();
        l.push("  ", s(Ink::Ink));
        l.push(pad_right(&when, 9), s(Ink::Dim));
        l.push("  ", s(Ink::Ink));

        let room = width.saturating_sub(2 + 9 + 2 + 2);
        l.push(clip(&ev.text, room.max(4)), tone_style(ev.tone, false));
        out.push(l.fitted(width));
    }
    out
}

fn metric_rows(
    label: &str,
    pct: Option<f64>,
    tone: Tone,
    note: &str,
    width: usize,
    bar_w: usize,
) -> Vec<Line> {
    let label_w = 11usize.min(width.saturating_sub(2)).max(6);
    let fixed = 2 + label_w + 1 + 5 + 1 + bar_w + 2;
    if width >= fixed + 8 {
        let mut l = Line::new();
        l.push("  ", s(Ink::Ink));
        l.push(pad_right(&clip(label, label_w), label_w), s(Ink::Dim));
        l.push(" ", s(Ink::Ink));
        let val = pct.map(pct_label).unwrap_or_else(|| "n/a".into());
        l.push(pad_left(&val, 5), b(tone_ink(tone)));
        l.push(" ", s(Ink::Ink));
        match pct {
            Some(v) => {
                l.extend_line(&bar(v, bar_w, tone).fitted(bar_w));
            }
            None => {
                l.push(" ".repeat(bar_w), s(Ink::Faint));
            }
        }
        l.push("  ", s(Ink::Ink));
        let avail = width.saturating_sub(fixed);
        l.push(clip(note, avail), s(Ink::Dim));
        return vec![l.fitted(width)];
    }
    // Narrow fallback: keep the label intact and the bar unbroken; put details
    // on a second aligned row rather than clipping the graph or the label.
    let bar_w = bar_w
        .min(width.saturating_sub(2 + label_w + 1 + 5 + 1))
        .max(1);
    let mut first = Line::new();
    first.push("  ", s(Ink::Ink));
    first.push(pad_right(&clip(label, label_w), label_w), s(Ink::Dim));
    first.push(" ", s(Ink::Ink));
    let val = pct.map(pct_label).unwrap_or_else(|| "n/a".into());
    first.push(pad_left(&val, 5), b(tone_ink(tone)));
    first.push(" ", s(Ink::Ink));
    match pct {
        Some(v) => {
            first.extend_line(&bar(v, bar_w, tone).fitted(bar_w));
        }
        None => {
            first.push(" ".repeat(bar_w), s(Ink::Faint));
        }
    }
    let mut second = Line::new();
    second.push("  ", s(Ink::Ink));
    second.push(clip(note, width.saturating_sub(2)), s(Ink::Dim));
    vec![first.fitted(width), second.fitted(width)]
}

fn cpu_note(cpu: &crate::model::CpuFacts) -> String {
    let mut parts = Vec::new();
    if let Some(cores) = cpu.cores {
        parts.push(format!("{cores} cores"));
    }
    if let Some(t) = cpu.temp_c {
        parts.push(format!("{t:.0}°C"));
    }
    if parts.is_empty() {
        cpu.error
            .clone()
            .unwrap_or_else(|| "no CPU reading".to_string())
    } else {
        parts.join("   ")
    }
}

fn gpu_note(gpu: &crate::model::GpuFacts) -> String {
    if !gpu.available {
        return format!(
            "unavailable   {}",
            gpu.reason.as_deref().unwrap_or("no NVIDIA GPU detected")
        );
    }
    let mut parts = Vec::new();
    if let Some(t) = gpu.temp_c {
        parts.push(format!("{t:.0}°C"));
    }
    if let Some(p) = gpu.power_w {
        parts.push(format!("{p:.0} W"));
    }
    if let Some(f) = gpu.fan_pct {
        parts.push(format!("fan {f:.0}%"));
    }
    if parts.is_empty() {
        "n/a   no telemetry fields returned".into()
    } else {
        parts.join("   ")
    }
}

fn vram_note(gpu: &crate::model::GpuFacts) -> String {
    if !gpu.available {
        return "unavailable".into();
    }
    match (gpu.vram_used_bytes, gpu.vram_total_bytes) {
        (Some(u), Some(t)) => format!("{} / {}", gib_label(u), gib_label(t)),
        (Some(u), None) => format!("{} used   total unknown", gib_label(u)),
        _ => "n/a   no VRAM reading".into(),
    }
}

fn mem_note(
    used: Option<u64>,
    total: Option<u64>,
    error: Option<&str>,
    unavailable_word: &str,
) -> String {
    match (used, total) {
        (Some(u), Some(t)) => format!("{} / {}", gib_label(u), gib_label(t)),
        _ => error.unwrap_or(unavailable_word).to_string(),
    }
}

fn net_tone(kind: &str, bps: u64, health: &Health) -> Tone {
    if health.stale {
        return Tone::Stale;
    }
    let mib = bps as f64 / 1_048_576.0;
    let (warn, fire) = if kind == "down" {
        (4.0, 20.0)
    } else {
        (2.0, 5.0)
    };
    if mib >= fire {
        Tone::Fire
    } else if mib >= warn {
        Tone::Warn
    } else {
        Tone::Good
    }
}

fn spark_text(values: &[u64], max_cells: usize) -> String {
    const BLOCKS: [char; 8] = ['▁', '▂', '▃', '▄', '▅', '▆', '▇', '█'];
    if values.is_empty() {
        return String::new();
    }
    let start = values.len().saturating_sub(max_cells);
    let slice = &values[start..];
    let max = slice.iter().copied().max().unwrap_or(0);
    if max == 0 {
        return std::iter::repeat(BLOCKS[0]).take(slice.len()).collect();
    }
    slice
        .iter()
        .map(|v| {
            let idx = ((*v as f64 / max as f64) * 7.0).round() as usize;
            BLOCKS[idx.min(7)]
        })
        .collect()
}

fn fill_right(left: Line, right: Line, width: usize) -> Line {
    let lw = left.width();
    let rw = right.width();
    let mut out = Line::new();
    out.extend_line(&left);
    if lw + rw < width {
        out.push(" ".repeat(width - lw - rw), s(Ink::Ink));
        out.extend_line(&right);
    } else {
        out.push(" ", s(Ink::Ink));
        out.extend_line(&right);
    }
    out.fitted(width)
}

fn network_graph(
    name: &str,
    arrow: &str,
    bps: u64,
    spark: &[u64],
    kind: &str,
    health: &Health,
    width: usize,
) -> Vec<Line> {
    let tone = net_tone(kind, bps, health);
    let label = if health.stale {
        format!("{arrow} {name}   last known")
    } else {
        format!("{arrow} {name}")
    };
    let mut head = Line::new();
    head.push("  ", s(Ink::Ink));
    head.push(label, s(Ink::Dim));
    let mut value = Line::new();
    value.push(rate_label(bps), b(tone_ink(tone)));
    value.push("  ", s(Ink::Ink));
    let mut out = vec![fill_right(head, value, width)];
    // Both download and upload keep their own sparkline directly below the
    // rate row. It is always drawn, even when the trend is flat.
    let spark_w = width.saturating_sub(2).max(4);
    let spark = if spark.is_empty() {
        "n/a".to_string()
    } else {
        spark_text(spark, spark_w)
    };
    let mut sl = Line::new();
    sl.push("  ", s(Ink::Ink));
    sl.push(spark, tone_style(tone, false));
    out.push(sl.fitted(width));
    out
}

fn probe_rows(net: &crate::model::NetworkFacts, health: &Health, width: usize) -> Vec<Line> {
    let p = &net.probe;
    let mut out = Vec::new();
    let loss_val: String;
    let latency_val: String;
    let loss_tone: Tone;
    let latency_tone: Tone;
    let mut note = String::new();
    if !p.available {
        loss_val = "unavailable".into();
        latency_val = "unavailable".into();
        loss_tone = Tone::Stale;
        latency_tone = Tone::Stale;
        if let Some(reason) = p.reason.as_deref().filter(|r| !r.trim().is_empty()) {
            note = reason.to_string();
        }
    } else if !p.has_samples() {
        loss_val = "pending".into();
        latency_val = "pending".into();
        loss_tone = Tone::Stale;
        latency_tone = Tone::Stale;
        note = "no completed probe samples yet".into();
    } else {
        let loss = p.loss_pct.unwrap_or(0.0);
        loss_val = format!("{loss:.1}%");
        loss_tone = if health.stale {
            Tone::Stale
        } else if loss >= 10.0 {
            Tone::Fire
        } else if loss > 0.0 {
            Tone::Warn
        } else {
            Tone::Good
        };
        latency_val = p
            .latency_ms
            .map(|ms| format!("{ms} ms"))
            .unwrap_or_else(|| "n/a".into());
        latency_tone = if health.stale {
            Tone::Stale
        } else if p.latency_ms.is_some() {
            Tone::Good
        } else {
            Tone::Warn
        };
        if !p.target.trim().is_empty() {
            note = if p.last_sample_unix.is_some() {
                format!("probe target {}   {} samples", p.target, p.sent)
            } else {
                format!("probe target {}", p.target)
            };
        }
    }
    let row = |label: &str, value: &str, tone: Tone| -> Line {
        let mut left = Line::new();
        left.push("  ", s(Ink::Ink));
        left.push(label.to_string(), s(Ink::Dim));
        let mut right = Line::new();
        right.push(value.to_string(), b(tone_ink(tone)));
        right.push("  ", s(Ink::Ink));
        fill_right(left, right, width)
    };
    out.push(row("Packet loss", &loss_val, loss_tone));
    out.push(row("Latency", &latency_val, latency_tone));
    if !note.is_empty() {
        let mut l = Line::new();
        l.push("  ", s(Ink::Ink));
        l.push(clip(&note, width.saturating_sub(2)), s(Ink::Dim));
        out.push(l.fitted(width));
    }
    out
}

fn compute_section(snapshot: &Snapshot, cfg: &Config, health: &Health, width: usize) -> Vec<Line> {
    let t = &cfg.thresholds;
    let bar_w = if width >= 54 {
        14
    } else if width >= 42 {
        10
    } else {
        8
    };
    let mut out = Vec::new();
    out.push(heading("compute", "", width));
    let cpu = &snapshot.cpu;
    let cpu_tone = tone_or_stale(
        tone_for_pct(cpu.pct, t.cpu_warn, t.cpu_fire, health.stale),
        health,
    );
    out.extend(metric_rows(
        "cpu",
        cpu.pct,
        cpu_tone,
        &cpu_note(cpu),
        width,
        bar_w,
    ));
    let gpu = &snapshot.gpu;
    let gpu_tone = tone_or_stale(
        tone_for_pct(gpu.utilization_pct, t.gpu_warn, t.gpu_fire, health.stale),
        health,
    );
    out.extend(metric_rows(
        "gpu",
        if gpu.available {
            gpu.utilization_pct
        } else {
            None
        },
        gpu_tone,
        &gpu_note(gpu),
        width,
        bar_w,
    ));
    let vram_tone = tone_or_stale(
        tone_for_pct(gpu.vram_pct(), t.vram_warn, t.vram_fire, health.stale),
        health,
    );
    out.extend(metric_rows(
        "vram",
        if gpu.available { gpu.vram_pct() } else { None },
        vram_tone,
        &vram_note(gpu),
        width,
        bar_w,
    ));
    out
}

fn memory_section(snapshot: &Snapshot, cfg: &Config, health: &Health, width: usize) -> Vec<Line> {
    let t = &cfg.thresholds;
    let bar_w = if width >= 54 {
        14
    } else if width >= 42 {
        10
    } else {
        8
    };
    let mut out = Vec::new();
    out.push(heading("memory & storage", "", width));
    let mem = &snapshot.memory;
    let ram_tone = tone_or_stale(
        tone_for_pct(mem.ram_pct, t.ram_warn, t.ram_fire, health.stale),
        health,
    );
    let ram_text = if mem.ram_pct.is_none() {
        mem_note(
            mem.ram_used_bytes,
            mem.ram_total_bytes,
            mem.error.as_deref(),
            "no RAM reading",
        )
    } else {
        mem_note(
            mem.ram_used_bytes,
            mem.ram_total_bytes,
            None,
            "RAM total unavailable",
        )
    };
    out.extend(metric_rows(
        "ram",
        mem.ram_pct,
        ram_tone,
        &ram_text,
        width,
        bar_w,
    ));
    let swap_zero = mem.swap_total_bytes == Some(0);
    let swap_pct = if swap_zero { Some(0.0) } else { mem.swap_pct };
    let swap_tone = tone_or_stale(
        tone_for_pct(swap_pct, t.swap_warn, t.swap_fire, health.stale),
        health,
    );
    let swap_text = if swap_zero {
        "not configured".to_string()
    } else if swap_pct.is_none() {
        mem.error
            .clone()
            .unwrap_or_else(|| "no swap reading".into())
    } else {
        mem_note(
            mem.swap_used_bytes,
            mem.swap_total_bytes,
            None,
            "swap total unavailable",
        )
    };
    out.extend(metric_rows(
        "swap", swap_pct, swap_tone, &swap_text, width, bar_w,
    ));
    if snapshot.disks.is_empty() {
        let mut l = Line::new();
        l.push("  disk", s(Ink::Dim));
        l.push("  no mounted filesystems reported", s(Ink::Dim));
        out.push(l.fitted(width));
    }
    for disk in &snapshot.disks {
        let dt = tone_or_stale(
            tone_for_pct(Some(disk.pct), t.disk_warn, t.disk_fire, health.stale),
            health,
        );
        let note = format!(
            "{} / {}",
            gib_label(disk.used_bytes),
            gib_label(disk.total_bytes)
        );
        let label = format!("disk {}", disk.mount);
        out.extend(metric_rows(&label, Some(disk.pct), dt, &note, width, bar_w));
    }
    out
}

fn network_section(snapshot: &Snapshot, health: &Health, width: usize) -> Vec<Line> {
    let mut out = Vec::new();
    let net = &snapshot.network;
    out.push(heading("network", "", width));
    if !net.available {
        let mut l = Line::new();
        l.push("  ", s(Ink::Ink));
        l.push(
            clip(
                &format!(
                    "network unavailable   {}",
                    net.reason.as_deref().unwrap_or("no /proc/net/dev reading")
                ),
                width.saturating_sub(2),
            ),
            s(Ink::Dim),
        );
        out.push(l.fitted(width));
    } else {
        out.extend(network_graph(
            "Download",
            "↓",
            net.down_bps,
            &net.down_spark,
            "down",
            health,
            width,
        ));
        out.extend(network_graph(
            "Upload",
            "↑",
            net.up_bps,
            &net.up_spark,
            "up",
            health,
            width,
        ));
    }
    out.extend(probe_rows(net, health, width));
    out
}

fn preview_container_state(
    c: &crate::model::ContainerFacts,
    health: &Health,
) -> (String, Ink, bool) {
    let (word, ink) = if c.state == "restarting" {
        ("restarting".to_string(), Ink::Warn)
    } else if c.is_running() {
        match c.health.as_str() {
            "healthy" => ("healthy".to_string(), Ink::Good),
            "unhealthy" => ("unhealthy".to_string(), Ink::Fire),
            "degraded" | "starting" => (c.health.clone(), Ink::Warn),
            _ => ("running".to_string(), Ink::Good),
        }
    } else if c.is_crashed() {
        ("offline".to_string(), Ink::Dim)
    } else {
        ("off".to_string(), Ink::Dim)
    };
    if health.stale {
        (word, Ink::Stale, false)
    } else {
        (word, ink, matches!(ink, Ink::Fire | Ink::Warn))
    }
}

fn service_preview(
    snapshot: &Snapshot,
    health: &Health,
    width: usize,
    max_rows: usize,
) -> Vec<Line> {
    let mut out = Vec::new();
    let docker = &snapshot.docker;
    if !docker.available {
        let right = if health.stale {
            "last known"
        } else {
            "unavailable"
        };
        out.push(heading("services & containers", right, width));
        let reason = if docker.enabled {
            docker.reason.as_deref().unwrap_or("collector unavailable")
        } else {
            "Docker monitoring disabled"
        };
        out.extend(wrapped_lines("  ", reason, width, s(Ink::Dim), s(Ink::Ink)));
        return out;
    }
    let total = docker.containers.len();
    if total == 0 {
        out.push(heading("services & containers", "0", width));
        out.push(Line::plain("  Docker answered, but no containers exist.").fitted(width));
        return out;
    }
    let running = docker.containers.iter().filter(|c| c.is_running()).count();
    let right = if health.stale {
        format!("last known   {running} / {total} up")
    } else {
        format!("{running} / {total} up")
    };
    out.push(heading("services & containers", &right, width));
    let slots = max_rows.clamp(1, 6);
    let shown = total.min(slots);
    let name_w = width.saturating_sub(2 + 2 + 2 + 10).clamp(8, 24);
    out.push(Line::plain(format!("  {:name_w$}  STATE", "CONTAINER")).fitted(width));
    for c in docker.containers.iter().take(shown) {
        let name = if c.name.trim().is_empty() {
            c.container_name.as_str()
        } else {
            c.name.as_str()
        };
        let (state, ink, bold) = preview_container_state(c, health);
        let mut l = Line::new();
        l.push("  ", s(Ink::Ink));
        l.push(
            pad_right(&clip(name, name_w), name_w),
            s(if health.stale { Ink::Stale } else { Ink::Ink }),
        );
        l.push("  ", s(Ink::Ink));
        l.push(
            state,
            Style {
                ink,
                bold,
                underline: false,
            },
        );
        out.push(l.fitted(width));
    }
    if total > shown {
        let mut more = Line::new();
        more.push(format!("  +{} more", total - shown), s(Ink::Dim));
        more.push("   press 2 for all services", s(Ink::Dim));
        out.push(more.fitted(width));
    } else {
        out.push(Line::plain("  press 2 for all services").fitted(width));
    }
    out
}

pub fn render_home(
    snapshot: &Snapshot,
    cfg: &Config,
    health: &Health,
    ui: &UiState,
    view_h: usize,
    width: usize,
    now: u64,
) -> Vec<Line> {
    let mut out: Vec<Line> = Vec::new();

    let scene_available = !ui.no_art && width >= SCENE_WIDTH;
    let side_by_side = scene_available && width >= 88;

    if side_by_side {
        let gap = 4usize;
        let stage_w = SCENE_WIDTH;
        let hero_w = width.saturating_sub(stage_w + gap);
        let mut left = hero_copy(snapshot, health, hero_w, false);
        left.push(Line::new());
        left.extend(recent_activity(snapshot, now, hero_w));

        let variant = if view_h > SCENE_HEIGHT {
            SceneVariant::Full
        } else if view_h > COMPACT_HEIGHT {
            SceneVariant::Compact
        } else {
            SceneVariant::Mini
        };
        let mut scene = scene_lines(health, ui, variant);
        scene.push(centered(
            Line {
                spans: vec![Span::new(scene_caption(health), b(tone_ink(health.tone)))],
            },
            SCENE_WIDTH,
        ));
        let top = left.len().saturating_sub(scene.len()) / 2;
        let mut right: Vec<Line> = Vec::new();
        for _ in 0..top {
            right.push(Line::new().fitted(stage_w));
        }
        right.extend(scene);
        // Pad the left to keep row heights aligned without moving the tower.
        while left.len() < right.len() {
            left.push(Line::new().fitted(hero_w));
        }
        out.extend(join_side(left, hero_w, right, gap));
    } else {
        let hero = hero_copy(snapshot, health, width, view_h < 26);
        let hero_len = hero.len();
        out.extend(hero.into_iter().map(|l| l.fitted(width)));
        if scene_available {
            // Stacked fallback: keep the tower directly under the hero so it
            // stays visible on short terminals (80x24) instead of scrolling
            // off below Recent Activity. Pick the largest variant that fits.
            let remaining = view_h.saturating_sub(hero_len);
            let (variant, blank) = if remaining >= SCENE_HEIGHT + 2 {
                (SceneVariant::Full, true)
            } else if remaining >= COMPACT_HEIGHT + 2 {
                (SceneVariant::Compact, true)
            } else if remaining > MINI_HEIGHT {
                (SceneVariant::Mini, false)
            } else {
                (SceneVariant::Mini, true)
            };
            if blank {
                out.push(Line::new());
            }
            for l in scene_lines(health, ui, variant) {
                out.push(right_scene(l, width));
            }
            let cap = Line {
                spans: vec![Span::new(scene_caption(health), b(tone_ink(health.tone)))],
            };
            out.push(right_scene(cap, width));
        }
        out.push(Line::new());
        out.extend(
            recent_activity(snapshot, now, width)
                .into_iter()
                .map(|l| l.fitted(width)),
        );
    }

    out.push(Line::new());
    let cpu = &snapshot.cpu;
    let reading = |v: Option<f64>| v.map_or_else(|| "—".into(), |x| format!("{x:.2}"));
    let values = format!(
        "1m  {}    5m  {}    15m  {}",
        reading(cpu.load1),
        reading(cpu.load5),
        reading(cpu.load15)
    );
    out.push(heading(
        if health.stale {
            "system load (last known)"
        } else {
            "system load"
        },
        &values,
        width,
    ));
    out.push(Line::new());

    if width >= 96 {
        let gap = 3usize;
        let left_w = (width - gap) / 2;
        let right_w = width - gap - left_w;
        let mut left = compute_section(snapshot, cfg, health, left_w);
        left.push(Line::new());
        left.extend(service_preview(snapshot, health, left_w, 4));
        let mut right = memory_section(snapshot, cfg, health, right_w);
        right.push(Line::new());
        right.extend(network_section(snapshot, health, right_w));
        out.extend(join_side(left, left_w, right, gap));
    } else {
        out.extend(compute_section(snapshot, cfg, health, width));
        out.push(Line::new());
        out.extend(memory_section(snapshot, cfg, health, width));
        out.push(Line::new());
        out.extend(service_preview(snapshot, health, width, 4));
        out.push(Line::new());
        out.extend(network_section(snapshot, health, width));
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::Config;
    use crate::fixture;
    use crate::logic;

    fn screen_for(state: &str, w: usize, h: usize, ui: UiState) -> Screen {
        let now = 1_800_000_000;
        let snap = fixture::fixture(state, now);
        let cfg = Config::default();
        let health = logic::evaluate(&snap, &cfg, now);
        render_screen(&snap, &cfg, &health, &ui, now, w, h)
    }

    #[test]
    fn home_shows_status_metrics_activity_tower_and_both_sparklines() {
        let ui = UiState::default();
        let screen = screen_for("good", 130, 62, ui);
        let text = screen.plain();
        assert!(text.contains("Compute and memory/storage"), "{text}");
        assert!(
            screen.lines[0].text().contains('█'),
            "home opens on the huge status block"
        );
        assert!(text.contains("RECENT ACTIVITY"), "{text}");
        assert!(text.contains("n8n restarted successfully"), "{text}");
        assert!(text.contains("SERVICES & CONTAINERS"), "{text}");
        assert!(text.contains("SYSTEM LOAD"));
        assert!(text.contains("cpu") && text.contains("gpu") && text.contains("vram"));
        assert!(
            text.contains("disk /"),
            "root disk label must stay intact: {text}"
        );
        assert!(
            text.contains("↓ Download") && text.contains("↑ Upload"),
            "{text}"
        );
        assert!(
            text.contains("Packet loss") && text.contains("Latency"),
            "{text}"
        );
        assert!(text.contains("BEACON ACTIVE"), "{text}");
        assert!(text.contains("COMPUTE") && text.contains("MEMORY & STORAGE"));
        assert!(
            text.lines()
                .any(|l| l.contains("COMPUTE") && l.contains("MEMORY & STORAGE")),
            "sections side by side at wide width"
        );
        assert!(text.contains("heartbeat"));
        assert!(screen.lines.iter().all(|l| l.width() == 130));
        assert_eq!(screen.lines.len(), 62);
        assert!(!text.contains("Security Glance") && !text.contains("SECURITY GLANCE"));
        assert!(!text.contains("latest 3") && !text.contains("Host Diagnostics"));
    }

    #[test]
    fn recent_activity_is_bounded_and_no_invented_when_empty() {
        let now = 1_800_000_000;
        let mut snap = fixture::fixture("good", now);
        snap.activity = (0..9)
            .map(|i| crate::model::ActivityEvent {
                at_unix: now - i * 60,
                key: format!("k{i}"),
                tone: Tone::Good,
                text: format!("event {i}"),
            })
            .collect();
        let cfg = Config::default();
        let health = logic::evaluate(&snap, &cfg, now);
        let ui = UiState::default();
        let text = render_screen(&snap, &cfg, &health, &ui, now, 130, 60).plain();
        assert!(text.contains("event 0") && text.contains("event 3"));
        assert!(!text.contains("event 4"));
        let heading_line = text
            .lines()
            .find(|l| l.contains("RECENT ACTIVITY"))
            .unwrap();
        assert!(
            !heading_line.trim_start().starts_with("──"),
            "no leading rule: {heading_line}"
        );
        assert!(heading_line.contains("─"));
        let mut empty = snap.clone();
        empty.activity.clear();
        let text = render_screen(&empty, &cfg, &health, &ui, now, 130, 60).plain();
        assert!(text.contains("no recorded events yet"));
    }

    #[test]
    fn probe_unavailable_and_pending_are_honest() {
        let now = 1_800_000_000;
        let cfg = Config::default();
        let ui = UiState::default();
        let mut snap = fixture::fixture("good", now);
        snap.network.probe.available = false;
        snap.network.probe.reason = Some("ICMP probe not permitted for this user".into());
        snap.network.probe.loss_pct = None;
        snap.network.probe.latency_ms = None;
        let health = logic::evaluate(&snap, &cfg, now);
        let text = render_screen(&snap, &cfg, &health, &ui, now, 120, 50).plain();
        assert!(text.contains("Packet loss") && text.contains("unavailable"));
        assert!(text.contains("ICMP probe not permitted"));
        let mut pending = fixture::fixture("good", now);
        pending.network.probe.sent = 0;
        pending.network.probe.received = 0;
        pending.network.probe.loss_pct = None;
        pending.network.probe.latency_ms = None;
        let text = render_screen(&pending, &cfg, &health, &ui, now, 120, 50).plain();
        assert!(text.contains("pending"), "{text}");
        assert!(
            !text.contains("0.0%"),
            "empty window must not fake zero loss"
        );
    }

    #[test]
    fn home_tower_pulse_animates_and_pause_holds_the_scene_still() {
        let ui = |frame: u64, paused: bool| UiState {
            frame,
            paused,
            ..Default::default()
        };
        let a = screen_for("good", 120, 40, ui(4, false));
        let b = screen_for("good", 120, 40, ui(8, false));
        assert_ne!(
            a.plain(),
            b.plain(),
            "tower light pulse and beam should alter the scene"
        );
        let paused_a = screen_for("good", 120, 40, ui(4, true));
        let paused_b = screen_for("good", 120, 40, ui(20, true));
        assert_eq!(
            paused_a.plain(),
            paused_b.plain(),
            "P pause must freeze the tower scene"
        );
    }

    #[test]
    fn metrics_details_are_beside_graphs_on_wide_interfaces() {
        let now = 1_800_000_000;
        let snap = fixture::fixture("good", now);
        let cfg = Config::default();
        let health = logic::evaluate(&snap, &cfg, now);
        let ui = UiState::default();
        let text = render_screen(&snap, &cfg, &health, &ui, now, 150, 55).plain();
        let cpu_line = text
            .lines()
            .find(|l| l.trim_start().starts_with("cpu"))
            .unwrap();
        assert!(
            cpu_line.contains("14%") && cpu_line.contains("██") && cpu_line.contains("4 cores"),
            "{cpu_line}"
        );
        let disk_line = text
            .lines()
            .find(|l| l.contains("disk /") && l.contains("42%") && !l.contains("disk /srv"))
            .unwrap();
        assert!(
            disk_line.contains("disk / ") && disk_line.contains("GiB"),
            "{disk_line}"
        );
        assert!(
            !text.contains("disk\n/") && !text.contains("disk /\n"),
            "disk / must not split"
        );
    }

    #[test]
    fn screens_always_fill_the_requested_geometry() {
        for (w, h) in [
            (120, 40),
            (100, 30),
            (80, 24),
            (66, 30),
            (52, 26),
            (40, 13),
            (20, 8),
        ] {
            for ui in [
                UiState::default(),
                UiState {
                    view: View::Services,
                    ..Default::default()
                },
                UiState {
                    view: View::Security,
                    ..Default::default()
                },
            ] {
                let screen = screen_for("good", w, h, ui);
                assert_eq!(screen.lines.len(), h, "{w}x{h}");
                assert!(screen.lines.iter().all(|l| l.width() == w), "{w}x{h}");
            }
        }
    }

    #[test]
    fn hostname_is_smaller_than_verdict_and_falls_back_intact() {
        let name = "Compute-Node";
        let banner = host_banner(name, 60, false);
        assert_eq!(banner.len(), 3);
        assert!(banner.iter().all(|row| row.width() == 47));
        assert_eq!(host_banner(name, 46, false)[0].text(), name);
        assert_eq!(host_banner(name, 80, true)[0].text(), name);
        assert_eq!(host_banner("lab@host", 80, false)[0].text(), "lab@host");
    }

    #[test]
    fn home_tower_and_caption_stay_at_right_edge() {
        fn char_pos(line: &str, needle: &str) -> Option<usize> {
            let chars: Vec<char> = line.chars().collect();
            let pat: Vec<char> = needle.chars().collect();
            chars
                .windows(pat.len())
                .position(|window| window == pat.as_slice())
        }
        let now = 1_800_000_000;
        let snap = fixture::fixture("good", now);
        let cfg = Config::default();
        let health = logic::evaluate(&snap, &cfg, now);
        for (w, h) in [(100usize, 30usize), (120, 40), (160, 45)] {
            let screen = render_screen(&snap, &cfg, &health, &UiState::default(), now, w, h);
            let lines: Vec<String> = screen.lines.iter().map(|l| l.text()).collect();
            let caption = lines
                .iter()
                .find(|l| l.contains("BEACON ACTIVE"))
                .expect("caption visible");
            let base = lines
                .iter()
                .find(|l| l.contains("_|__/___\\__|_"))
                .expect("tower base visible");
            let caption_start = char_pos(caption, "BEACON ACTIVE").unwrap() as f64;
            let caption_center = caption_start + "BEACON ACTIVE".chars().count() as f64 / 2.0;
            let base_start = char_pos(base, "_|__/___\\__|_").unwrap() as f64;
            let base_center = base_start + "_|__/___\\__|_".chars().count() as f64 / 2.0;
            assert!(
                (caption_center - base_center).abs() <= 0.5,
                "{w}x{h}: caption center {caption_center} vs tower center {base_center}"
            );
            let frac = caption_center / w as f64;
            assert!(
                (w as f64 - caption_center - SCENE_WIDTH as f64 / 2.0).abs() <= 3.0,
                "{w}x{h}: tower center at {frac:.3} of terminal width"
            );
        }
        let stacked = screen_for("good", 80, 24, UiState::default());
        let lines: Vec<String> = stacked.lines.iter().map(|l| l.text()).collect();
        let caption = lines
            .iter()
            .find(|l| l.contains("BEACON ACTIVE"))
            .expect("stacked caption visible");
        let start = char_pos(caption, "BEACON ACTIVE").unwrap() as f64;
        let center = start + "BEACON ACTIVE".chars().count() as f64 / 2.0;
        assert!(
            (80.0 - center - SCENE_WIDTH as f64 / 2.0).abs() <= 3.0,
            "stacked center {center}"
        );
    }
}
