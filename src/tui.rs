//! Interactive terminal event loop: raw mode, startup splash, animation ticks,
//! key dispatch, action confirmation and inline receipts.
//!
//! Layout and labels live in `render`; this module only owns the terminal,
//! input, timing and the action backend.

use crate::actions::{self, ActionKind, DockerBackend};
use crate::activity;
use crate::art;
use crate::collector::systemd::filter_units;
use crate::collector::Collector;
use crate::compose;
use crate::config::{self, Config};
use crate::logic::{self, Health};
use crate::logs;
use crate::model::{Snapshot, Tone};
use crate::render::{
    self, content_height_for, menu_actions, render_screen, Ink, Line, Modal, Screen, ServicesPane,
    UiState, View,
};
use crate::util::now_unix;
use crossterm::cursor::{Hide, Show};
use crossterm::event::{poll, read, Event, KeyCode, KeyEvent, KeyEventKind, KeyModifiers};
use crossterm::terminal::{
    disable_raw_mode, enable_raw_mode, size, Clear, ClearType, EnterAlternateScreen,
    LeaveAlternateScreen,
};
use crossterm::{execute, queue};
use std::collections::hash_map::DefaultHasher;
use std::fs;
use std::hash::{Hash, Hasher};
use std::io::{self, Write};
use std::panic::AssertUnwindSafe;
use std::path::PathBuf;
use std::process::Command;
use std::sync::mpsc::{self, Receiver, Sender};
use std::time::{Duration, Instant};

#[derive(Clone, Debug)]
pub struct TuiOptions {
    pub config_path: PathBuf,
    pub no_splash: bool,
    pub no_art: bool,
    pub no_color: bool,
    pub reduced_motion: bool,
}

impl Default for TuiOptions {
    fn default() -> Self {
        Self {
            config_path: config::default_config_path(),
            no_splash: false,
            no_art: false,
            no_color: false,
            reduced_motion: false,
        }
    }
}

impl TuiOptions {
    pub fn color_enabled(&self) -> bool {
        if self.no_color {
            return false;
        }
        // https://no-color.org: any non-empty NO_COLOR disables color.
        !std::env::var_os("NO_COLOR")
            .map(|v| !v.is_empty())
            .unwrap_or(false)
    }
}

// ---------------------------------------------------------------------------
// Field-level painters
// ---------------------------------------------------------------------------

fn write_rows(out: &mut impl Write, lines: &[Line], width: usize, color: bool) -> io::Result<()> {
    let mut buf = String::new();
    // Disable autowrap while painting full-width rows. Without this, a row
    // that fills the last column can wrap or scroll the screen in terminals
    // such as VTE, cutting off the top content row.
    buf.push_str("\x1b[?7l\x1b[H");
    for (row, line) in lines.iter().enumerate() {
        buf.push_str(&format!("\x1b[{};1H", row + 1));
        buf.push_str(&line.to_ansi(width, color));
    }
    buf.push_str("\x1b[?7h");
    out.write_all(buf.as_bytes())?;
    out.flush()
}

fn center_plain(text: &str, width: usize, style: render::Style) -> Line {
    let w = text.chars().count();
    let left = if w >= width { 0 } else { (width - w) / 2 };
    let mut l = Line::new();
    if left > 0 {
        l.push(" ".repeat(left), render::s(Ink::Ink));
    }
    l.push(text.to_string(), style);
    l.fitted(width)
}

/// One startup splash row before color is applied.
enum SplashRow {
    Logo(String),
    Wordmark(String),
    Blank,
}

/// Width of the exact supplied ASCII wordmark.
pub const SPLASH_WIDTH: usize = 65;
/// Width of the rendered half-block lighthouse logo block.
pub const SPLASH_LOGO_WIDTH: usize = 18;
/// Maximum rows the logo may occupy above the wordmark.
pub const SPLASH_LOGO_MAX_ROWS: usize = 16;
/// How long the wordmark decode animation takes.
pub const SPLASH_ANIM_HOLD: Duration = Duration::from_millis(1500);
/// How long the lighthouse logo's own decode animation takes before it locks sharp.
pub const SPLASH_TOWER_ANIM_HOLD: Duration = Duration::from_millis(1000);
/// Step between decode frames; chunky 10 fps steps feel terminal-like
/// instead of gliding smoothly.
pub const SPLASH_ANIM_STEP: Duration = Duration::from_millis(100);
/// How long the startup splash stays on screen before the dashboard paints.
pub const SPLASH_HOLD: Duration = Duration::from_secs(2);

const SPLASH_NOISE: &[u8] = b"#%&@$01+=-:;<>?/\\|_[]{}*^~";

fn splash_hash(row: usize, col: usize, salt: u64) -> u64 {
    let mut x = (row as u64).wrapping_mul(0x9E37_79B9_7F4A_7C15)
        ^ (col as u64).wrapping_mul(0xBF58_476D_1CE4_E5B9)
        ^ salt.wrapping_mul(0x94D0_49BB_1331_11EB);
    x ^= x >> 30;
    x = x.wrapping_mul(0xBF58_476D_1CE4_E5B9);
    x ^= x >> 27;
    x = x.wrapping_mul(0x94D0_49BB_1331_11EB);
    x ^ (x >> 31)
}

fn splash_frame_token(elapsed: Duration, reduced_motion: bool) -> u64 {
    if reduced_motion || elapsed >= SPLASH_ANIM_HOLD {
        return u64::MAX;
    }
    let step = SPLASH_ANIM_STEP.as_millis().max(1);
    (elapsed.as_millis() / step) as u64
}

/// The five wordmark rows shown at `elapsed`. Each cell starts as a changing
/// computer glyph and locks to its exact wordmark character at a scattered,
/// deterministic time, so the wordmark resolves across the whole grid instead
/// of wiping in from one side. At 1.5 seconds, or with reduced motion, this is
/// exactly [`art::banner_lines`].
pub fn splash_wordmark_frame(elapsed: Duration, reduced_motion: bool) -> Vec<String> {
    let banner = art::banner_lines();
    if reduced_motion || elapsed >= SPLASH_ANIM_HOLD {
        return banner.into_iter().map(str::to_string).collect();
    }
    let total = SPLASH_ANIM_HOLD.as_millis().max(1);
    let frame = splash_frame_token(elapsed, false);
    // Quantize lock progress to the same 100ms frame grid as the glyph swaps,
    // so nothing creeps or settles between chunky terminal steps.
    let stepped_ms = frame.saturating_mul(SPLASH_ANIM_STEP.as_millis().max(1) as u64);
    let progress_bp = (stepped_ms as u128 * 1000 / total).min(1000) as u64;
    let mut out = Vec::with_capacity(banner.len());
    for (row, line) in banner.iter().enumerate() {
        let mut text = String::with_capacity(line.len());
        for (col, target) in line.chars().enumerate() {
            // Scatter lock times between 9% and 98.9% of the animation.
            let lock_bp = 90 + splash_hash(row, col, 0x51A7_C0DE) % 900;
            if progress_bp >= lock_bp {
                text.push(target);
            } else {
                let noise = splash_hash(row, col, frame.wrapping_add(1) ^ 0x9E37_79B9);
                if noise % 8 == 0 {
                    text.push(' ');
                } else {
                    let idx = ((noise >> 8) as usize) % SPLASH_NOISE.len();
                    text.push(SPLASH_NOISE[idx] as char);
                }
            }
        }
        out.push(text);
    }
    out
}

/// The lighthouse logo shown at `elapsed`. Every inked cell of the tower starts
/// as a changing terminal glyph and locks to its exact half-block cell at a
/// scattered time over one second, so the tower itself resolves into the sharp
/// mark. At one second, or with reduced motion, this is exactly `base`.
fn splash_logo_frame(base: &[String], elapsed: Duration, reduced_motion: bool) -> Vec<String> {
    if reduced_motion || elapsed >= SPLASH_TOWER_ANIM_HOLD {
        return base.to_vec();
    }
    let total = SPLASH_TOWER_ANIM_HOLD.as_millis().max(1);
    let step = SPLASH_ANIM_STEP.as_millis().max(1) as u64;
    let frame = elapsed.as_millis() as u64 / step;
    let stepped_ms = frame.saturating_mul(step);
    let progress_bp = (stepped_ms as u128 * 1000 / total).min(1000) as u64;
    let mut out = Vec::with_capacity(base.len());
    for (row, line) in base.iter().enumerate() {
        let mut text = String::with_capacity(line.len());
        for (col, target) in line.chars().enumerate() {
            if target == ' ' {
                text.push(' ');
            } else if progress_bp >= 80 + splash_hash(row, col, 0x70E4_A110) % 900 {
                text.push(target);
            } else {
                let noise = splash_hash(row, col, frame.wrapping_add(1) ^ 0x51A7_C0DE);
                let idx = ((noise >> 9) as usize) % SPLASH_NOISE.len();
                text.push(SPLASH_NOISE[idx] as char);
            }
        }
        out.push(text);
    }
    out
}

