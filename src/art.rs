//! Embedded ASCII branding and the animated ASCII lighthouse.
//!
//! Startup shows the lighthouse logo rendered from the supplied PNG above the
//! exact 5-line, 65-column WATCHTOWER ASCII wordmark from
//! `docs/assets/watchtower-banner.txt`; the dashboard embeds the animated
//! lighthouse scene. A single Rust binary carries all art at runtime.

use std::io::Cursor;

pub const BANNER: &str = include_str!("../docs/assets/watchtower-banner.txt");
pub const LIGHTHOUSE_STATIC: &str = include_str!("../docs/assets/lighthouse.txt");
pub const LOGO_PNG: &[u8] = include_bytes!("../docs/images/logo.png");

pub fn banner_lines() -> Vec<&'static str> {
    let trimmed = BANNER.trim_end_matches(['\r', '\n']);
    trimmed.lines().collect()
}

/// Decode the supplied lighthouse mark and render it as crisp half-block cells.
/// Returns at insignificant cost; callers may cache the result for the splash.
pub fn logo_art(max_cols: usize, max_rows: usize) -> Vec<String> {
    let Some(bitmap) = decode_logo() else {
        return Vec::new();
    };
    let (x0, y0, x1, y1) = content_bounds(&bitmap);
    if x1 <= x0 || y1 <= y0 || max_cols == 0 || max_rows == 0 {
        return Vec::new();
    }
    let bw = (x1 - x0) as f64;
    let bh = (y1 - y0) as f64;
    // Each terminal cell holds two square pixels vertically. Fit the mark while
    // preserving its aspect ratio inside the requested cell box.
    let px_w = max_cols as f64;
    let px_h = (max_rows * 2) as f64;
    let scale = (px_w / bw).min(px_h / bh);
    let dst_w = (bw * scale).floor().max(1.0) as usize;
    let dst_h = (bh * scale).floor().max(1.0) as usize;
    let dst_w = dst_w.min(max_cols);
    let dst_h = dst_h.min(max_rows * 2);
    // Use an even number of rows so every cell has a top and bottom half.
    let dst_h = if dst_h % 2 == 1 {
        (dst_h + 1).min(max_rows * 2)
    } else {
        dst_h
    };
    let start_col = (max_cols - dst_w) / 2;
    let start_row = ((max_rows * 2) - dst_h) / 2;
    let mut pixels = vec![vec![false; max_cols]; max_rows * 2];
    for py in 0..dst_h {
        let sy0 = y0 as f64 + (py as f64 / dst_h as f64) * bh;
        let sy1 = y0 as f64 + ((py + 1) as f64 / dst_h as f64) * bh;
        for px in 0..dst_w {
            let sx0 = x0 as f64 + (px as f64 / dst_w as f64) * bw;
            let sx1 = x0 as f64 + ((px + 1) as f64 / dst_w as f64) * bw;
            // Average a small supersample of the source region.
            let mut sum = 0u32;
            let mut n = 0u32;
            let steps = 4;
            for ay in 0..steps {
                let sy = (sy0 + (sy1 - sy0) * (ay as f64 + 0.5) / steps as f64) as usize;
                for ax in 0..steps {
                    let sx = (sx0 + (sx1 - sx0) * (ax as f64 + 0.5) / steps as f64) as usize;
                    sum += bitmap.luminance(sx, sy) as u32;
                    n += 1;
                }
            }
            let avg = sum as f64 / n.max(1) as f64;
            if avg >= 72.0 {
                pixels[start_row + py][start_col + px] = true;
            }
        }
    }
    let mut out = Vec::with_capacity(max_rows);
    for cell_y in 0..max_rows {
        let mut line = String::with_capacity(max_cols);
        for x in 0..max_cols {
            let top = pixels[cell_y * 2][x];
            let bottom = pixels[cell_y * 2 + 1][x];
            line.push(match (top, bottom) {
                (true, true) => '█',
                (true, false) => '▀',
                (false, true) => '▄',
                (false, false) => ' ',
            });
        }
        out.push(line);
    }
    out
}

/// Plain ASCII fallback for `--ascii` or a terminal without block glyphs.
pub fn logo_ascii(max_cols: usize, max_rows: usize) -> Vec<String> {
    logo_art(max_cols, max_rows)
        .into_iter()
        .map(|line| {
            line.chars()
                .flat_map(|c| match c {
                    '█' => "##".chars().collect::<Vec<_>>(),
                    '▀' => "# ".chars().collect(),
                    '▄' => " #".chars().collect(),
                    other => vec![other, ' '],
                })
                .collect()
        })
        .collect()
}

