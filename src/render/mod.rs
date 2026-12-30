//! Pure terminal rendering: facts + UI state -> styled lines.
//!
//! Nothing here touches the terminal, the filesystem, or the clock. The event
//! loop in `tui.rs` owns input and paints the `Screen` produced here, which
//! keeps layout, labels, stale handling, modals and scrolling unit-testable.

mod home;
mod modals;
mod security;
mod services;

use crate::actions::ActionKind;
use crate::collector::systemd::SystemdFilter;
use crate::config::Config;
use crate::logic::Health;
use crate::model::{Snapshot, SystemdUnit, Tone};

pub use modals::menu_actions;

// ---------------------------------------------------------------------------
// Palette and styled lines
// ---------------------------------------------------------------------------

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Ink {
    #[default]
    Ink,
    Paper,
    Dim,
    Faint,
    Good,
    Warn,
    Fire,
    Stale,
    Rgb(u8, u8, u8),
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Style {
    pub ink: Ink,
    pub bold: bool,
    pub underline: bool,
}

pub const fn s(ink: Ink) -> Style {
    Style {
        ink,
        bold: false,
        underline: false,
    }
}

pub const fn b(ink: Ink) -> Style {
    Style {
        ink,
        bold: true,
        underline: false,
    }
}

pub fn tone_ink(tone: Tone) -> Ink {
    match tone {
        Tone::Good => Ink::Good,
        Tone::Warn => Ink::Warn,
        Tone::Fire => Ink::Fire,
        Tone::Stale => Ink::Stale,
    }
}

pub fn tone_style(tone: Tone, bold: bool) -> Style {
    Style {
        ink: tone_ink(tone),
        bold,
        underline: false,
    }
}

pub fn tone_or_stale(tone: Tone, health: &Health) -> Tone {
    if health.stale {
        Tone::Stale
    } else {
        tone
    }
}

/// Pitch-black application background used by every painted row.
pub const APP_BG: (u8, u8, u8) = (0, 0, 0);

/// Truecolor palette.
pub fn rgb(ink: Ink) -> (u8, u8, u8) {
    match ink {
        Ink::Ink => (213, 217, 210),
        Ink::Paper => (240, 241, 234),
        Ink::Dim => (138, 147, 141),
        Ink::Faint => (120, 131, 124),
        Ink::Good => (121, 217, 155),
        Ink::Warn => (255, 180, 84),
        Ink::Fire => (255, 122, 104),
        Ink::Stale => (150, 163, 172),
        Ink::Rgb(r, g, bl) => (r, g, bl),
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Span {
    pub text: String,
    pub style: Style,
}

impl Span {
    pub fn new(text: impl Into<String>, style: Style) -> Self {
        Self {
            text: text.into(),
            style,
        }
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Line {
    pub spans: Vec<Span>,
}

impl Line {
    pub fn new() -> Self {
        Self { spans: Vec::new() }
    }

    pub fn plain(text: impl Into<String>) -> Self {
        let mut l = Line::new();
        l.push(text, s(Ink::Ink));
        l
    }

    pub fn push(&mut self, text: impl Into<String>, style: Style) -> &mut Self {
        let text = text.into();
        if !text.is_empty() {
            self.spans.push(Span::new(text, style));
        }
        self
    }

    pub fn push_bold(&mut self, text: impl Into<String>, ink: Ink) -> &mut Self {
        self.push(text, b(ink))
    }

    pub fn push_span(&mut self, span: Span) -> &mut Self {
        if !span.text.is_empty() {
            self.spans.push(span);
        }
        self
    }

    pub fn extend_line(&mut self, other: &Line) -> &mut Self {
        self.spans.extend(other.spans.iter().cloned());
        self
    }

    pub fn text(&self) -> String {
        let mut out = String::new();
        for span in &self.spans {
            out.push_str(&span.text);
        }
        out
    }

    pub fn width(&self) -> usize {
        self.spans.iter().map(|sp| sp.text.chars().count()).sum()
    }

    /// Clip to `width`, then pad with default-ink spaces so callers can rely
    /// on exact widths for columns and boxes.
    pub fn fitted(&self, width: usize) -> Line {
        let mut out = Line::new();
        let mut remaining = width;
        for span in &self.spans {
            if remaining == 0 {
                break;
            }
            let taken: String = span.text.chars().take(remaining).collect();
            let n = taken.chars().count();
            if n > 0 {
                out.spans.push(Span::new(taken, span.style));
                remaining -= n;
            }
        }
        if remaining > 0 {
            out.push(" ".repeat(remaining), s(Ink::Ink));
        }
        out
    }

    /// Truecolor ANSI for one full terminal row. With `color == false` no SGR
    /// sequences are emitted at all, so `NO_COLOR` output is plain text.
    pub fn to_ansi(&self, width: usize, color: bool) -> String {
        if !color {
            let mut out = String::new();
            let mut remaining = width;
            for span in &self.spans {
                if remaining == 0 {
                    break;
                }
                let part: String = span.text.chars().take(remaining).collect();
                remaining -= part.chars().count();
                out.push_str(&part);
            }
            if remaining > 0 {
                out.push_str(&" ".repeat(remaining));
            }
            return out;
        }
        let mut out = String::new();
        let mut remaining = width;
        for span in &self.spans {
            if remaining == 0 {
                break;
            }
            let part: String = span.text.chars().take(remaining).collect();
            let n = part.chars().count();
            if n == 0 {
                continue;
            }
            remaining -= n;
            let (r, g, bl) = rgb(span.style.ink);
            out.push_str(&format!(
                "\x1b[0;38;2;{r};{g};{bl};48;2;{};{};{}",
                APP_BG.0, APP_BG.1, APP_BG.2
            ));
            if span.style.bold {
                out.push_str(";1");
            }
            if span.style.underline {
                out.push_str(";4");
            }
            out.push('m');
            out.push_str(&part);
        }
        if remaining > 0 {
            out.push_str(&format!(
                "\x1b[0;48;2;{};{};{}m",
                APP_BG.0, APP_BG.1, APP_BG.2
            ));
            out.push_str(&" ".repeat(remaining));
        }
        out.push_str("\x1b[0m");
        out
    }
}

/// Join lines side-by-side. Left is padded/clipped to `left_w`; columns are
/// separated by `gap` plain spaces.
pub fn join_side(left: Vec<Line>, left_w: usize, right: Vec<Line>, gap: usize) -> Vec<Line> {
    let n = left.len().max(right.len());
    let mut out = Vec::with_capacity(n);
    let gap_spaces = " ".repeat(gap);
    for i in 0..n {
        let mut line = Line::new();
        match left.get(i) {
            Some(l) => {
                line.extend_line(&l.fitted(left_w));
            }
            None => {
                line.push(" ".repeat(left_w), s(Ink::Ink));
            }
        }
        if gap > 0 {
            line.push(gap_spaces.clone(), s(Ink::Ink));
        }
        if let Some(r) = right.get(i) {
            line.extend_line(r);
        }
        out.push(line);
    }
    out
}

pub fn join_columns(cols: Vec<Vec<Line>>, widths: &[usize], gap: usize) -> Vec<Line> {
    let rows = cols.iter().map(|c| c.len()).max().unwrap_or(0);
    let mut out = Vec::with_capacity(rows);
    for r in 0..rows {
        let mut line = Line::new();
        for (idx, col) in cols.iter().enumerate() {
            if idx > 0 && gap > 0 {
                line.push(" ".repeat(gap), s(Ink::Ink));
            }
            let w = widths.get(idx).copied().unwrap_or(0);
            match col.get(r) {
                Some(l) => {
                    line.extend_line(&l.fitted(w));
                }
                None => {
                    line.push(" ".repeat(w), s(Ink::Ink));
                }
            }
        }
        out.push(line);
    }
    out
}

/// Word-wrap plain text to `width` terminal cells. Long tokens hard-wrap.
pub fn wrap_text(text: &str, width: usize) -> Vec<String> {
    let width = width.max(1);
    let mut lines = Vec::new();
    for paragraph in text.split('\n') {
        let mut current = String::new();
        let mut current_w = 0usize;
        for word in paragraph.split_whitespace() {
            let wlen = word.chars().count();
            if current_w == 0 {
                if wlen <= width {
                    current.push_str(word);
                    current_w = wlen;
                } else {
                    let chars: Vec<char> = word.chars().collect();
                    for chunk in chars.chunks(width) {
                        let piece: String = chunk.iter().collect();
                        if piece.chars().count() == width {
                            lines.push(piece);
                        } else {
                            current = piece;
                            current_w = current.chars().count();
                        }
                    }
                }
            } else if current_w + 1 + wlen <= width {
                current.push(' ');
                current.push_str(word);
                current_w += 1 + wlen;
            } else {
                lines.push(std::mem::take(&mut current));
                if wlen <= width {
                    current.push_str(word);
                    current_w = wlen;
                } else {
                    current_w = 0;
                    let chars: Vec<char> = word.chars().collect();
                    for chunk in chars.chunks(width) {
                        let piece: String = chunk.iter().collect();
                        if piece.chars().count() == width {
                            lines.push(piece);
                        } else {
                            current = piece;
                            current_w = current.chars().count();
                        }
                    }
                }
            }
        }
        lines.push(current);
    }
    if lines.is_empty() {
        lines.push(String::new());
    }
    lines
}

pub fn wrapped_lines(
    prefix: &str,
    text: &str,
    width: usize,
    style: Style,
    prefix_style: Style,
) -> Vec<Line> {
    let prefix_w = prefix.chars().count();
    let body_w = width.saturating_sub(prefix_w).max(8);
    wrap_text(text, body_w)
        .into_iter()
        .enumerate()
        .map(|(i, part)| {
            let mut l = Line::new();
            if i == 0 && !prefix.is_empty() {
                l.push(prefix.to_string(), prefix_style);
            } else if !prefix.is_empty() {
                l.push(" ".repeat(prefix_w), s(Ink::Ink));
            }
            l.push(part, style);
            l
        })
        .collect()
}

/// Section rule: `── LABEL ───────────── right`.
pub fn heading(left: &str, right: &str, width: usize) -> Line {
    let left_up = left.to_uppercase();
    let left_w = left_up.chars().count();
    let right_w = right.chars().count();
    let mut l = Line::new();
    l.push("── ", s(Ink::Dim));
    l.push(left_up, b(Ink::Paper));
    let used = 3 + left_w;
    if !right.is_empty() && used + right_w + 4 <= width {
        let fill = width.saturating_sub(used + right_w + 3);
        l.push(" ", s(Ink::Dim));
        l.push("─".repeat(fill), s(Ink::Dim));
        l.push(" ", s(Ink::Dim));
        l.push(right.to_string(), s(Ink::Dim));
    } else if width > used + 1 {
        l.push(" ", s(Ink::Dim));
        l.push("─".repeat(width - used - 1), s(Ink::Dim));
    }
    l.fitted(width)
}

/// Heading whose rule begins immediately after the text and extends right,
/// e.g. `RECENT ACTIVITY ────────────`. Used by Home's Recent Activity.
pub fn right_heading(left: &str, width: usize) -> Line {
    let label = left.to_uppercase();
    let label_w = label.chars().count();
    let mut l = Line::new();
    l.push(" ", s(Ink::Ink));
    l.push(label, b(Ink::Paper));
    let used = 1 + label_w;
    if width > used + 2 {
        l.push(" ", s(Ink::Dim));
        l.push("─".repeat(width - used - 1), s(Ink::Dim));
    }
    l.fitted(width)
}

/// Boxed card with an optional right-aligned badge.
pub fn boxed(title: &str, badge: Option<Line>, body: Vec<Line>, width: usize) -> Vec<Line> {
    if width < 16 {
        let mut out = vec![Line::plain(title.to_uppercase())];
        out.extend(body);
        return out;
    }
    let inner = width - 4;
    let title_up = title.to_uppercase();
    let title_w = title_up.chars().count();
    let mut top = Line::new();
    top.push("╭─ ", s(Ink::Dim));
    top.push(title_up, b(Ink::Paper));
    let badge_w = badge.as_ref().map(|l| l.width()).unwrap_or(0);
    // Fixed cells besides the fill: "╭─ " (3) + title + " " (1) + optional
    // " badge " (badge_w + 2) + "╮" (1). The fill must make the top border
    // exactly `width` cells so it connects with the side walls.
    let fixed = 3 + title_w + 1 + if badge_w > 0 { badge_w + 2 } else { 0 } + 1;
    let dashes = width.saturating_sub(fixed).max(1);
    top.push(" ", s(Ink::Dim));
    top.push("─".repeat(dashes), s(Ink::Dim));
    if let Some(bd) = badge {
        top.push(" ", s(Ink::Dim));
        top.extend_line(&bd);
        top.push(" ", s(Ink::Dim));
    }
    top.push("╮", s(Ink::Dim));
    let mut out = vec![top.fitted(width)];
    for line in body {
        let mut row = Line::new();
        row.push("│ ", s(Ink::Dim));
        row.extend_line(&line.fitted(inner));
        row.push(" │", s(Ink::Dim));
        out.push(row.fitted(width));
    }
    let mut bottom = Line::new();
    bottom.push("╰", s(Ink::Dim));
    bottom.push("─".repeat(width.saturating_sub(2)), s(Ink::Dim));
    bottom.push("╯", s(Ink::Dim));
    out.push(bottom.fitted(width));
    out
}

/// Simple fixed-column row: label is dim, value uses `value_style`, remainder
/// is a dim note. Always exactly `width` cells.
pub fn kv_line(label: &str, value: &str, value_style: Style, note: &str, width: usize) -> Line {
    let label_w = 17usize.min(width / 3).max(6);
    let mut l = Line::new();
    l.push(format!("{:<label_w$}", clip(label, label_w)), s(Ink::Dim));
    l.push(" ", s(Ink::Dim));
    let value_room = width.saturating_sub(label_w + 1);
    let val = clip(value, value_room);
    l.push(val.clone(), value_style);
    let rem = width.saturating_sub(label_w + 1 + val.chars().count());
    if rem > 1 && !note.is_empty() {
        l.push("  ", s(Ink::Ink));
        l.push(clip(note, rem - 2), s(Ink::Dim));
    }
    l.fitted(width)
}

pub fn clip(text: &str, width: usize) -> String {
    if width == 0 {
        return String::new();
    }
    let count = text.chars().count();
    if count <= width {
        return text.to_string();
    }
    if width == 1 {
        return text.chars().take(1).collect();
    }
    let mut out: String = text.chars().take(width - 1).collect();
    out.push('…');
    out
}

pub fn pad_right(text: &str, width: usize) -> String {
    let w = text.chars().count();
    if w >= width {
        clip(text, width)
    } else {
        format!("{text}{}", " ".repeat(width - w))
    }
}

pub fn pad_left(text: &str, width: usize) -> String {
    let w = text.chars().count();
    if w >= width {
        clip(text, width)
    } else {
        format!("{}{text}", " ".repeat(width - w))
    }
}

pub fn bar(pct: f64, width: usize, tone: Tone) -> Line {
    // Original Watchtower utilization bar: solid tonal fill for the used
    // portion (with eighth-cell precision for small values) against a dark,
    // braille-dotted/track texture instead of a plain `█░` progress string.
    const PARTIAL: [char; 8] = [' ', '▏', '▎', '▍', '▌', '▋', '▊', '▉'];
    let pct = pct.clamp(0.0, 100.0);
    let units = ((pct / 100.0) * width as f64 * 8.0).round() as usize;
    let units = units.min(width * 8);
    let full = units / 8;
    let part = units % 8;
    let mut l = Line::new();
    if full > 0 {
        l.push("█".repeat(full), tone_style(tone, false));
    }
    let mut used = full;
    if part > 0 && used < width {
        l.push(PARTIAL[part].to_string(), tone_style(tone, false));
        used += 1;
    }
    if width > used {
        l.push("⠿".repeat(width - used), s(Ink::Faint));
    }
    l
}

pub fn block_width(text: &str) -> usize {
    crate::art::block_text(text)
        .first()
        .map(|l| l.chars().count())
        .unwrap_or(0)
}

// ---------------------------------------------------------------------------
// UI state
// ---------------------------------------------------------------------------

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum View {
    Home,
    Services,
    Security,
}

impl View {
    pub fn title(self) -> &'static str {
        match self {
            View::Home => "home",
            View::Services => "services",
            View::Security => "security",
        }
    }

    pub fn index(self) -> &'static str {
        match self {
            View::Home => "1",
            View::Services => "2",
            View::Security => "3",
        }
    }

    pub fn next(self) -> View {
        match self {
            View::Home => View::Services,
            View::Services => View::Security,
            View::Security => View::Home,
        }
    }

    pub fn prev(self) -> View {
        match self {
            View::Home => View::Security,
            View::Services => View::Home,
            View::Security => View::Services,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ServicesPane {
    Systemd,
    Docker,
}

impl ServicesPane {
    pub fn next(self) -> Self {
        match self {
            ServicesPane::Systemd => ServicesPane::Docker,
            ServicesPane::Docker => ServicesPane::Systemd,
        }
    }
}

#[derive(Clone, Debug, PartialEq)]
pub enum Modal {
    None,
    Help,
    Audit {
        lines: Vec<String>,
        error: Option<String>,
    },
    Menu {
        service_idx: usize,
        choice: usize,
    },
    Confirm {
        service_idx: usize,
        action: ActionKind,
    },
    ContainerDetail {
        service_idx: usize,
    },
    Logs {
        service_idx: usize,
        lines: Vec<String>,
        error: Option<String>,
    },
    UnitAction {
        unit: SystemdUnit,
        choice: usize,
        confirm: bool,
    },
    UnitDetail {
        unit: SystemdUnit,
    },
    ComposeConfirm {
        service_idx: usize,
        container_name: String,
        file: std::path::PathBuf,
        candidate: std::path::PathBuf,
        original_hash: u64,
        added: usize,
        removed: usize,
        preview: Vec<String>,
    },
}

#[derive(Clone, Debug, PartialEq)]
pub struct Flash {
    pub text: String,
    pub tone: Tone,
    /// UNIX seconds after which the flash disappears. `0` means "no expiry yet".
    pub expires_at_unix: u64,
}

#[derive(Clone, Debug)]
pub struct UiState {
    pub view: View,
    pub modal: Modal,
    /// Highlighted container row in the Services view.
    pub selected: usize,
    /// Which Services inventory owns keyboard navigation.
    pub services_focus: ServicesPane,
    /// Highlighted systemd row (index within the filtered inventory).
    pub systemd_selected: usize,
    pub systemd_filter: SystemdFilter,
    pub systemd_search: String,
    /// True while `/` search input is capturing keys; global shortcuts are off.
    pub systemd_searching: bool,
    /// Remember that a Menu/Confirm was opened from Container detail so closing
    /// it returns to the detail screen rather than the table.
    pub return_to_detail: bool,
    /// First visible line in the active scrollable view.
    pub scroll: usize,
    /// Drives the tower, spinner and wave motion. `paused` holds it still.
    pub frame: u64,
    pub paused: bool,
    pub flash: Option<Flash>,
    pub no_art: bool,
}

impl Default for UiState {
    fn default() -> Self {
        Self {
            view: View::Home,
            modal: Modal::None,
            selected: 0,
            services_focus: ServicesPane::Docker,
            systemd_selected: 0,
            systemd_filter: SystemdFilter::All,
            systemd_search: String::new(),
            systemd_searching: false,
            return_to_detail: false,
            scroll: 0,
            frame: 0,
            paused: false,
            flash: None,
            no_art: false,
        }
    }
}

impl UiState {
    /// Switch views at the top, clearing any scroll offset (Design Critic fix).
    pub fn switch_view(&mut self, view: View) {
        self.view = view;
        self.modal = Modal::None;
        self.systemd_searching = false;
        self.return_to_detail = false;
        self.scroll = 0;
        if view == View::Services {
            self.selected = self.selected.min(9999);
        }
    }

    pub fn flash(&mut self, text: impl Into<String>, tone: Tone, ttl_secs: u64, now_unix: u64) {
        self.flash = Some(Flash {
            text: text.into(),
            tone,
            expires_at_unix: if ttl_secs == 0 {
                0
            } else {
                now_unix + ttl_secs
            },
        });
    }
}

#[derive(Clone, Debug, Default)]
pub struct Screen {
    pub lines: Vec<Line>,
    /// Terminal row of the highlighted service, when one is visible.
    pub focus_row: Option<usize>,
    /// Line index of the highlighted service within the scrollable view.
    pub selected_line: Option<usize>,
    /// Largest valid scroll offset for the active view.
    pub max_scroll: usize,
    /// First and last terminal rows available to the scrollable view (below
    /// any pinned flash line, above the bottom bars).
    pub content_top: usize,
    pub content_bottom: usize,
}

impl Screen {
    pub fn plain(&self) -> String {
        self.lines
            .iter()
            .map(|l| l.text().trim_end().to_string())
            .collect::<Vec<_>>()
            .join("\n")
    }
}

// ---------------------------------------------------------------------------
// Screen assembly: scrollable view starting at the top, pinned bottom bars
// ---------------------------------------------------------------------------

/// Number of content rows available for a terminal of `height` rows.
/// The layout has no top app header; only the pinned bottom bars take rows.
pub fn content_height_for(height: usize) -> usize {
    if height >= 4 {
        height - 3
    } else if height >= 2 {
        height - 1
    } else {
        1
    }
}

pub fn content_margin(width: usize) -> (usize, usize) {
    if width >= 24 {
        (2, width - 4)
    } else {
        (0, width)
    }
}

fn with_background(mut line: Line) -> Line {
    // `fitted` pads using default Ink, which shares the same dark background.
    line.spans.shrink_to_fit();
    line
}

fn fit(line: Line, width: usize) -> Line {
    with_background(line.fitted(width))
}

/// Take at most `width` cells from `line`, marking truncation with `…` while
/// preserving the style of every surviving span.
pub fn clip_line(line: &Line, width: usize) -> Line {
    if line.width() <= width {
        return line.fitted(width);
    }
    let mut out = Line::new();
    if width == 0 {
        return out;
    }
    let keep = width - 1;
    let mut remaining = keep;
    for span in &line.spans {
        if remaining == 0 {
            break;
        }
        let taken: String = span.text.chars().take(remaining).collect();
        remaining -= taken.chars().count();
        out.push(taken, span.style);
    }
    out.push("…", s(Ink::Dim));
    out
}

fn separator_row(width: usize) -> Line {
    let mut l = Line::new();
    l.push("─".repeat(width), s(Ink::Faint));
    l.fitted(width)
}

fn tab_bar(snapshot: &Snapshot, cfg: &Config, ui: &UiState, now: u64, width: usize) -> Line {
    let mut left = Line::new();
    left.push(" ", s(Ink::Ink));
    let compact_tabs = width < 58;
    for (i, view) in [View::Home, View::Services, View::Security]
        .into_iter()
        .enumerate()
    {
        if i > 0 {
            let _ = compact_tabs;
            left.push(" ", s(Ink::Ink));
        }
        let label = format!("{} {}", view.index(), view.title());
        if ui.view == view {
            left.push(
                format!("[{label}]"),
                Style {
                    ink: Ink::Paper,
                    bold: true,
                    underline: true,
                },
            );
        } else if compact_tabs {
            left.push(label, s(Ink::Dim));
        } else {
            left.push(format!(" {label} "), s(Ink::Dim));
        }
    }
    if !compact_tabs {
        left.push(format!("  refresh {}s", cfg.refresh_secs), s(Ink::Dim));
    }
    if ui.paused {
        left.push("  motion held", s(Ink::Dim));
    }
    // The footer intentionally has no hostname or clock string; it stays a
    // compact navigation strip only.
    let _ = (snapshot, now);
    fit(left, width)
}

fn push_hint(line: &mut Line, key: &str, label: &str, first: &mut bool, compact: bool) {
    if !*first {
        line.push(if compact { " " } else { "  " }, s(Ink::Faint));
    }
    *first = false;
    line.push(key.to_string(), b(Ink::Paper));
    line.push(format!(" {label}"), s(Ink::Dim));
}

fn key_bar(ui: &UiState, width: usize) -> Line {
    let mut line = Line::new();
    line.push(" ", s(Ink::Ink));
    let mut first = true;
    if ui.systemd_searching {
        push_hint(&mut line, "type", "search systemd", &mut first, false);
        push_hint(&mut line, "Enter/Esc", "finish", &mut first, false);
        return fit(line, width);
    }
    match &ui.modal {
        Modal::Help | Modal::Audit { .. } | Modal::UnitDetail { .. } => {
            push_hint(&mut line, "Esc", "close", &mut first, false);
            push_hint(&mut line, "↑/↓", "scroll", &mut first, false);
        }
        Modal::Logs { .. } => {
            push_hint(&mut line, "Esc", "back", &mut first, false);
            push_hint(&mut line, "↑/↓", "scroll", &mut first, false);
            push_hint(&mut line, "PgUp/PgDn", "page", &mut first, false);
        }
        Modal::ContainerDetail { .. } => {
            push_hint(&mut line, "Esc", "back", &mut first, false);
            push_hint(&mut line, "A", "actions", &mut first, false);
            push_hint(&mut line, "L", "logs", &mut first, false);
            push_hint(&mut line, "E", "compose", &mut first, false);
            push_hint(&mut line, "↑/↓", "scroll", &mut first, false);
        }
        Modal::ComposeConfirm { .. } => {
            push_hint(&mut line, "Y", "save file", &mut first, false);
            push_hint(&mut line, "any other key", "cancel", &mut first, false);
        }
        Modal::UnitAction { confirm: false, .. } | Modal::Menu { .. } => {
            push_hint(&mut line, "↑/↓", "choose", &mut first, false);
            push_hint(&mut line, "Enter", "select", &mut first, false);
            push_hint(&mut line, "Esc", "cancel", &mut first, false);
        }
        Modal::UnitAction { confirm: true, .. } | Modal::Confirm { .. } => {
            push_hint(&mut line, "Y", "confirm", &mut first, false);
            push_hint(&mut line, "any other key", "cancel", &mut first, false);
        }
        Modal::None if width < 56 => {
            if width >= 46 {
                push_hint(&mut line, "R", "refresh", &mut first, true);
                push_hint(&mut line, "O", "audit", &mut first, true);
                push_hint(&mut line, "?", "help", &mut first, true);
                push_hint(
                    &mut line,
                    "P",
                    if ui.paused { "resume" } else { "pause" },
                    &mut first,
                    true,
                );
                push_hint(&mut line, "Q", "quit", &mut first, true);
            } else {
                line.push("R", b(Ink::Paper));
                line.push(" O", b(Ink::Paper));
                line.push(" ?", b(Ink::Paper));
                line.push(" P", b(Ink::Paper));
                line.push(" Q", b(Ink::Paper));
            }
        }
        Modal::None => {
            let compact = width < 100;
            push_hint(&mut line, "R", "refresh", &mut first, compact);
            push_hint(&mut line, "O", "audit", &mut first, compact);
            push_hint(&mut line, "?", "help", &mut first, compact);
            push_hint(
                &mut line,
                "P",
                if ui.paused { "resume" } else { "pause" },
                &mut first,
                compact,
            );
            push_hint(&mut line, "Q", "quit", &mut first, compact);
            if ui.view == View::Services {
                if width >= 104 {
                    push_hint(&mut line, "Enter", "details", &mut first, true);
                }
                push_hint(&mut line, "A", "actions", &mut first, true);
                push_hint(&mut line, "←/→", "pane", &mut first, true);
                if width >= 96 {
                    push_hint(&mut line, "/", "search", &mut first, true);
                    push_hint(&mut line, "F", "filter", &mut first, true);
                }
            } else if ui.view == View::Security {
                push_hint(&mut line, "T", "startup splash", &mut first, compact);
            }
            push_hint(
                &mut line,
                "↑/↓",
                if ui.view == View::Services {
                    "select"
                } else {
                    "scroll"
                },
                &mut first,
                compact,
            );
        }
    }
    fit(line, width)
}

fn flash_line(flash: &Flash, width: usize) -> Line {
    let mut l = Line::new();
    let marker = match flash.tone {
        Tone::Good => "✓",
        Tone::Warn => "●",
        Tone::Fire => "●",
        Tone::Stale => "●",
    };
    l.push(format!("{marker} "), b(tone_ink(flash.tone)));
    l.push(flash.text.clone(), tone_style(flash.tone, true));
    fit(l, width)
}

/// Render the complete terminal frame. The returned lines are exactly `height`
/// rows of exactly `width` cells each (styles are attached as spans).
pub fn render_screen(
    snapshot: &Snapshot,
    cfg: &Config,
    health: &Health,
    ui: &UiState,
    now: u64,
    width: usize,
    height: usize,
) -> Screen {
    let width = width.max(1);
    let height = height.max(1);
    if height == 1 {
        return Screen {
            lines: vec![key_bar(ui, width)],
            focus_row: None,
            selected_line: None,
            max_scroll: 0,
            content_top: 0,
            content_bottom: 0,
        };
    }
    let (mx, inner) = content_margin(width);
    let content_h = content_height_for(height).max(1);
    let compact_bottom = height < 4;

    let flash = ui.flash.as_ref().map(|f| flash_line(f, inner));
    let flash_rows = flash.iter().count();
    let view_h = content_h.saturating_sub(flash_rows).max(1);

    let modal_active = !matches!(ui.modal, Modal::None);
    let mut view_lines = if modal_active {
        modals::render_modal(snapshot, cfg, health, ui, view_h, inner, now)
    } else {
        match ui.view {
            View::Home => home::render_home(snapshot, cfg, health, ui, view_h, inner, now),
            View::Services => {
                services::render_services(snapshot, cfg, health, ui, view_h, inner, now)
            }
            View::Security => {
                security::render_security(snapshot, cfg, health, ui, view_h, inner, now)
            }
        }
    };
    for l in &mut view_lines {
        *l = l.fitted(inner);
    }
    let max_scroll = view_lines.len().saturating_sub(view_h);
    let scroll = ui.scroll.min(max_scroll);

    let mut rows: Vec<Line> = Vec::with_capacity(height);

    let mut content_rows: Vec<Line> = Vec::new();
    if let Some(fl) = flash {
        let mut l = Line::new();
        if mx > 0 {
            l.push(" ".repeat(mx), s(Ink::Ink));
        }
        l.extend_line(&fl.fitted(inner));
        content_rows.push(l.fitted(width));
    }
    for line in view_lines.iter().skip(scroll).take(view_h) {
        let mut l = Line::new();
        if mx > 0 {
            l.push(" ".repeat(mx), s(Ink::Ink));
        }
        l.extend_line(&line.fitted(inner));
        if mx > 0 {
            l.push(" ".repeat(mx), s(Ink::Ink));
        }
        content_rows.push(l.fitted(width));
    }
    while content_rows.len() < content_h {
        content_rows.push(Line::new().fitted(width));
    }
    content_rows.truncate(content_h);
    let content_top = rows.len() + flash_rows;
    let content_bottom = content_top + view_h - 1;
    let selected_line = if ui.view == View::Services && !modal_active {
        view_lines
            .iter()
            .position(|l| l.text().trim_start().starts_with('›'))
    } else {
        None
    };
    let focus_row = selected_line
        .filter(|line| *line >= scroll && *line < scroll + view_h)
        .map(|line| content_top + (line - scroll));
    rows.extend(content_rows);

    if compact_bottom {
        rows.truncate(height.saturating_sub(1));
        rows.push(key_bar(ui, width));
    } else {
        rows.push(separator_row(width));
        rows.push(tab_bar(snapshot, cfg, ui, now, width));
        rows.push(key_bar(ui, width));
    }
    rows.truncate(height);
    while rows.len() < height {
        rows.push(Line::new().fitted(width));
    }
    Screen {
        lines: rows,
        focus_row,
        selected_line,
        max_scroll,
        content_top,
        content_bottom,
    }
}

// Keep referenced helpers visible to sibling modules and tests.
#[allow(unused_imports)]
use crate::art::{block_text, SceneKind, COMPACT_HEIGHT, SCENE_HEIGHT, SCENE_WIDTH};