fn splash_block(
    width: usize,
    height: usize,
    no_art: bool,
    elapsed: Duration,
    reduced_motion: bool,
) -> Option<Vec<SplashRow>> {
    if no_art || width < SPLASH_WIDTH {
        return None;
    }
    let wordmark = splash_wordmark_frame(elapsed, reduced_motion);
    if height < wordmark.len() {
        return None;
    }
    let mut rows = Vec::new();
    let logo_budget = height.saturating_sub(wordmark.len() + 1);
    if logo_budget >= 4 {
        let logo = art::logo_art(SPLASH_LOGO_WIDTH, logo_budget.min(SPLASH_LOGO_MAX_ROWS));
        if !logo.is_empty() {
            for row in splash_logo_frame(&logo, elapsed, reduced_motion) {
                rows.push(SplashRow::Logo(row));
            }
            rows.push(SplashRow::Blank);
        }
    }
    for line in wordmark {
        rows.push(SplashRow::Wordmark(line));
    }
    rows.truncate(height);
    Some(rows)
}

/// Plain/text splash: the supplied lighthouse logo in half-block cells above
/// the exact 5-line, 65-column ASCII wordmark, centered on the screen. Narrow
/// terminals and `--no-art` fall back to the compact `WATCHTOWER` label.
pub fn splash_lines(width: usize, height: usize, no_art: bool) -> Vec<Line> {
    splash_lines_at(width, height, no_art, SPLASH_ANIM_HOLD, false)
}

/// Plain/text splash at `elapsed` into the logo and wordmark decode.
pub fn splash_lines_at(
    width: usize,
    height: usize,
    no_art: bool,
    elapsed: Duration,
    reduced_motion: bool,
) -> Vec<Line> {
    let mut lines: Vec<Line> = Vec::with_capacity(height);
    if let Some(block) = splash_block(width, height, no_art, elapsed, reduced_motion) {
        let top = height.saturating_sub(block.len()) / 2;
        for _ in 0..top {
            lines.push(Line::new().fitted(width));
        }
        for row in block {
            match row {
                SplashRow::Blank => lines.push(Line::new().fitted(width)),
                SplashRow::Logo(text) => {
                    let left = width.saturating_sub(SPLASH_LOGO_WIDTH) / 2;
                    let mut line = Line::new();
                    if left > 0 {
                        line.push(" ".repeat(left), render::s(Ink::Ink));
                    }
                    line.push(text, render::b(Ink::Paper));
                    lines.push(line.fitted(width));
                }
                SplashRow::Wordmark(text) => {
                    let left = width.saturating_sub(SPLASH_WIDTH) / 2;
                    let mut line = Line::new();
                    if left > 0 {
                        line.push(" ".repeat(left), render::s(Ink::Ink));
                    }
                    line.push(text.trim_end().to_string(), render::b(Ink::Paper));
                    lines.push(line.fitted(width));
                }
            }
        }
    } else {
        let top = height.saturating_sub(1) / 2;
        for _ in 0..top {
            lines.push(Line::new().fitted(width));
        }
        lines.push(center_plain("WATCHTOWER", width, render::b(Ink::Paper)));
    }
    while lines.len() < height {
        lines.push(Line::new().fitted(width));
    }
    lines.truncate(height);
    lines
}

const SPLASH_BG: (u8, u8, u8) = render::APP_BG;
const SPLASH_FG: (u8, u8, u8) = (240, 241, 234);

fn reset_black_spaces(n: usize) -> String {
    if n == 0 {
        return String::new();
    }
    format!(
        "\x1b[48;2;{};{};{}m{}\x1b[0m",
        SPLASH_BG.0,
        SPLASH_BG.1,
        SPLASH_BG.2,
        " ".repeat(n)
    )
}

/// Truecolor splash rows: the supplied lighthouse logo above the exact ASCII
/// wordmark, centered on a pitch-black backdrop. Returns `None` when the
/// terminal is narrower than the 65-column wordmark or `--no-art` is active,
/// so the caller falls back to [`splash_lines`].
pub fn splash_ansi(width: usize, height: usize, no_art: bool) -> Option<Vec<String>> {
    splash_ansi_at(width, height, no_art, SPLASH_ANIM_HOLD, false)
}

/// Truecolor splash at `elapsed` into the logo and wordmark decode.
pub fn splash_ansi_at(
    width: usize,
    height: usize,
    no_art: bool,
    elapsed: Duration,
    reduced_motion: bool,
) -> Option<Vec<String>> {
    let block = splash_block(width, height, no_art, elapsed, reduced_motion)?;
    let top = height.saturating_sub(block.len()) / 2;
    let mut out = Vec::with_capacity(height);
    let blank = || reset_black_spaces(width);
    for _ in 0..top {
        out.push(blank());
    }
    for row in block {
        match row {
            SplashRow::Blank => out.push(blank()),
            SplashRow::Logo(text) => {
                let text_len = text.chars().count();
                let left = width.saturating_sub(text_len) / 2;
                let mut line = reset_black_spaces(left);
                line.push_str(&format!(
                    "\x1b[38;2;{};{};{};48;2;{};{};{}m{}",
                    SPLASH_FG.0,
                    SPLASH_FG.1,
                    SPLASH_FG.2,
                    SPLASH_BG.0,
                    SPLASH_BG.1,
                    SPLASH_BG.2,
                    text
                ));
                let right = width.saturating_sub(left + text_len);
                line.push_str(&reset_black_spaces(right));
                out.push(line);
            }
            SplashRow::Wordmark(text) => {
                let trimmed = text.trim_end();
                let left = width.saturating_sub(SPLASH_WIDTH) / 2;
                let mut line = reset_black_spaces(left);
                line.push_str(&format!(
                    "\x1b[38;2;{};{};{};48;2;{};{};{}m{}",
                    SPLASH_FG.0,
                    SPLASH_FG.1,
                    SPLASH_FG.2,
                    SPLASH_BG.0,
                    SPLASH_BG.1,
                    SPLASH_BG.2,
                    trimmed
                ));
                let right = width.saturating_sub(left + trimmed.chars().count());
                line.push_str(&reset_black_spaces(right));
                out.push(line);
            }
        }
    }
    while out.len() < height {
        out.push(blank());
    }
    out.truncate(height);
    Some(out)
}

fn paint_splash(
    out: &mut io::Stdout,
    w: usize,
    h: usize,
    color: bool,
    no_art: bool,
    elapsed: Duration,
    reduced_motion: bool,
) -> io::Result<()> {
    let mut buf = String::from("\x1b[H");
    if color {
        if let Some(rows) = splash_ansi_at(w, h, no_art, elapsed, reduced_motion) {
            for (i, row) in rows.iter().enumerate() {
                buf.push_str(&format!("\x1b[{};1H{}", i + 1, row));
            }
            out.write_all(buf.as_bytes())?;
            return out.flush();
        }
    }
    let lines = splash_lines_at(w, h, no_art, elapsed, reduced_motion);
    buf.push_str(&lines_to_paint(&lines, w, color));
    out.write_all(buf.as_bytes())?;
    out.flush()
}

fn lines_to_paint(lines: &[Line], width: usize, color: bool) -> String {
    let mut buf = String::new();
    for (row, line) in lines.iter().enumerate() {
        buf.push_str(&format!("\x1b[{};1H", row + 1));
        buf.push_str(&line.to_ansi(width, color));
    }
    buf
}

enum SplashResult {
    Done,
    Quit,
}