struct Bitmap {
    width: usize,
    height: usize,
    rgb: Vec<u8>,
}

impl Bitmap {
    fn rgb_at(&self, x: usize, y: usize) -> (u8, u8, u8) {
        let x = x.min(self.width.saturating_sub(1));
        let y = y.min(self.height.saturating_sub(1));
        let i = (y * self.width + x) * 3;
        (self.rgb[i], self.rgb[i + 1], self.rgb[i + 2])
    }

    fn luminance(&self, x: usize, y: usize) -> u8 {
        let (r, g, b) = self.rgb_at(x, y);
        ((r as u32 * 2126 + g as u32 * 7152 + b as u32 * 722) / 10_000) as u8
    }
}

fn decode_logo() -> Option<Bitmap> {
    decode_png(LOGO_PNG, (0, 0, 0))
}

/// Decode any 8-bit PNG into opaque RGB, compositing alpha over `backdrop`.
fn decode_png(bytes: &[u8], backdrop: (u8, u8, u8)) -> Option<Bitmap> {
    let mut decoder = png::Decoder::new(Cursor::new(bytes));
    decoder.set_transformations(png::Transformations::EXPAND | png::Transformations::STRIP_16);
    let mut reader = decoder.read_info().ok()?;
    let mut buf = vec![0; reader.output_buffer_size()];
    let info = reader.next_frame(&mut buf).ok()?;
    let channels = match info.color_type {
        png::ColorType::Grayscale => 1usize,
        png::ColorType::Rgb => 3,
        png::ColorType::Rgba => 4,
        png::ColorType::GrayscaleAlpha => 2,
        _ => return None,
    };
    let width = info.width as usize;
    let height = info.height as usize;
    let stride = info.line_size;
    if buf.len() < stride * height || stride < width * channels {
        return None;
    }
    let blend = |c: u8, a: u8, bg: u8| -> u8 {
        ((c as u32 * a as u32 + bg as u32 * (255 - a as u32)) / 255) as u8
    };
    let mut rgb = Vec::with_capacity(width * height * 3);
    for y in 0..height {
        let row = &buf[y * stride..y * stride + width * channels];
        match channels {
            1 => {
                for &g in row.iter().take(width) {
                    rgb.extend_from_slice(&[g, g, g]);
                }
            }
            2 => {
                for x in 0..width {
                    let g = row[x * 2];
                    let a = row[x * 2 + 1];
                    rgb.extend_from_slice(&[
                        blend(g, a, backdrop.0),
                        blend(g, a, backdrop.1),
                        blend(g, a, backdrop.2),
                    ]);
                }
            }
            3 => rgb.extend_from_slice(row),
            4 => {
                for x in 0..width {
                    let a = row[x * 4 + 3];
                    rgb.extend_from_slice(&[
                        blend(row[x * 4], a, backdrop.0),
                        blend(row[x * 4 + 1], a, backdrop.1),
                        blend(row[x * 4 + 2], a, backdrop.2),
                    ]);
                }
            }
            _ => return None,
        }
    }
    Some(Bitmap { width, height, rgb })
}

fn content_bounds(bitmap: &Bitmap) -> (usize, usize, usize, usize) {
    let mut x0 = bitmap.width;
    let mut y0 = bitmap.height;
    let mut x1 = 0usize;
    let mut y1 = 0usize;
    for y in 0..bitmap.height {
        for x in 0..bitmap.width {
            if bitmap.luminance(x, y) >= 72 {
                x0 = x0.min(x);
                y0 = y0.min(y);
                x1 = x1.max(x + 1);
                y1 = y1.max(y + 1);
            }
        }
    }
    (x0, y0, x1, y1)
}

const GLYPHS: &[(char, [&str; 5])] = &[
    ('A', ["█████", "█   █", "█████", "█   █", "█   █"]),
    ('L', ["█    ", "█    ", "█    ", "█    ", "█████"]),
    ('G', ["█████", "█    ", "█  ██", "█   █", "█████"]),
    ('O', ["█████", "█   █", "█   █", "█   █", "█████"]),
    ('D', ["████ ", "█   █", "█   █", "█   █", "████ "]),
    ('W', ["█   █", "█   █", "█ █ █", "██ ██", "█   █"]),
    ('R', ["████ ", "█   █", "████ ", "█  █ ", "█   █"]),
    ('N', ["█   █", "██  █", "█ █ █", "█  ██", "█   █"]),
    ('I', ["███", " █ ", " █ ", " █ ", "███"]),
    ('F', ["█████", "█    ", "████ ", "█    ", "█    "]),
    ('E', ["█████", "█    ", "████ ", "█    ", "█████"]),
    ('S', ["█████", "█    ", "█████", "    █", "█████"]),
    ('T', ["█████", "  █  ", "  █  ", "  █  ", "  █  "]),
    (' ', [" ", " ", " ", " ", " "]),
];