fn is_ctrl_c(k: &KeyEvent) -> bool {
    matches!(k.code, KeyCode::Char('c') | KeyCode::Char('C'))
        && k.modifiers.contains(KeyModifiers::CONTROL)
}

fn run_splash(color: bool, no_art: bool, reduced_motion: bool) -> SplashResult {
    let mut out = io::stdout();
    let start = Instant::now();
    let hold = SPLASH_HOLD;
    let (w, h) = size().unwrap_or((80, 24));
    let (w, h) = (w.max(1) as usize, h.max(1) as usize);
    let mut frame = splash_frame_token(Duration::ZERO, reduced_motion);
    let _ = queue!(out, Clear(ClearType::All));
    let _ = paint_splash(
        &mut out,
        w,
        h,
        color,
        no_art,
        Duration::ZERO,
        reduced_motion,
    );
    loop {
        let elapsed = start.elapsed();
        if elapsed >= hold {
            return SplashResult::Done;
        }
        if !reduced_motion {
            let next = splash_frame_token(elapsed, false);
            if next != frame {
                frame = next;
                let _ = paint_splash(&mut out, w, h, color, no_art, elapsed, false);
            }
        }
        let wait = (hold - elapsed).min(Duration::from_millis(16));
        match poll(wait) {
            Ok(true) => match read() {
                Ok(Event::Key(k)) => {
                    if k.kind == KeyEventKind::Release {
                        continue;
                    }
                    if is_ctrl_c(&k) {
                        return SplashResult::Quit;
                    }
                    return SplashResult::Done;
                }
                Ok(Event::Resize(nw, nh)) => {
                    let (nw, nh) = (nw.max(1) as usize, nh.max(1) as usize);
                    let _ = queue!(out, Clear(ClearType::All));
                    let _ = paint_splash(&mut out, nw, nh, color, no_art, elapsed, reduced_motion);
                }
                Ok(_) => {}
                Err(_) => return SplashResult::Done,
            },
            Ok(false) => {}
            Err(_) => return SplashResult::Done,
        }
    }
}

// ---------------------------------------------------------------------------
// App state and event loop
// ---------------------------------------------------------------------------

enum LiveCommand {
    Collect { now: u64, invalidate_security: bool },
}

struct PendingRefresh {
    invalidate_security: bool,
    announce: bool,
}

/// Runs live collection off the UI thread so animation, resizing and key
/// presses stay responsive while Docker stats and host probes are in flight.
struct LiveWorker {
    cmd_tx: Sender<LiveCommand>,
    snap_rx: Receiver<Snapshot>,
    in_flight: bool,
    announce_on_result: bool,
    pending: Option<PendingRefresh>,
}

impl LiveWorker {
    fn spawn(mut collector: Collector) -> Self {
        let (cmd_tx, cmd_rx) = mpsc::channel::<LiveCommand>();
        let (snap_tx, snap_rx) = mpsc::channel::<Snapshot>();
        std::thread::spawn(move || {
            while let Ok(LiveCommand::Collect {
                now,
                invalidate_security,
            }) = cmd_rx.recv()
            {
                if invalidate_security {
                    collector.invalidate_security();
                    collector.invalidate_systemd();
                }
                let snapshot = collector.collect(now);
                if snap_tx.send(snapshot).is_err() {
                    break;
                }
            }
        });
        Self {
            cmd_tx,
            snap_rx,
            in_flight: false,
            announce_on_result: false,
            pending: None,
        }
    }

    fn send(&mut self, now: u64, invalidate_security: bool, announce: bool) {
        if self
            .cmd_tx
            .send(LiveCommand::Collect {
                now,
                invalidate_security,
            })
            .is_ok()
        {
            self.in_flight = true;
            self.announce_on_result = announce;
        }
    }

    fn request(&mut self, now: u64, invalidate_security: bool, announce: bool) {
        if self.in_flight {
            let pending = self.pending.get_or_insert(PendingRefresh {
                invalidate_security: false,
                announce: false,
            });
            pending.invalidate_security |= invalidate_security;
            pending.announce |= announce;
        } else {
            self.send(now, invalidate_security, announce);
        }
    }

    fn try_take(&mut self) -> Option<Snapshot> {
        match self.snap_rx.try_recv() {
            Ok(snapshot) => {
                self.in_flight = false;
                Some(snapshot)
            }
            Err(_) => None,
        }
    }
}

struct App {
    cfg: Config,
    opts: TuiOptions,
    ui: UiState,
    snapshot: Snapshot,
    now: u64,
    next_refresh_unix: u64,
    next_frame: Instant,
    last_size: (usize, usize),
    last_frame_painted: Instant,
    dirty: bool,
    quit: bool,
    stdout: io::Stdout,
    live: Option<LiveWorker>,
}

impl App {
    fn with_snapshot(collector: Collector, opts: TuiOptions, snapshot: Snapshot) -> Self {
        let cfg = collector.config().clone();
        let after = now_unix();
        let ui = UiState {
            no_art: opts.no_art,
            paused: opts.reduced_motion,
            ..UiState::default()
        };
        let live = Some(LiveWorker::spawn(collector));
        Self {
            cfg: cfg.clone(),
            opts,
            ui,
            snapshot,
            now: after,
            next_refresh_unix: after.saturating_add(cfg.refresh_secs.max(1)),
            next_frame: Instant::now() + Duration::from_millis(70),
            last_size: (0, 0),
            last_frame_painted: Instant::now() - Duration::from_secs(1),
            dirty: true,
            quit: false,
            stdout: io::stdout(),
            live,
        }
    }

    fn new(collector: Collector, opts: TuiOptions) -> Self {
        let now = now_unix();
        let (snapshot, collector) = {
            let mut collector = collector;
            let first = collector.collect(now);
            (first, collector)
        };
        Self::with_snapshot(collector, opts, snapshot)
    }

    fn health(&self) -> Health {
        logic::evaluate(&self.snapshot, &self.cfg, self.now)
    }

    fn refresh(&mut self, now: u64) {
        self.now = now;
        if let Some(worker) = self.live.as_mut() {
            worker.request(now, false, false);
        }
    }

    fn poll_live(&mut self, now: u64) {
        let Some(worker) = self.live.as_mut() else {
            return;
        };
        let Some(snapshot) = worker.try_take() else {
            return;
        };
        let announce = worker.announce_on_result;
        worker.announce_on_result = false;
        let pending = worker.pending.take();
        self.now = now;
        // A refresh must never redirect an open action to another row.
        if let Modal::Menu { service_idx, .. }
        | Modal::Confirm { service_idx, .. }
        | Modal::ContainerDetail { service_idx } = self.ui.modal
        {
            let old = self.snapshot.docker.containers.get(service_idx);
            let new = snapshot.docker.containers.get(service_idx);
            if !matches!((old,new),(Some(a),Some(b)) if a.container_id==b.container_id && a.container_name==b.container_name && a.state==b.state)
            {
                self.ui.modal = Modal::None;
                self.ui.return_to_detail = false;
                self.flash("Container changed. Select it again.", Tone::Warn, 4);
            }
        }
        self.snapshot = snapshot;
        self.next_refresh_unix = now.saturating_add(self.cfg.refresh_secs.max(1));
        self.clamp_selection();
        self.dirty = true;
        if let Some(pending) = pending {
            if let Some(worker) = self.live.as_mut() {
                worker.send(now, pending.invalidate_security, pending.announce);
            }
        } else if announce {
            self.flash("refreshed", Tone::Good, 2);
        }
    }

    fn clamp_selection(&mut self) {
        let n = self.snapshot.docker.containers.len();
        if n == 0 {
            self.ui.selected = 0;
        } else if self.ui.selected >= n {
            self.ui.selected = n - 1;
        }
        let units = filter_units(
            &self.snapshot.systemd,
            &self.ui.systemd_search,
            self.ui.systemd_filter,
        );
        if units.is_empty() {
            self.ui.systemd_selected = 0;
        } else if self.ui.systemd_selected >= units.len() {
            self.ui.systemd_selected = units.len() - 1;
        }
    }

    fn expire_flash(&mut self, now: u64) {
        if let Some(f) = &self.ui.flash {
            if f.expires_at_unix != 0 && now >= f.expires_at_unix {
                self.ui.flash = None;
                self.dirty = true;
            }
        }
    }

    fn flash(&mut self, text: impl Into<String>, tone: Tone, ttl: u64) {
        self.ui.flash(text, tone, ttl, self.now);
        self.dirty = true;
    }

    fn draw(&mut self) {
        let (w, h) = match size() {
            Ok((w, h)) => (w.max(1) as usize, h.max(1) as usize),
            Err(_) => (80, 24),
        };
        if (w, h) != self.last_size {
            self.last_size = (w, h);
            let _ = queue!(self.stdout, Clear(ClearType::All));
        }
        let health = self.health();
        let mut screen =
            render_screen(&self.snapshot, &self.cfg, &health, &self.ui, self.now, w, h);
        // Clamp the stored scroll offset so Up/End behave predictably after
        // content shrinks or the terminal is resized.
        if self.ui.scroll > screen.max_scroll {
            self.ui.scroll = screen.max_scroll;
            screen = render_screen(&self.snapshot, &self.cfg, &health, &self.ui, self.now, w, h);
        }
        let color = self.opts.color_enabled();
        let _ = write_rows(&mut self.stdout, &screen.lines, w, color);
        self.last_frame_painted = Instant::now();
        self.dirty = false;
    }

    fn auto_reveal_selection(&mut self) {
        // The Services renderer windows each table around its own selection.
        self.ui.scroll = 0;
        self.dirty = true;
    }

    fn page(&self) -> usize {
        let (_, h) = size().unwrap_or((80, 24));
        let h = h.max(1) as usize;
        content_height_for(h).saturating_sub(2).max(3)
    }

    fn move_selection(&mut self, delta: i32) {
        if self.ui.services_focus == ServicesPane::Systemd {
            let n = filter_units(
                &self.snapshot.systemd,
                &self.ui.systemd_search,
                self.ui.systemd_filter,
            )
            .len();
            if n == 0 {
                return;
            }
            let cur = self.ui.systemd_selected.min(n - 1) as i32;
            let next = (cur + delta).clamp(0, n as i32 - 1) as usize;
            if next != self.ui.systemd_selected {
                self.ui.systemd_selected = next;
                self.auto_reveal_selection();
            }
            return;
        }
        let n = self.snapshot.docker.containers.len();
        if n == 0 {
            return;
        }
        let cur = self.ui.selected.min(n - 1) as i32;
        let next = (cur + delta).clamp(0, n as i32 - 1) as usize;
        if next != self.ui.selected {
            self.ui.selected = next;
            self.auto_reveal_selection();
        }
    }

    fn open_audit(&mut self) {
        let path = self.cfg.audit_path();
        let (lines, error) = match actions::audit_tail_lines(&path, 200) {
            Ok(lines) => (lines, None),
            Err(e) => (Vec::new(), Some(e)),
        };
        self.ui.modal = Modal::Audit { lines, error };
        self.ui.scroll = 0;
        self.dirty = true;
    }

    fn toggle_startup_splash(&mut self) {
        let next = !self.cfg.startup_splash;
        match config::set_startup_splash(&self.opts.config_path, next) {
            Ok(()) => {
                self.cfg.startup_splash = next;
                self.flash(
                    format!(
                        "startup splash animation {} · saved to {}",
                        if next { "ON" } else { "OFF" },
                        self.opts.config_path.display()
                    ),
                    Tone::Good,
                    4,
                );
            }
            Err(e) => {
                self.flash(
                    format!("could not save startup splash setting · {e}"),
                    Tone::Fire,
                    5,
                );
            }
        }
    }

    fn open_logs_for(&mut self, service_idx: usize) {
        let Some(c) = self.snapshot.docker.containers.get(service_idx).cloned() else {
            self.flash("blocked · container row no longer exists", Tone::Warn, 3);
            return;
        };
        let id = c
            .container_id
            .as_deref()
            .filter(|s| !s.trim().is_empty())
            .unwrap_or(c.container_name.as_str());
        let (lines, error) = match logs::fetch_container_logs(&self.cfg, id) {
            Ok(lines) => (lines, None),
            Err(e) => (Vec::new(), Some(e)),
        };
        self.ui.modal = Modal::Logs {
            service_idx,
            lines,
            error,
        };
        self.ui.scroll = 0;
        self.dirty = true;
    }

    fn suspend_for_editor(&mut self) -> Result<(), String> {
        let _ = queue!(self.stdout, LeaveAlternateScreen, Show);
        let _ = self.stdout.flush();
        disable_raw_mode().map_err(|e| format!("disable raw mode: {e}"))
    }

    fn resume_after_editor(&mut self) -> Result<(), String> {
        enable_raw_mode().map_err(|e| format!("enable raw mode: {e}"))?;
        let _ = execute!(
            self.stdout,
            EnterAlternateScreen,
            Hide,
            Clear(ClearType::All)
        );
        let _ = self.stdout.flush();
        self.last_size = (0, 0);
        self.dirty = true;
        Ok(())
    }

    fn start_compose_edit(&mut self, service_idx: usize) {
        let Some(c) = self.snapshot.docker.containers.get(service_idx).cloned() else {
            self.flash("blocked · container row no longer exists", Tone::Warn, 3);
            return;
        };
        let Some(info) = c.compose.clone() else {
            self.flash(
                "read-only · container is not Compose-managed",
                Tone::Warn,
                4,
            );
            return;
        };
        let file = match compose::resolve_compose_file(&self.cfg, &info) {
            Ok(f) => f,
            Err(e) => {
                self.flash(format!("compose read-only · {e}"), Tone::Warn, 5);
                return;
            }
        };
        let candidate = match compose::prepare_candidate(&file) {
            Ok(p) => p,
            Err(e) => {
                self.flash(format!("compose edit unavailable · {e}"), Tone::Warn, 5);
                return;
            }
        };
        if let Err(e) = self.suspend_for_editor() {
            let _ = fs::remove_file(&candidate);
            self.flash(format!("editor unavailable · {e}"), Tone::Fire, 4);
            return;
        }
        let argv = compose::editor_argv();
        let status = Command::new(&argv[0])
            .args(&argv[1..])
            .arg(&candidate)
            .status();
        let restore = self.resume_after_editor();
        if let Err(e) = restore {
            let _ = fs::remove_file(&candidate);
            self.flash(format!("terminal restore failed · {e}"), Tone::Fire, 5);
            return;
        }
        match status {
            Ok(st) if st.success() => {}
            Ok(st) => {
                let _ = fs::remove_file(&candidate);
                self.flash(
                    format!("editor exited with status {} · nothing saved", st),
                    Tone::Warn,
                    4,
                );
                return;
            }
            Err(e) => {
                let _ = fs::remove_file(&candidate);
                self.flash(format!("could not start editor · {e}"), Tone::Fire, 4);
                return;
            }
        }
        let original = match fs::read(&file) {
            Ok(b) => b,
            Err(e) => {
                let _ = fs::remove_file(&candidate);
                self.flash(format!("cannot read compose file · {e}"), Tone::Fire, 4);
                return;
            }
        };
        let edited = match fs::read(&candidate) {
            Ok(b) => b,
            Err(e) => {
                let _ = fs::remove_file(&candidate);
                self.flash(format!("cannot read edited candidate · {e}"), Tone::Fire, 4);
                return;
            }
        };
        if original == edited {
            let _ = fs::remove_file(&candidate);
            self.flash("no changes · compose file left untouched", Tone::Stale, 3);
            return;
        }
        let working_dir = info
            .working_dir
            .as_deref()
            .map(config::expand_tilde)
            .or_else(|| file.parent().map(|p| p.to_path_buf()))
            .unwrap_or_else(|| PathBuf::from("."));
        if let Err(e) =
            compose::validate_candidate(&candidate, &working_dir, Duration::from_secs(12))
        {
            let _ = fs::remove_file(&candidate);
            self.flash(
                format!(
                    "compose validation failed · {} · nothing saved",
                    clip_text(&e, 140)
                ),
                Tone::Fire,
                6,
            );
            return;
        }
        let original_text = String::from_utf8_lossy(&original);
        let edited_text = String::from_utf8_lossy(&edited);
        let diff = compose::diff_summary(&original_text, &edited_text, 80);
        if !diff.changed() {
            let _ = fs::remove_file(&candidate);
            self.flash(
                "no textual changes · compose file left untouched",
                Tone::Stale,
                3,
            );
            return;
        }
        let mut hasher = DefaultHasher::new();
        original.hash(&mut hasher);
        let original_hash = hasher.finish();
        self.ui.modal = Modal::ComposeConfirm {
            service_idx,
            container_name: c.container_name.clone(),
            file,
            candidate,
            original_hash,
            added: diff.added,
            removed: diff.removed,
            preview: diff.preview,
        };
        self.ui.scroll = 0;
        self.dirty = true;
    }