/// The large five-row block status word.
pub fn block_text(text: &str) -> Vec<String> {
    let mut rows: Vec<String> = vec![String::new(); 5];
    for (idx, ch) in text.chars().enumerate() {
        let glyph = GLYPHS
            .iter()
            .find(|(c, _)| *c == ch)
            .map(|(_, g)| *g)
            .unwrap_or(GLYPHS[GLYPHS.len() - 1].1);
        for (r, row) in rows.iter_mut().enumerate() {
            if idx > 0 {
                row.push(' ');
            }
            row.push_str(glyph[r]);
        }
    }
    rows
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SceneKind {
    Blank,
    Tower,
    Gallery,
    Lantern,
    Lamp,
    LampDim,
    LampOff,
    TowerGlow,
    TowerGlowDim,
    Window,
    Rail,
    Band,
    StripeDark,
    Rock,
    Door,
    Star,
    StarBright,
    Beam,
    BeamDim,
    Cloud,
    Fog,
    Flame,
    FlameHot,
    FlameEmber,
    Wave,
    WaveBright,
    WaveDim,
}

#[derive(Clone, Copy, Debug)]
struct Cell {
    ch: char,
    kind: SceneKind,
}

impl Default for Cell {
    fn default() -> Self {
        Cell {
            ch: ' ',
            kind: SceneKind::Blank,
        }
    }
}

/// Slim tall observation tower grid. Wide enough for a rotating searchlight
/// and weather effects, narrow enough to stay centered beside the hero copy.
pub const SCENE_WIDTH: usize = 35;
pub const SCENE_HEIGHT: usize = 20;
pub const COMPACT_HEIGHT: usize = 14;

const LAMP_ROW: usize = 5;
const LAMP_COL: usize = SCENE_WIDTH / 2; // 17
const BASE_ROW: usize = 18;
const BEAM_REACH: f64 = 11.0;
const BEAM_TILT: f64 = 2.4;
const BEAM_TRAIL: f64 = 0.42;

/// Rows kept on shorter viewports. Roof, cabin, platform, braces, base and
/// water all survive; the finished compact grid is 35x14.
const COMPACT_ROWS: [usize; COMPACT_HEIGHT] = [1, 2, 3, 4, 5, 6, 7, 8, 10, 11, 13, 15, 18, 19];

/// Even tighter fallback for short stacked layouts (e.g. 80x24). Roof, one
/// window row, lamp, platform, braces, base and water are kept in 10 rows.
pub const MINI_HEIGHT: usize = 10;
const MINI_ROWS: [usize; MINI_HEIGHT] = [1, 3, 4, 5, 7, 10, 11, 13, 18, 19];

fn map_y(full_row: usize, rows: Option<&[usize]>, height: usize) -> Option<usize> {
    match rows {
        Some(rows) => rows.iter().position(|r| *r == full_row),
        None => (full_row < height).then_some(full_row),
    }
}

fn nearest_y(full_row: usize, rows: Option<&[usize]>, height: usize) -> Option<usize> {
    match rows {
        Some(rows) => rows
            .iter()
            .enumerate()
            .min_by_key(|(_, r)| (**r as isize - full_row as isize).unsigned_abs())
            .map(|(i, _)| i),
        None => (full_row < height).then_some(full_row),
    }
}

fn put_m(
    g: &mut [Vec<Cell>],
    full_row: usize,
    c: usize,
    text: &str,
    kind: SceneKind,
    rows: Option<&[usize]>,
) {
    if let Some(cy) = map_y(full_row, rows, g.len()) {
        put(g, cy, c, text, kind);
    }
}

fn put_centered_m(
    g: &mut [Vec<Cell>],
    full_row: usize,
    text: &str,
    kind: SceneKind,
    rows: Option<&[usize]>,
) {
    if let Some(cy) = map_y(full_row, rows, g.len()) {
        put_centered(g, cy, text, kind);
    }
}

fn make_grid(height: usize) -> Vec<Vec<Cell>> {
    vec![vec![Cell::default(); SCENE_WIDTH]; height]
}

fn put(g: &mut [Vec<Cell>], r: usize, c: usize, text: &str, kind: SceneKind) {
    for (i, ch) in text.chars().enumerate() {
        let x = c + i;
        if r < g.len() && x < SCENE_WIDTH && ch != ' ' {
            g[r][x] = Cell { ch, kind };
        }
    }
}

fn put_centered(g: &mut [Vec<Cell>], r: usize, text: &str, kind: SceneKind) {
    let w = text.chars().count();
    if w > SCENE_WIDTH {
        return;
    }
    put(g, r, (SCENE_WIDTH - w) / 2, text, kind);
}

fn draw_tower(g: &mut [Vec<Cell>], rows: Option<&[usize]>) {
    use SceneKind::*;
    // Every span has an odd width so the mast, light and braces share one cell.
    let structure = [
        ("|", Gallery),
        (r"/|\", Gallery),
        (r"/ | \", Gallery),
        (r"/_______\", Gallery),
        ("+---------+", Lantern),
        ("| [] * [] |", Lantern),
        ("| []   [] |", Lantern),
        ("+---------+", Lantern),
        ("+-+-+-+-+-+-+-+", Rail),
        ("|   |     |   |", Rail),
        ("+=============+", Gallery),
        (r"|\       /|", Tower),
        (r"|  \   /  |", Tower),
        ("|    X    |", Tower),
        (r"|  /   \  |", Tower),
        (r"|/       \|", Tower),
        ("+---------+", Gallery),
        (r"|\       /|", Tower),
        ("_|__/___\\__|_", Gallery),
    ];
    for (row, (text, kind)) in structure.iter().copied().enumerate() {
        let Some(y) = map_y(row, rows, g.len()) else {
            continue;
        };
        let half = text.len() / 2;
        g[y][LAMP_COL - half..=LAMP_COL + half].fill(Cell::default());
        put_centered_m(g, row, text, kind, rows);
        if row == 5 || row == 6 {
            for x in [14, 15, 19, 20] {
                g[y][x].kind = Window;
            }
        }
    }
}

fn draw_ray(
    g: &mut [Vec<Cell>],
    theta: f64,
    kind: SceneKind,
    tip_kind: SceneKind,
    wedge: bool,
    rows: Option<&[usize]>,
) {
    let dx = theta.cos();
    let dy = -theta.sin();
    let reach = dx.abs();
    if reach < 0.08 {
        return;
    }
    let side = if dx < 0.0 { -1.0 } else { 1.0 };
    let len = (BEAM_REACH * reach).round() as isize;
    if len < 2 {
        return;
    }
    let height = g.len();
    let lamp_row = map_y(LAMP_ROW, rows, height).unwrap_or(3) as f64;
    let start_col = LAMP_COL as f64 + side * 6.0;
    for k in 1..=len {
        let t = k as f64 / len as f64;
        let c = start_col + side * (k as f64 - 1.0);
        let r = (lamp_row + dy * BEAM_TILT * (k as f64 / 3.0)).round();
        if r < 0.0 || r >= height as f64 || c < 0.0 || c >= SCENE_WIDTH as f64 {
            continue;
        }
        let r = r as usize;
        let c = c as usize;
        // Do not paint the beam inside the enclosed cabin, whether the full
        // grid or a row-mapped compact/mini grid is in use.
        let full_r = rows.and_then(|rs| rs.get(r).copied()).unwrap_or(r);
        if (3..=7).contains(&full_r) && (13..=21).contains(&c) {
            continue;
        }
        let last = k == len;
        let ch = if last {
            if kind == SceneKind::Beam {
                '*'
            } else {
                '+'
            }
        } else if t > 0.25 {
            '~'
        } else {
            '.'
        };
        g[r][c] = Cell {
            ch,
            kind: if last { tip_kind } else { kind },
        };
        if wedge && t > 0.55 && r + 1 < height {
            let wr = r + 1;
            if g[wr][c].ch == ' ' {
                g[wr][c] = Cell {
                    ch: '~',
                    kind: SceneKind::BeamDim,
                };
            }
        }
    }
}

fn put_flames(g: &mut [Vec<Cell>], tick: u64, rows: Option<&[usize]>) {
    // Flames lick around the roof, platform edges and upper braces.
    for (r, c, s) in [
        (0usize, 11usize, r"/^\"),
        (0, 21, r"/^\"),
        (1, 7, r"/^^\"),
        (1, 25, r"\^/"),
        (8, 8, r"/^^\"),
        (8, 23, r"/^^\"),
        (11, 6, r"/^\"),
        (11, 27, r"\^/"),
    ] {
        put_m(g, r, c, s, SceneKind::Flame, rows);
    }
    for (r, c) in [
        (0, 13),
        (0, 20),
        (2, 9),
        (2, 23),
        (5, 8),
        (5, 25),
        (9, 11),
        (9, 23),
    ] {
        if let Some(cy) = map_y(r, rows, g.len()) {
            if cy < g.len() && c < SCENE_WIDTH {
                g[cy][c] = Cell {
                    ch: '^',
                    kind: SceneKind::FlameHot,
                };
            }
        }
    }
    for i in 0..8usize {
        let r = (i * 5 + (tick as usize % 3)) % 14;
        let c = (i * 7 + 3 + tick as usize) % SCENE_WIDTH;
        let Some(cy) = nearest_y(r, rows, g.len()) else {
            continue;
        };
        if cy < g.len() && g[cy][c].ch == ' ' {
            g[cy][c] = Cell {
                ch: if i % 2 == 0 { '^' } else { '.' },
                kind: SceneKind::FlameEmber,
            };
        }
    }
}

/// The tower light pulse completes one pass from cabin to base in 15 frames.
const TOWER_PULSE_TICKS: u64 = 15;

fn draw_tower_glow(g: &mut [Vec<Cell>], tick: u64, rows: Option<&[usize]>) {
    if g.is_empty() {
        return;
    }
    let height = g.len();
    let start = map_y(LAMP_ROW, rows, height).unwrap_or(3);
    let end = map_y(BASE_ROW, rows, height).unwrap_or(height.saturating_sub(2));
    let span = end.saturating_sub(start).max(1);
    let phase = (tick % TOWER_PULSE_TICKS) as usize;
    let last = TOWER_PULSE_TICKS as usize - 1;
    let head = start + (phase * span + last / 2) / last;
    let tail = head.saturating_sub(1).max(start);
    for (r, row) in g.iter_mut().enumerate() {
        let glow = if r == head {
            Some(SceneKind::TowerGlow)
        } else if r == tail && tail != head {
            Some(SceneKind::TowerGlowDim)
        } else {
            None
        };
        let Some(glow) = glow else { continue };
        for cell in row.iter_mut() {
            if matches!(
                cell.kind,
                SceneKind::Tower
                    | SceneKind::Gallery
                    | SceneKind::Lantern
                    | SceneKind::Rail
                    | SceneKind::Band
                    | SceneKind::Window
                    | SceneKind::Lamp
                    | SceneKind::LampDim
            ) {
                cell.kind = glow;
            }
        }
    }
}

fn replace_ascii_grid(g: &mut [Vec<Cell>]) {
    for row in g.iter_mut() {
        for cell in row.iter_mut() {
            cell.ch = match cell.ch {
                '█' => '#',
                '▐' => '|',
                '▒' => ':',
                '▄' => '#',
                other => other,
            };
        }
    }
}

/// Deterministic sparse star field around the narrow tower.
fn star_positions() -> Vec<(usize, usize, char)> {
    const COORDS: &[(usize, usize, char)] = &[
        (0, 4, '*'),
        (0, 8, '.'),
        (0, 29, '.'),
        (0, 32, '*'),
        (1, 12, '.'),
        (1, 27, '*'),
        (2, 2, '*'),
        (2, 31, '.'),
        (3, 6, '.'),
        (3, 29, '*'),
        (4, 1, '*'),
        (4, 33, '.'),
        (5, 8, '.'),
        (5, 27, '*'),
        (6, 0, '.'),
        (6, 31, '.'),
        (7, 3, '*'),
        (7, 32, '*'),
        (8, 1, '.'),
        (10, 2, '*'),
        (10, 33, '.'),
        (12, 8, '.'),
        (13, 1, '*'),
        (14, 30, '.'),
        (15, 5, '*'),
        (16, 33, '*'),
        (17, 1, '.'),
        (18, 27, '*'),
        (19, 4, '.'),
        (20, 32, '.'),
    ];
    COORDS.to_vec()
}

const FOG: &[&[(usize, usize, &str)]] = &[
    &[
        (1, 1, "~ ~ ~ ~"),
        (1, 27, "~ ~ ~ ~"),
        (3, 0, "~ . ~ ~"),
        (3, 28, "~ ~ . ~"),
        (5, 2, ". ~ ~ ~"),
        (5, 29, "~ ~ ."),
        (7, 0, "~ ~ . ~"),
        (7, 28, "~ . ~"),
        (9, 3, "~ ~ ~"),
        (11, 0, "~ . ~ ~"),
        (11, 29, "~ ~ ."),
        (13, 2, "~ ~ ."),
        (15, 29, "~ . ~"),
        (17, 1, "~ ~ ."),
        (19, 29, "~ ~ ."),
    ],
    &[
        (1, 0, "~ ~ ~ ~"),
        (1, 28, "~ ~ ~ ~"),
        (3, 1, "~ . ~ ~"),
        (3, 27, "~ ~ . ~"),
        (5, 0, ". ~ ~ ~"),
        (5, 28, "~ ~ ."),
        (7, 2, "~ . ~ ~"),
        (7, 29, "~ . ~"),
        (9, 1, "~ ~ ~"),
        (11, 2, "~ . ~ ~"),
        (11, 28, "~ ~ ."),
        (13, 0, "~ ~ ."),
        (15, 1, "~ ~ ."),
        (17, 29, "~ . ~"),
        (19, 1, "~ ~ ."),
    ],
];

/// Build the animated scene. `phase` is searchlight rotation in radians,
/// `tick` drives twinkles, glow pulse, flames, waves and fog.
pub fn scene_grid(
    stale: bool,
    warn: bool,
    fire: bool,
    phase: f64,
    tick: u64,
    compact: bool,
    ascii: bool,
) -> Vec<Vec<(char, SceneKind)>> {
    if compact {
        scene_grid_rows(
            COMPACT_ROWS.as_slice(),
            stale,
            warn,
            fire,
            phase,
            tick,
            ascii,
        )
    } else {
        scene_grid_rows(&[], stale, warn, fire, phase, tick, ascii)
    }
}

/// Even tighter 10-row scene for short stacked layouts such as 80x24.
pub fn mini_scene_grid(
    stale: bool,
    warn: bool,
    fire: bool,
    phase: f64,
    tick: u64,
    ascii: bool,
) -> Vec<Vec<(char, SceneKind)>> {
    scene_grid_rows(MINI_ROWS.as_slice(), stale, warn, fire, phase, tick, ascii)
}

fn scene_grid_rows(
    row_map: &[usize],
    stale: bool,
    warn: bool,
    fire: bool,
    phase: f64,
    tick: u64,
    ascii: bool,
) -> Vec<Vec<(char, SceneKind)>> {
    let rows = (!row_map.is_empty()).then_some(row_map);
    let height = rows.map(|r| r.len()).unwrap_or(SCENE_HEIGHT);
    let mut g = make_grid(height);

    for (i, (r, c, ch)) in star_positions().into_iter().enumerate() {
        if stale {
            if i % 3 == 0 {
                if let Some(cy) = map_y(r, rows, height) {
                    g[cy][c] = Cell {
                        ch: '.',
                        kind: SceneKind::Star,
                    };
                }
            }
            continue;
        }
        if fire && i % 4 == 0 {
            continue;
        }
        if let Some(cy) = map_y(r, rows, height) {
            let tw = (i * 3 + (tick / 2) as usize) % 11 == 0;
            g[cy][c] = Cell {
                ch: if tw { '+' } else { ch },
                kind: if tw {
                    SceneKind::StarBright
                } else {
                    SceneKind::Star
                },
            };
        }
    }
    if !stale {
        draw_ray(
            &mut g,
            phase - BEAM_TRAIL,
            SceneKind::BeamDim,
            SceneKind::StarBright,
            false,
            rows,
        );
        draw_ray(&mut g, phase, SceneKind::Beam, SceneKind::Beam, true, rows);
    }
    if warn {
        for (r, c, s) in [
            (0, 1, ".~~~~~."),
            (1, 0, "(       )"),
            (0, 26, ".~~~~~."),
            (1, 25, "(       )"),
            (2, 2, "~ ~ ~"),
            (2, 29, "~ ~ ~"),
        ] {
            put_m(&mut g, r, c, s, SceneKind::Cloud, rows);
        }
    }
    if stale {
        for (r, c, s) in FOG[(tick % 2) as usize] {
            if let Some(cy) = nearest_y(*r, rows, height) {
                put(&mut g, cy, *c, s, SceneKind::Fog);
            }
        }
    }

    draw_tower(&mut g, rows);

    // Lamp at the cabin center.
    let lamp_row = map_y(LAMP_ROW, rows, height).unwrap_or(3);
    if stale {
        g[lamp_row][LAMP_COL] = Cell {
            ch: 'x',
            kind: SceneKind::LampOff,
        };
    } else {
        // A soft alternating glow in the glass follows the sweeping beam.
        if let Some(y) = map_y(6, rows, height) {
            let x = if phase.cos() >= 0.0 { 19 } else { 14 };
            for cell in &mut g[y][x..x + 2] {
                cell.kind = SceneKind::LampDim;
            }
        }
        let facing = phase.cos().abs();
        let (ch, kind) = if facing < 0.42 {
            ('*', SceneKind::Lamp)
        } else if facing > 0.8 {
            ('+', SceneKind::Lamp)
        } else if facing < 0.62 {
            ('*', SceneKind::LampDim)
        } else {
            ('+', SceneKind::LampDim)
        };
        g[lamp_row][LAMP_COL] = Cell { ch, kind };
    }
    if !stale {
        draw_tower_glow(&mut g, tick, rows);
    }
    if fire {
        put_flames(&mut g, tick, rows);
    }

    // Waterline below the base; status changes keep the same geometry.
    let shift = if stale { 0 } else { tick / 2 };
    let bottom = height - 1;
    for (c, cell) in g[bottom].iter_mut().enumerate().take(SCENE_WIDTH) {
        let pat = (c + shift as usize) % 7;
        let ch = if pat == 0 { '^' } else { '~' };
        let kind = if stale {
            SceneKind::WaveDim
        } else if ch == '^' {
            SceneKind::WaveBright
        } else {
            SceneKind::Wave
        };
        *cell = Cell { ch, kind };
    }

    if ascii {
        replace_ascii_grid(&mut g);
    }
    g.into_iter()
        .map(|row| row.into_iter().map(|cell| (cell.ch, cell.kind)).collect())
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn banner_is_exact_five_line_wordmark() {
        let lines = banner_lines();
        assert_eq!(lines.len(), 5);
        assert!(
            lines.iter().all(|l| l.chars().count() == 65),
            "wordmark must be 65 columns"
        );
        assert_eq!(
            lines[0].trim_end(),
            "__        ___  _____ ____ _   _ _____ _____        _______ ____"
        );
        assert_eq!(
            lines[4].trim_end(),
            "   \\_/\\_/_/   \\_\\_| \\____|_| |_| |_| \\___/  \\_/\\_/  |_____|_| \\_\\"
        );
        assert_eq!(
            lines,
            include_str!("../docs/assets/watchtower-banner.txt")
                .trim_end_matches(['\r', '\n'])
                .lines()
                .collect::<Vec<_>>()
        );
        assert!(!BANNER.contains("PRIVATE HOST STATUS"));
    }

    #[test]
    fn logo_decodes_to_block_art_with_ink() {
        let art = logo_art(18, 16);
        assert!(!art.is_empty());
        let rows = art.iter().filter(|l| l.chars().any(|c| c != ' ')).count();
        assert!(
            rows >= 8,
            "logo should be a recognizable half-block mark, got {art:?}"
        );
        let ink = art
            .iter()
            .flat_map(|l| l.chars())
            .filter(|c| *c != ' ')
            .count();
        assert!(ink > 40, "logo art should have visible shape, got {art:?}");
        assert!(art.iter().all(|l| l.chars().count() <= 18));
        assert!(art
            .iter()
            .all(|l| l.chars().all(|c| matches!(c, ' ' | '█' | '▀' | '▄'))));
    }

    #[test]
    fn mast_and_roof_share_the_lamp_axis_in_every_size() {
        for rows in [
            None,
            Some(COMPACT_ROWS.as_slice()),
            Some(MINI_ROWS.as_slice()),
        ] {
            let mut grid = make_grid(rows.map_or(SCENE_HEIGHT, |r| r.len()));
            draw_tower(&mut grid, rows);
            for y in [0, 1, 2, 3, 4, 5, 7, 8, 10, 13, 18] {
                if let Some(r) = map_y(y, rows, grid.len()) {
                    let row = &grid[r];
                    let left = row.iter().position(|c| c.ch != ' ').unwrap();
                    let right = row.iter().rposition(|c| c.ch != ' ').unwrap();
                    assert_eq!(left + right, 2 * LAMP_COL);
                }
            }
        }
    }

    #[test]
    fn scene_has_slim_tower_and_tone_changes() {
        let good = scene_grid(false, false, false, 1.2, 5, false, false);
        let stale = scene_grid(true, false, false, 1.2, 5, false, false);
        let fire = scene_grid(false, false, true, 1.2, 5, false, false);
        assert_eq!(good.len(), SCENE_HEIGHT);
        assert!(good.iter().all(|row| row.len() == SCENE_WIDTH));
        let count = |g: &Vec<Vec<(char, SceneKind)>>, kind: SceneKind| {
            g.iter().flatten().filter(|(_, k)| *k == kind).count()
        };
        assert!(count(&good, SceneKind::Tower) > 20);
        assert!(count(&good, SceneKind::Lamp) > 0);
        assert!(
            count(&good, SceneKind::Beam) >= 2,
            "beam should remain visible beside the cabin"
        );
        assert!(
            count(&good, SceneKind::Window) >= 4,
            "cabin has visible windows"
        );
        assert_eq!(count(&good, SceneKind::Fog), 0);
        assert!(count(&stale, SceneKind::Fog) > 10);
        assert_eq!(count(&stale, SceneKind::Lamp), 0);
        assert_eq!(count(&stale, SceneKind::Beam), 0);
        assert!(count(&fire, SceneKind::Flame) > 3);
        assert!(count(&fire, SceneKind::FlameHot) > 2);
        let compact = scene_grid(false, false, false, 0.4, 3, true, false);
        assert_eq!(compact.len(), COMPACT_HEIGHT);
        assert!(compact.iter().all(|row| row.len() == SCENE_WIDTH));
        assert!(count(&compact, SceneKind::Tower) > 10);
        assert!(count(&compact, SceneKind::Lamp) > 0);
        const {
            assert!(
                SCENE_WIDTH >= 31 && SCENE_WIDTH <= 36,
                "slim tower target width"
            );
        }
    }

    #[test]
    fn tower_light_pulse_runs_down_the_tower_and_switches_off_when_stale() {
        let positions = |g: &Vec<Vec<(char, SceneKind)>>, kind: SceneKind| {
            let mut out = Vec::new();
            for (r, row) in g.iter().enumerate() {
                for (c, (ch, k)) in row.iter().enumerate() {
                    if *k == kind {
                        out.push((r, c, *ch));
                    }
                }
            }
            out
        };
        let count = |g: &Vec<Vec<(char, SceneKind)>>, kind: SceneKind| positions(g, kind).len();
        assert_eq!(
            TOWER_PULSE_TICKS * 70,
            1050,
            "one tower pulse is about a second"
        );
        let good_a = scene_grid(false, false, false, 1.2, 0, false, false);
        let good_b = scene_grid(false, false, false, 1.2, 1, false, false);
        let good_late = scene_grid(false, false, false, 1.2, 5, false, false);
        assert!(
            count(&good_a, SceneKind::TowerGlow) > 0,
            "lantern row lights first"
        );
        assert!(
            count(&good_late, SceneKind::TowerGlow) > 0,
            "pulse lights the tower frame"
        );
        assert!(
            count(&good_late, SceneKind::TowerGlowDim) > 0,
            "pulse has a warm trailing row"
        );
        let head_row = |g: &Vec<Vec<(char, SceneKind)>>| {
            positions(g, SceneKind::TowerGlow)
                .first()
                .map(|(r, _, _)| *r)
                .expect("active glow row")
        };
        assert_eq!(head_row(&good_a), LAMP_ROW);
        assert_eq!(head_row(&good_b), LAMP_ROW + 1);
        assert!(
            head_row(&good_late) > head_row(&good_b),
            "pulse travels down the tower on later frames"
        );
        let wrapped = scene_grid(false, false, false, 1.2, TOWER_PULSE_TICKS, false, false);
        assert_eq!(
            positions(&wrapped, SceneKind::TowerGlow),
            positions(&good_a, SceneKind::TowerGlow),
            "pulse loops after one pass"
        );

        let stale = scene_grid(true, false, false, 1.2, 4, false, false);
        assert_eq!(count(&stale, SceneKind::TowerGlow), 0);
        assert_eq!(count(&stale, SceneKind::TowerGlowDim), 0);

        let compact = scene_grid(false, false, false, 1.2, 5, true, false);
        assert!(count(&compact, SceneKind::TowerGlow) > 0);
        assert!(count(&compact, SceneKind::TowerGlowDim) > 0);
    }

    #[test]
    fn status_blocks_have_five_rows() {
        for word in ["ALL GOOD", "WARNING", "ON FIRE", "STALE"] {
            let rows = block_text(word);
            assert_eq!(rows.len(), 5);
            assert!(rows.iter().all(|r| !r.trim().is_empty()));
        }
    }
}