    fn perform_compose_commit(&mut self, now: u64) {
        let Modal::ComposeConfirm {
            service_idx,
            container_name,
            file,
            candidate,
            original_hash,
            added,
            removed,
            ..
        } = self.ui.modal.clone()
        else {
            return;
        };
        let back_to_detail = |app: &mut App| {
            app.ui.modal = Modal::ContainerDetail { service_idx };
            app.ui.scroll = 0;
            app.dirty = true;
        };
        let current_name = self
            .snapshot
            .docker
            .containers
            .get(service_idx)
            .map(|c| c.container_name.as_str())
            .unwrap_or("");
        if current_name != container_name {
            let _ = fs::remove_file(&candidate);
            back_to_detail(self);
            self.flash(
                "blocked · container identity changed; nothing saved",
                Tone::Warn,
                4,
            );
            return;
        }
        let current = match fs::read(&file) {
            Ok(b) => b,
            Err(e) => {
                let _ = fs::remove_file(&candidate);
                back_to_detail(self);
                self.flash(
                    format!("blocked · cannot re-read compose file · {e}"),
                    Tone::Fire,
                    5,
                );
                return;
            }
        };
        let mut hasher = DefaultHasher::new();
        current.hash(&mut hasher);
        if hasher.finish() != original_hash {
            let _ = fs::remove_file(&candidate);
            back_to_detail(self);
            self.flash(
                "blocked · compose file changed on disk since editing; nothing saved",
                Tone::Warn,
                5,
            );
            return;
        }
        if let Err(e) = compose::authorize_file(&self.cfg, &file) {
            let _ = fs::remove_file(&candidate);
            back_to_detail(self);
            self.flash(format!("blocked · {e}"), Tone::Warn, 5);
            return;
        }
        let working_dir = self
            .snapshot
            .docker
            .containers
            .get(service_idx)
            .and_then(|c| c.compose.as_ref())
            .and_then(|i| i.working_dir.as_deref())
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(config::expand_tilde)
            .or_else(|| file.parent().map(|p| p.to_path_buf()))
            .unwrap_or_else(|| PathBuf::from("."));
        if let Err(e) =
            compose::validate_candidate(&candidate, &working_dir, Duration::from_secs(12))
        {
            let _ = fs::remove_file(&candidate);
            back_to_detail(self);
            self.flash(
                format!(
                    "blocked · compose validation failed · {} · nothing saved",
                    clip_text(&e, 120)
                ),
                Tone::Fire,
                5,
            );
            return;
        }
        let service_id = self
            .snapshot
            .docker
            .containers
            .get(service_idx)
            .map(|c| {
                if c.service_id.trim().is_empty() {
                    c.container_name.clone()
                } else {
                    c.service_id.clone()
                }
            })
            .unwrap_or_else(|| container_name.to_string());
        let action_id = format!("{now}-{}-compose-edit-{service_idx}", std::process::id());
        let audit_path = self.cfg.audit_path();
        let intent = actions::AuditRecord {
            at_unix: now,
            at_iso: crate::util::iso_utc(now),
            phase: "intent".into(),
            action_id: action_id.clone(),
            actor: actions::actor_name(),
            host: crate::collector::hostname(),
            service: service_id,
            container: container_name.to_string(),
            action: ActionKind::ComposeEdit,
            result: "pending".into(),
            detail: format!(
                "compose edit validated (+{added}/-{removed}); backup then atomic save via {} (no restart/deploy)",
                file.display()
            ),
        };
        if let Err(e) = actions::append_audit(&audit_path, &intent) {
            let _ = fs::remove_file(&candidate);
            back_to_detail(self);
            self.flash(
                format!("blocked · audit log unavailable; nothing saved · {e}"),
                Tone::Fire,
                5,
            );
            return;
        }
        match compose::commit_candidate(&self.cfg, &file, &candidate, now) {
            Ok(backup) => {
                let _ = fs::remove_file(&candidate);
                let result = actions::AuditRecord {
                    at_unix: now,
                    at_iso: crate::util::iso_utc(now),
                    phase: "result".into(),
                    action_id,
                    actor: actions::actor_name(),
                    host: crate::collector::hostname(),
                    service: self
                        .snapshot
                        .docker
                        .containers
                        .get(service_idx)
                        .map(|c| {
                            if c.service_id.trim().is_empty() {
                                c.container_name.clone()
                            } else {
                                c.service_id.clone()
                            }
                        })
                        .unwrap_or_else(|| container_name.to_string()),
                    container: container_name.to_string(),
                    action: ActionKind::ComposeEdit,
                    result: "ok".into(),
                    detail: format!(
                        "saved compose file with backup {}; container was not restarted or redeployed",
                        backup.display()
                    ),
                };
                let _ = actions::append_audit(&audit_path, &result);
                activity::record_note(
                    &self.cfg,
                    &format!("compose:{service_idx}:{}", file.display()),
                    Tone::Good,
                    format!("Compose file for {container_name} saved (no restart)"),
                    now,
                );
                back_to_detail(self);
                self.flash(
                    format!(
                        "saved {} · backup {} · not restarted",
                        file.display(),
                        backup.display()
                    ),
                    Tone::Good,
                    5,
                );
                self.refresh(now_unix());
            }
            Err(e) => {
                let _ = fs::remove_file(&candidate);
                let failed = actions::AuditRecord {
                    at_unix: now,
                    at_iso: crate::util::iso_utc(now),
                    phase: "result".into(),
                    action_id,
                    actor: actions::actor_name(),
                    host: crate::collector::hostname(),
                    service: container_name.to_string(),
                    container: container_name.to_string(),
                    action: ActionKind::ComposeEdit,
                    result: "failed".into(),
                    detail: format!("save failed; original preserved · {}", clip_text(&e, 160)),
                };
                let _ = actions::append_audit(&audit_path, &failed);
                back_to_detail(self);
                self.flash(
                    format!("save failed · original preserved · {}", clip_text(&e, 120)),
                    Tone::Fire,
                    5,
                );
            }
        }
    }

    fn perform_confirmed_action(&mut self, service_idx: usize, action: ActionKind) {
        let now = now_unix();
        self.now = now;
        let health = self.health();
        if health.stale {
            self.ui.modal = Modal::None;
            self.flash(
                format!(
                    "blocked · heartbeat is {}s old (stale after {}s); actions paused",
                    health.age_secs, self.cfg.thresholds.stale_after_secs
                ),
                Tone::Warn,
                3,
            );
            return;
        }
        let Some(container) = self.snapshot.docker.containers.get(service_idx).cloned() else {
            self.ui.modal = Modal::None;
            self.flash("blocked · service row no longer exists", Tone::Warn, 3);
            return;
        };
        let service_id = if container.service_id.is_empty() {
            container.container_name.clone()
        } else {
            container.service_id.clone()
        };
        if !self.snapshot.docker.available
            || !menu_actions(&container).contains(&action)
            || !self.cfg.service(&service_id).is_some_and(|svc| {
                svc.container == container.container_name && svc.id == container.service_id
            })
        {
            self.ui.modal = Modal::None;
            self.flash(
                "Container or state changed. Select it again.",
                Tone::Warn,
                4,
            );
            return;
        }
        if let Err(reason) = actions::precheck(&self.cfg, &service_id) {
            self.ui.modal = Modal::None;
            self.flash(format!("blocked · {reason}"), Tone::Warn, 3);
            return;
        }
        let backend = DockerBackend;
        let receipt = actions::execute_action(&self.cfg, &service_id, action, &backend, now);
        let tone = if receipt.ok {
            Tone::Good
        } else if receipt.outcome.starts_with("blocked") {
            Tone::Warn
        } else {
            Tone::Fire
        };
        let text = format!("{}: {}", container.name, receipt.outcome);
        activity::record_action(
            &self.cfg,
            &container.container_name,
            action,
            receipt.ok,
            &receipt.outcome,
            now,
        );
        if self.ui.return_to_detail {
            self.ui.modal = Modal::ContainerDetail { service_idx };
        } else {
            self.ui.modal = Modal::None;
        }
        self.ui.return_to_detail = false;
        self.ui.scroll = 0;
        self.flash(text, tone, 3);
        // Re-collect immediately so the row and the receipt agree.
        self.refresh(now_unix());
    }

    fn open_unit_actions(&mut self, unit: crate::model::SystemdUnit) {
        if self.health().stale || !self.cfg.actions.enabled || !self.cfg.actions.systemd_enabled {
            self.flash(
                "Service actions require fresh live data and actions.systemd_enabled",
                Tone::Warn,
                4,
            );
        } else if actions::unit_actions(&unit).is_empty() {
            self.flash("No action available for this unit or state", Tone::Warn, 4);
        } else {
            self.ui.modal = Modal::UnitAction {
                unit,
                choice: 0,
                confirm: false,
            };
            self.ui.scroll = 0;
            self.dirty = true;
        }
    }

    fn confirm_unit(&mut self, unit: crate::model::SystemdUnit, choice: usize, now: u64) {
        self.ui.modal = Modal::None;
        if self.health().stale
            || !self.snapshot.systemd.available
            || !self
                .snapshot
                .systemd
                .units
                .iter()
                .any(|u| u.unit == unit.unit && u.state == unit.state && u.enabled == unit.enabled)
        {
            self.flash(
                "Service data changed or unavailable. Refresh and retry.",
                Tone::Warn,
                4,
            );
            return;
        }
        let Some(&action) = actions::unit_actions(&unit).get(choice) else {
            return;
        };
        if let Err(e) = self.suspend_for_editor() {
            self.flash(e, Tone::Fire, 4);
            return;
        }
        let result = actions::execute_unit(&self.cfg, &unit, action, now);
        if self.resume_after_editor().is_err() {
            self.quit = true;
            return;
        }
        let (msg, tone) = match result {
            Ok(m) => (m, Tone::Good),
            Err(e) => (e, Tone::Fire),
        };
        self.flash(format!("{}  {msg}", unit.unit), tone, 6);
        if let Some(worker) = self.live.as_mut() {
            worker.request(now_unix(), true, false);
        }
    }

    fn handle_key(&mut self, key: KeyEvent) {
        if key.kind == KeyEventKind::Release {
            return;
        }
        let now = now_unix();
        self.now = now;
        self.expire_flash(now);
        if is_ctrl_c(&key) {
            self.quit = true;
            return;
        }
        let code = key.code;
        if self.ui.systemd_searching && matches!(self.ui.modal, Modal::None) {
            match code {
                KeyCode::Enter | KeyCode::Esc => {
                    self.ui.systemd_searching = false;
                    self.dirty = true;
                }
                KeyCode::Backspace => {
                    self.ui.systemd_search.pop();
                    self.ui.systemd_selected = 0;
                    self.clamp_selection();
                    self.auto_reveal_selection();
                    self.dirty = true;
                }
                KeyCode::Char(c)
                    if !key
                        .modifiers
                        .intersects(KeyModifiers::CONTROL | KeyModifiers::ALT)
                        && self.ui.systemd_search.chars().count() < 64 =>
                {
                    self.ui.systemd_search.push(c);
                    self.ui.systemd_selected = 0;
                    self.clamp_selection();
                    self.auto_reveal_selection();
                    self.dirty = true;
                }
                _ => {}
            }
            return;
        }
        match self.ui.modal.clone() {
            Modal::Help | Modal::Audit { .. } => match code {
                KeyCode::Esc | KeyCode::Char('q') | KeyCode::Char('Q') | KeyCode::Char('?') => {
                    if code == KeyCode::Char('?') && matches!(self.ui.modal, Modal::Audit { .. }) {
                        // '?' while reading audit switches to help rather than closing.
                        self.ui.modal = Modal::Help;
                        self.ui.scroll = 0;
                    } else {
                        self.ui.modal = Modal::None;
                        self.ui.scroll = 0;
                    }
                    self.dirty = true;
                }
                KeyCode::Char('o') | KeyCode::Char('O') => {
                    if matches!(self.ui.modal, Modal::Audit { .. }) {
                        self.ui.modal = Modal::None;
                        self.ui.scroll = 0;
                        self.dirty = true;
                    } else {
                        self.open_audit();
                    }
                }
                KeyCode::Up | KeyCode::Char('k') => {
                    self.ui.scroll = self.ui.scroll.saturating_sub(1);
                    self.dirty = true;
                }
                KeyCode::Down | KeyCode::Char('j') => {
                    self.ui.scroll = self.ui.scroll.saturating_add(1);
                    self.dirty = true;
                }
                KeyCode::PageUp => {
                    self.ui.scroll = self.ui.scroll.saturating_sub(self.page());
                    self.dirty = true;
                }
                KeyCode::PageDown => {
                    self.ui.scroll = self.ui.scroll.saturating_add(self.page());
                    self.dirty = true;
                }
                KeyCode::Home => {
                    self.ui.scroll = 0;
                    self.dirty = true;
                }
                KeyCode::End => {
                    self.ui.scroll = usize::MAX / 4;
                    self.dirty = true;
                }
                _ => {}
            },
            Modal::Menu {
                service_idx,
                choice,
            } => {
                let actions = self
                    .snapshot
                    .docker
                    .containers
                    .get(service_idx)
                    .map(menu_actions)
                    .unwrap_or_default();
                match code {
                    KeyCode::Esc | KeyCode::Char('q') | KeyCode::Char('Q') => {
                        self.ui.modal = if self.ui.return_to_detail {
                            Modal::ContainerDetail { service_idx }
                        } else {
                            Modal::None
                        };
                        self.ui.scroll = 0;
                        self.dirty = true;
                    }
                    KeyCode::Up | KeyCode::Char('k') => {
                        if !actions.is_empty() {
                            let next = if choice == 0 {
                                actions.len() - 1
                            } else {
                                choice - 1
                            };
                            self.ui.modal = Modal::Menu {
                                service_idx,
                                choice: next,
                            };
                            self.dirty = true;
                        }
                    }
                    KeyCode::Down | KeyCode::Char('j') => {
                        if !actions.is_empty() {
                            let next = (choice + 1) % actions.len();
                            self.ui.modal = Modal::Menu {
                                service_idx,
                                choice: next,
                            };
                            self.dirty = true;
                        }
                    }
                    KeyCode::Enter => {
                        if let Some(action) =
                            actions.get(choice.min(actions.len().saturating_sub(1)))
                        {
                            if !actions.is_empty() {
                                self.ui.modal = Modal::Confirm {
                                    service_idx,
                                    action: *action,
                                };
                                self.ui.scroll = 0;
                                self.dirty = true;
                            }
                        }
                    }
                    _ => {}
                }
            }
            Modal::Confirm {
                service_idx,
                action,
            } => {
                match code {
                    KeyCode::Char('y') | KeyCode::Char('Y') => {
                        self.perform_confirmed_action(service_idx, action);
                    }
                    _ => {
                        // Any other key cancels without touching anything.
                        self.ui.modal = if self.ui.return_to_detail {
                            Modal::ContainerDetail { service_idx }
                        } else {
                            Modal::None
                        };
                        self.ui.return_to_detail = false;
                        self.ui.scroll = 0;
                        self.flash("cancelled · nothing changed", Tone::Stale, 2);
                    }
                }
            }
            Modal::UnitAction {
                unit,
                choice,
                confirm,
            } => {
                self.dirty = true;
                let count = actions::unit_actions(&unit).len().max(1);
                match code {
                    KeyCode::Char('y' | 'Y') if confirm => self.confirm_unit(unit, choice, now),
                    KeyCode::Enter if !confirm => {
                        self.ui.modal = Modal::UnitAction {
                            unit,
                            choice,
                            confirm: true,
                        }
                    }
                    KeyCode::Up | KeyCode::Char('k') if !confirm => {
                        self.ui.modal = Modal::UnitAction {
                            unit,
                            choice: (choice + count - 1) % count,
                            confirm: false,
                        }
                    }
                    KeyCode::Down | KeyCode::Char('j') if !confirm => {
                        self.ui.modal = Modal::UnitAction {
                            unit,
                            choice: (choice + 1) % count,
                            confirm: false,
                        }
                    }
                    _ => self.ui.modal = Modal::None,
                }
            }
            Modal::UnitDetail { unit } => match code {
                KeyCode::Char('a' | 'A') => self.open_unit_actions(unit),
                KeyCode::Esc | KeyCode::Char('q') | KeyCode::Char('Q') => {
                    self.ui.modal = Modal::None;
                    self.ui.scroll = 0;
                    self.dirty = true;
                }
                KeyCode::Up | KeyCode::Char('k') => {
                    self.ui.scroll = self.ui.scroll.saturating_sub(1);
                    self.dirty = true;
                }
                KeyCode::Down | KeyCode::Char('j') => {
                    self.ui.scroll = self.ui.scroll.saturating_add(1);
                    self.dirty = true;
                }
                KeyCode::PageUp => {
                    self.ui.scroll = self.ui.scroll.saturating_sub(self.page());
                    self.dirty = true;
                }
                KeyCode::PageDown => {
                    self.ui.scroll = self.ui.scroll.saturating_add(self.page());
                    self.dirty = true;
                }
                KeyCode::Home => {
                    self.ui.scroll = 0;
                    self.dirty = true;
                }
                KeyCode::End => {
                    self.ui.scroll = usize::MAX / 4;
                    self.dirty = true;
                }
                _ => {}
            },
            Modal::ContainerDetail { service_idx } => match code {
                KeyCode::Esc | KeyCode::Char('q') | KeyCode::Char('Q') => {
                    self.ui.modal = Modal::None;
                    self.ui.return_to_detail = false;
                    self.ui.scroll = 0;
                    self.dirty = true;
                }
                KeyCode::Char('a') | KeyCode::Char('A') => {
                    self.ui.modal = Modal::Menu {
                        service_idx,
                        choice: 0,
                    };
                    self.ui.return_to_detail = true;
                    self.ui.scroll = 0;
                    self.dirty = true;
                }
                KeyCode::Char('l') | KeyCode::Char('L') => {
                    self.open_logs_for(service_idx);
                }
                KeyCode::Char('e') | KeyCode::Char('E') => {
                    self.start_compose_edit(service_idx);
                }
                KeyCode::Up | KeyCode::Char('k') => {
                    self.ui.scroll = self.ui.scroll.saturating_sub(1);
                    self.dirty = true;
                }
                KeyCode::Down | KeyCode::Char('j') => {
                    self.ui.scroll = self.ui.scroll.saturating_add(1);
                    self.dirty = true;
                }
                KeyCode::PageUp => {
                    self.ui.scroll = self.ui.scroll.saturating_sub(self.page());
                    self.dirty = true;
                }
                KeyCode::PageDown => {
                    self.ui.scroll = self.ui.scroll.saturating_add(self.page());
                    self.dirty = true;
                }
                KeyCode::Home => {
                    self.ui.scroll = 0;
                    self.dirty = true;
                }
                KeyCode::End => {
                    self.ui.scroll = usize::MAX / 4;
                    self.dirty = true;
                }
                _ => {}
            },
            Modal::Logs { service_idx, .. } => match code {
                KeyCode::Esc | KeyCode::Char('q') | KeyCode::Char('Q') => {
                    self.ui.modal = Modal::ContainerDetail { service_idx };
                    self.ui.scroll = 0;
                    self.dirty = true;
                }
                KeyCode::Up | KeyCode::Char('k') => {
                    self.ui.scroll = self.ui.scroll.saturating_sub(1);
                    self.dirty = true;
                }
                KeyCode::Down | KeyCode::Char('j') => {
                    self.ui.scroll = self.ui.scroll.saturating_add(1);
                    self.dirty = true;
                }
                KeyCode::PageUp => {
                    self.ui.scroll = self.ui.scroll.saturating_sub(self.page());
                    self.dirty = true;
                }
                KeyCode::PageDown => {
                    self.ui.scroll = self.ui.scroll.saturating_add(self.page());
                    self.dirty = true;
                }
                KeyCode::Home => {
                    self.ui.scroll = 0;
                    self.dirty = true;
                }
                KeyCode::End => {
                    self.ui.scroll = usize::MAX / 4;
                    self.dirty = true;
                }
                _ => {}
            },
            Modal::ComposeConfirm {
                service_idx,
                candidate,
                ..
            } => match code {
                KeyCode::Char('y') | KeyCode::Char('Y') => {
                    self.perform_compose_commit(now);
                }
                _ => {
                    let _ = fs::remove_file(&candidate);
                    self.ui.modal = Modal::ContainerDetail { service_idx };
                    self.ui.scroll = 0;
                    self.flash("cancelled · compose file unchanged", Tone::Stale, 2);
                }
            },
            Modal::None => self.handle_main_key(code, now),
        }
    }

    fn handle_main_key(&mut self, code: KeyCode, now: u64) {
        match code {
            KeyCode::Char('q') | KeyCode::Char('Q') => self.quit = true,
            KeyCode::Char('1') => {
                self.ui.switch_view(View::Home);
                self.dirty = true;
            }
            KeyCode::Char('2') => {
                self.ui.switch_view(View::Services);
                self.dirty = true;
            }
            KeyCode::Char('3') => {
                self.ui.switch_view(View::Security);
                self.dirty = true;
            }
            KeyCode::Tab => {
                let next = self.ui.view.next();
                self.ui.switch_view(next);
                self.dirty = true;
            }
            KeyCode::BackTab => {
                let prev = self.ui.view.prev();
                self.ui.switch_view(prev);
                self.dirty = true;
            }
            KeyCode::Up | KeyCode::Char('k') => {
                if self.ui.view == View::Services {
                    self.move_selection(-1);
                } else {
                    self.ui.scroll = self.ui.scroll.saturating_sub(1);
                    self.dirty = true;
                }
            }
            KeyCode::Down | KeyCode::Char('j') => {
                if self.ui.view == View::Services {
                    self.move_selection(1);
                } else {
                    self.ui.scroll = self.ui.scroll.saturating_add(1);
                    self.dirty = true;
                }
            }
            KeyCode::Left | KeyCode::Char('h') if self.ui.view == View::Services => {
                self.ui.services_focus = ServicesPane::Systemd;
                self.ui.systemd_searching = false;
                self.auto_reveal_selection();
                self.dirty = true;
            }
            KeyCode::Right | KeyCode::Char('l') if self.ui.view == View::Services => {
                self.ui.services_focus = ServicesPane::Docker;
                self.ui.systemd_searching = false;
                self.auto_reveal_selection();
                self.dirty = true;
            }
            KeyCode::Enter => {
                if self.ui.view == View::Services {
                    if self.ui.services_focus == ServicesPane::Systemd {
                        let units = filter_units(
                            &self.snapshot.systemd,
                            &self.ui.systemd_search,
                            self.ui.systemd_filter,
                        );
                        if let Some(unit) = units.get(self.ui.systemd_selected) {
                            self.ui.modal = Modal::UnitDetail {
                                unit: (*unit).clone(),
                            };
                            self.ui.scroll = 0;
                            self.dirty = true;
                        }
                    } else if !self.snapshot.docker.containers.is_empty() {
                        self.clamp_selection();
                        self.ui.modal = Modal::ContainerDetail {
                            service_idx: self.ui.selected,
                        };
                        self.ui.return_to_detail = false;
                        self.ui.scroll = 0;
                        self.dirty = true;
                    }
                }
            }
            KeyCode::Esc => {
                if self.ui.view == View::Services
                    && self.ui.services_focus == ServicesPane::Systemd
                    && !self.ui.systemd_searching
                {
                    self.ui.services_focus = ServicesPane::Docker;
                    self.auto_reveal_selection();
                    self.dirty = true;
                }
            }
            KeyCode::Char('/') if self.ui.view == View::Services => {
                self.ui.services_focus = ServicesPane::Systemd;
                self.ui.systemd_searching = true;
                self.ui.systemd_selected = 0;
                self.ui.scroll = 0;
                self.dirty = true;
            }
            KeyCode::Char('a' | 'A')
                if self.ui.view == View::Services
                    && self.ui.services_focus == ServicesPane::Systemd =>
            {
                if let Some(unit) = filter_units(
                    &self.snapshot.systemd,
                    &self.ui.systemd_search,
                    self.ui.systemd_filter,
                )
                .get(self.ui.systemd_selected)
                {
                    self.open_unit_actions((*unit).clone());
                }
            }
            KeyCode::PageUp | KeyCode::PageDown | KeyCode::Home | KeyCode::End
                if self.ui.view == View::Services =>
            {
                let step = match code {
                    KeyCode::PageUp => -(self.page() as i32 / 2),
                    KeyCode::PageDown => self.page() as i32 / 2,
                    KeyCode::Home => -1_000_000,
                    _ => 1_000_000,
                };
                self.move_selection(step);
            }
            KeyCode::PageUp => {
                self.ui.scroll = self.ui.scroll.saturating_sub(self.page());
                self.dirty = true;
            }
            KeyCode::PageDown => {
                self.ui.scroll = self.ui.scroll.saturating_add(self.page());
                self.dirty = true;
            }
            KeyCode::Home => {
                self.ui.scroll = 0;
                self.dirty = true;
            }
            KeyCode::End => {
                self.ui.scroll = usize::MAX / 4;
                self.dirty = true;
            }
            KeyCode::Char('r') | KeyCode::Char('R') => {
                if let Some(worker) = self.live.as_mut() {
                    worker.request(now, true, true);
                }
            }
            KeyCode::Char('o') | KeyCode::Char('O') => self.open_audit(),
            KeyCode::Char('?') => {
                self.ui.modal = Modal::Help;
                self.ui.scroll = 0;
                self.dirty = true;
            }
            KeyCode::Char('p') | KeyCode::Char('P') => {
                self.ui.paused = !self.ui.paused;
                self.dirty = true;
            }
            KeyCode::Char('a') | KeyCode::Char('A') => {
                if self.ui.view == View::Services
                    && self.ui.services_focus == ServicesPane::Docker
                    && !self.snapshot.docker.containers.is_empty()
                {
                    self.clamp_selection();
                    self.ui.modal = Modal::Menu {
                        service_idx: self.ui.selected,
                        choice: 0,
                    };
                    self.ui.return_to_detail = false;
                    self.ui.scroll = 0;
                    self.dirty = true;
                }
            }
            KeyCode::Char('t') | KeyCode::Char('T') if self.ui.view == View::Security => {
                self.toggle_startup_splash();
            }
            KeyCode::Char('f') | KeyCode::Char('F')
                if self.ui.view == View::Services
                    && self.ui.services_focus == ServicesPane::Systemd =>
            {
                self.ui.systemd_filter = self.ui.systemd_filter.next();
                self.ui.systemd_selected = 0;
                self.clamp_selection();
                self.auto_reveal_selection();
                self.dirty = true;
            }
            _ => {}
        }
    }

    fn tick(&mut self) {
        let now = now_unix();
        if now != self.now {
            self.now = now;
            self.expire_flash(now);
            self.dirty = true;
        }
        if now >= self.next_refresh_unix {
            if let Some(worker) = self.live.as_mut() {
                if !worker.in_flight {
                    worker.send(now, false, false);
                }
            }
        }
        self.poll_live(now);
        let animate = !self.ui.paused && !self.opts.reduced_motion;
        if animate && Instant::now() >= self.next_frame {
            self.ui.frame = self.ui.frame.wrapping_add(1);
            self.next_frame = Instant::now() + Duration::from_millis(70);
            // Only the Home scene animates; skip repaints on other views unless
            // something else marked the frame dirty.
            if self.ui.view == View::Home && matches!(self.ui.modal, Modal::None) {
                self.dirty = true;
            }
        }
        if self.dirty {
            self.draw();
        }
    }

    fn run(&mut self) {
        while !self.quit {
            self.tick();
            let wait = if self.ui.paused || self.opts.reduced_motion {
                Duration::from_millis(150)
            } else {
                Duration::from_millis(40)
            };
            match poll(wait) {
                Ok(true) => {
                    // Drain queued input in bounded batches so a held arrow
                    // key paints continuously instead of stalling until the
                    // terminal's repeat queue empties.
                    const MAX_EVENTS_PER_FRAME: usize = 16;
                    for _ in 0..MAX_EVENTS_PER_FRAME {
                        if !poll(Duration::ZERO).unwrap_or(false) {
                            break;
                        }
                        match read() {
                            Ok(Event::Key(k)) => self.handle_key(k),
                            Ok(Event::Resize(_, _)) => self.dirty = true,
                            Ok(_) => {}
                            Err(_) => break,
                        }
                        if self.quit {
                            break;
                        }
                    }
                }
                Ok(false) => {}
                Err(_) => break,
            }
        }
    }
}

// ---------------------------------------------------------------------------
// Terminal lifecycle
// ---------------------------------------------------------------------------

fn restore_terminal() {
    let mut out = io::stdout();
    let _ = execute!(out, Show, LeaveAlternateScreen);
    let _ = disable_raw_mode();
}

fn run_inner(collector: Collector, opts: TuiOptions) -> Result<(), String> {
    enable_raw_mode().map_err(|e| format!("cannot enable raw mode: {e}"))?;
    let mut out = io::stdout();
    if let Err(e) = execute!(out, EnterAlternateScreen, Hide) {
        let _ = disable_raw_mode();
        return Err(format!("cannot enter alternate screen: {e}"));
    }
    let _ = queue!(out, Clear(ClearType::All));
    let _ = out.flush();

    // Determine splash before starting work. CLI --no-splash always wins over
    // the persisted startup_splash preference.
    let startup_splash = collector.config().startup_splash;
    let show_splash = !opts.no_splash && startup_splash;
    // Start the first live collection alongside the splash so the 2 second
    // wordmark is never held on screen waiting for host probes to finish.
    let mut collector_slot = Some(collector);
    let prefetch = if show_splash {
        let mut prefetch_collector = collector_slot.take().expect("collector available");
        let collected_at = now_unix();
        Some(std::thread::spawn(move || {
            let snapshot = prefetch_collector.collect(collected_at);
            (prefetch_collector, snapshot)
        }))
    } else {
        None
    };

    if show_splash {
        match run_splash(opts.color_enabled(), opts.no_art, opts.reduced_motion) {
            SplashResult::Done => {}
            SplashResult::Quit => return Ok(()),
        }
        // The wordmark is strictly a 2 second splash: clear it before waiting
        // for any remaining collection work.
        let _ = execute!(out, Clear(ClearType::All));
        let _ = out.flush();
        // Swallow keys pressed during the tail of the splash so a held key
        // does not fire a dashboard command by accident.
        while poll(Duration::ZERO).unwrap_or(false) {
            let _ = read();
        }
    }

    let mut app = match prefetch {
        Some(handle) => match handle.join() {
            Ok((collector, snapshot)) => App::with_snapshot(collector, opts, snapshot),
            Err(_) => return Err("initial collection thread failed".into()),
        },
        None => App::new(collector_slot.take().expect("collector available"), opts),
    };
    app.run();
    Ok(())
}

/// Run the full-screen Watchtower TUI. The terminal is always restored, even on
/// panic, before the error or panic is propagated.
pub fn run(collector: Collector, opts: TuiOptions) -> Result<(), String> {
    let result = std::panic::catch_unwind(AssertUnwindSafe(|| run_inner(collector, opts)));
    restore_terminal();
    match result {
        Ok(inner) => inner,
        Err(payload) => std::panic::resume_unwind(payload),
    }
}

/// The status label used in splash-free contexts and tests.
pub fn splash_static(w: usize, h: usize, no_art: bool) -> Screen {
    Screen {
        lines: splash_lines(w, h, no_art),
        ..Screen::default()
    }
}

fn clip_text(text: &str, max: usize) -> String {
    let one = text.lines().next().unwrap_or(text).trim();
    if one.chars().count() <= max {
        one.to_string()
    } else {
        let mut out: String = one.chars().take(max.saturating_sub(1)).collect();
        out.push('…');
        out
    }
}
