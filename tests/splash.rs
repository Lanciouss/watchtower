//! Splash, branding, ANSI and footer contract checks.

use std::time::Duration;
use watchtower::art;
use watchtower::config::Config;
use watchtower::logic;
use watchtower::render::{render_screen, s, Ink, Line, Modal, Screen, UiState, View};
use watchtower::tui::splash_lines;

fn plain(lines: &[Line]) -> Vec<String> {
    lines.iter().map(|l| l.text()).collect()
}

fn splash_logo_grid(ansi: &[String], width: usize) -> Vec<Vec<char>> {
    let stripped: Vec<String> = ansi.iter().map(|r| strip_ansi(r)).collect();
    let non_empty: Vec<&String> = stripped.iter().filter(|t| !t.trim().is_empty()).collect();
    let banner = art::banner_lines();
    let (logo_rows, _) = non_empty.split_at(non_empty.len() - banner.len());
    let left = (width - watchtower::tui::SPLASH_LOGO_WIDTH) / 2;
    logo_rows
        .iter()
        .map(|row| {
            row.chars()
                .skip(left)
                .take(watchtower::tui::SPLASH_LOGO_WIDTH)
                .collect()
        })
        .collect()
}

fn logo_palette_char(c: char) -> bool {
    matches!(c, ' ' | '█' | '▀' | '▄')
}

fn logo_decode_char(c: char) -> bool {
    logo_palette_char(c) || c.is_ascii_graphic()
}

#[test]
fn embedded_banner_is_the_exact_supplied_ascii_wordmark() {
    let banner = art::banner_lines();
    assert_eq!(banner.len(), 5, "splash is the exact 5-line ASCII wordmark");
    assert!(
        banner.iter().all(|l| l.chars().count() == 65),
        "every line is 65 columns"
    );
    let expected_trimmed = [
        "__        ___  _____ ____ _   _ _____ _____        _______ ____",
        "\\ \\      / / \\|_   _/ ___| | | |_   _/ _ \\ \\      / / ____|  _ \\",
        " \\ \\ /\\ / / _ \\ | || |   | |_| | | || | | \\ \\ /\\ / /|  _| | |_) |",
        "  \\ V  V / ___ \\| || |___|  _  | | || |_| |\\ V  V / | |___|  _ <",
        "   \\_/\\_/_/   \\_\\_| \\____|_| |_| |_| \\___/  \\_/\\_/  |_____|_| \\_\\",
    ];
    // Compare against the doc file so trailing spaces stay exact as well.
    let doc = std::fs::read_to_string(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/docs/assets/watchtower-banner.txt"
    ))
    .unwrap();
    let doc_lines: Vec<&str> = doc.trim_end_matches(['\r', '\n']).lines().collect();
    assert_eq!(
        banner, doc_lines,
        "binary must embed the supplied wordmark unchanged"
    );
    assert_eq!(doc_lines.len(), 5);
    assert!(doc_lines.iter().all(|l| l.chars().count() == 65));
    assert_eq!(doc_lines[0].trim_end(), expected_trimmed[0]);
    assert_eq!(doc_lines[1].trim_end(), expected_trimmed[1]);
    assert_eq!(doc_lines[2].trim_end(), expected_trimmed[2]);
    assert_eq!(doc_lines[3].trim_end(), expected_trimmed[3]);
    assert_eq!(doc_lines[4].trim_end(), expected_trimmed[4]);
    assert!(!art::BANNER.contains("PRIVATE HOST STATUS"));
}

#[test]
fn wide_splash_shows_logo_above_exact_five_line_wordmark() {
    let (w, h) = (90usize, 30usize);
    let lines = splash_lines(w, h, false);
    assert_eq!(lines.len(), h);
    assert!(
        lines.iter().all(|l| l.width() == w),
        "splash must fill the width"
    );
    let texts = plain(&lines);
    let non_empty: Vec<&String> = texts.iter().filter(|t| !t.trim().is_empty()).collect();
    let banner = art::banner_lines();
    assert!(
        non_empty.len() > banner.len() + 4,
        "logo block should sit above the wordmark: {texts:#?}"
    );
    let (logo_rows, wordmark_rows) = non_empty.split_at(non_empty.len() - banner.len());

    // The logo is the supplied lighthouse mark in half-block cells.
    assert!(
        logo_rows.len() >= 6,
        "logo should have a visible block of rows"
    );
    assert!(
        logo_rows.iter().all(|r| r.chars().all(logo_palette_char)),
        "logo must be the supplied half-block art, got {logo_rows:?}"
    );
    let ink = logo_rows
        .iter()
        .flat_map(|r| r.chars())
        .filter(|c| matches!(c, '█' | '▀' | '▄'))
        .count();
    assert!(
        ink > 40,
        "logo art should be visibly inked, got {ink} cells"
    );

    // A blank separator row sits between the logo and the wordmark.
    let first_wordmark_idx = texts
        .iter()
        .position(|t| {
            t.trim_end()
                == format!(
                    "{}{}",
                    " ".repeat((w - watchtower::tui::SPLASH_WIDTH) / 2),
                    banner[0].trim_end()
                )
                .trim_end()
        })
        .expect("wordmark first row");
    assert!(first_wordmark_idx > 0);
    assert!(
        texts[first_wordmark_idx - 1].trim().is_empty(),
        "logo and wordmark need a blank row between them"
    );
    assert!(
        texts[..first_wordmark_idx - 1]
            .iter()
            .any(|t| !t.trim().is_empty()),
        "logo rows must appear above the wordmark"
    );

    // The exact 5-line wordmark follows unchanged.
    let left = (w - watchtower::tui::SPLASH_WIDTH) / 2;
    for (row, expected) in banner.iter().enumerate() {
        let want = format!("{}{}", " ".repeat(left), expected.trim_end());
        assert_eq!(
            wordmark_rows[row].trim_end(),
            want.trim_end(),
            "wordmark row {row} mismatch"
        );
    }
}

#[test]
fn narrow_splash_falls_back_to_compact_label_only() {
    let (w, h) = (40usize, 16usize);
    let lines = splash_lines(w, h, false);
    let texts = plain(&lines);
    assert!(lines.iter().all(|l| l.width() == w));
    let non_empty: Vec<&String> = texts.iter().filter(|t| !t.trim().is_empty()).collect();
    assert_eq!(non_empty.len(), 1, "{texts:#?}");
    assert_eq!(non_empty[0].trim(), "WATCHTOWER");
    for ch in ['█', '▀', '▄'] {
        assert!(!texts.join("\n").contains(ch));
    }
}

#[test]
fn no_art_splash_keeps_compact_label_without_block_art() {
    let texts = plain(&splash_lines(90, 30, true));
    let non_empty: Vec<&String> = texts.iter().filter(|t| !t.trim().is_empty()).collect();
    assert_eq!(non_empty.len(), 1);
    assert_eq!(non_empty[0].trim(), "WATCHTOWER");
    for ch in ['█', '▀', '▄'] {
        assert!(
            !texts.join("\n").contains(ch),
            "no-art splash must not contain half blocks"
        );
    }
    // A tiny terminal still yields an exact geometry without panicking.
    let tiny = splash_lines(20, 4, false);
    assert_eq!(tiny.len(), 4);
    assert!(tiny.iter().all(|l| l.width() == 20));
}

#[test]
fn colored_splash_paints_logo_above_wordmark_on_pitch_black() {
    let ansi = watchtower::tui::splash_ansi(120, 34, false).expect("truecolor splash");
    assert_eq!(ansi.len(), 34);
    for row in &ansi {
        let plain = strip_ansi(row);
        assert_eq!(
            plain.chars().count(),
            120,
            "row must fill the terminal width"
        );
    }
    let joined = ansi.join("");
    assert!(
        joined.contains("48;2;0;0;0"),
        "pitch-black splash backdrop missing"
    );
    assert!(
        joined.contains("38;2;240;241;234"),
        "paper logo/wordmark ink missing"
    );
    let stripped = ansi.iter().map(|r| strip_ansi(r)).collect::<Vec<_>>();
    let non_empty: Vec<&String> = stripped.iter().filter(|t| !t.trim().is_empty()).collect();
    let banner = art::banner_lines();
    assert!(
        non_empty.len() > banner.len() + 4,
        "colored splash should show logo plus wordmark"
    );
    let (logo_rows, wordmark_rows) = non_empty.split_at(non_empty.len() - banner.len());
    let logo_joined = logo_rows
        .iter()
        .map(|r| r.trim())
        .collect::<Vec<_>>()
        .join("");
    assert!(!logo_joined.is_empty());
    assert!(
        logo_rows
            .iter()
            .all(|r| r.trim().chars().all(logo_palette_char)),
        "logo rows must contain only half-block art"
    );
    assert!(
        logo_rows.len() >= 6,
        "logo should be a visible block above the wordmark"
    );
    for (row, expected) in banner.iter().enumerate() {
        assert!(
            wordmark_rows[row].contains(expected.trim_end()),
            "row {row} missing from colored splash"
        );
    }
    assert!(!joined.contains("PRIVATE HOST STATUS"));
    assert!(
        joined.chars().any(|c| matches!(c, '█' | '▀' | '▄')),
        "logo half-block art missing"
    );
    assert!(watchtower::tui::splash_ansi(120, 34, true).is_none());
    assert!(watchtower::tui::splash_ansi(40, 12, false).is_none());
    assert!(watchtower::tui::splash_ansi(65, 8, false).is_some());
    assert_eq!(
        watchtower::tui::SPLASH_HOLD.as_secs(),
        2,
        "splash holds for 2 seconds"
    );
}

#[test]
fn splash_wordmark_decodes_in_scattered_chunky_steps_and_finishes_in_one_point_five_seconds() {
    use watchtower::tui::{
        splash_ansi, splash_ansi_at, splash_lines_at, splash_wordmark_frame, SPLASH_ANIM_HOLD,
        SPLASH_ANIM_STEP, SPLASH_HOLD,
    };
    assert_eq!(SPLASH_ANIM_HOLD, Duration::from_millis(1500));
    assert_eq!(SPLASH_ANIM_STEP, Duration::from_millis(100));
    assert_eq!(SPLASH_HOLD, Duration::from_secs(2));
    let banner = art::banner_lines();
    let full: Vec<String> = banner.iter().map(|line| (*line).to_string()).collect();

    let first = splash_wordmark_frame(Duration::ZERO, false);
    let second = splash_wordmark_frame(Duration::from_millis(100), false);
    assert_ne!(first, full, "starts scrambled, not already finished");
    assert_ne!(first, second, "glyphs swap only on 100ms steps");
    assert_eq!(
        splash_wordmark_frame(Duration::from_millis(140), false),
        second,
        "a frame holds until the next chunky step"
    );
    let mid = splash_wordmark_frame(Duration::from_millis(750), false);
    assert_ne!(mid, full, "mid-animation frame is still decoding");
    assert_eq!(
        splash_wordmark_frame(Duration::from_millis(1500), false),
        full
    );
    assert_eq!(
        splash_wordmark_frame(Duration::from_millis(1900), false),
        full
    );
    assert_eq!(
        splash_wordmark_frame(Duration::ZERO, true),
        full,
        "reduced motion shows the finished wordmark statically"
    );
    assert!(first.iter().all(|line| line.chars().count() == 65));
    assert!(first
        .iter()
        .all(|line| line.bytes().all(|b| b.is_ascii_graphic() || b == b' ')));

    // Mismatches at the midpoint are spread across both sides of the grid, so
    // this is not a left-to-right or column-by-column wipe.
    let mut left_mismatch = 0;
    let mut right_mismatch = 0;
    for (row, expected) in banner.iter().enumerate() {
        for (col, want) in expected.chars().enumerate() {
            let got = mid[row].chars().nth(col).unwrap();
            if got != want {
                if col < 32 {
                    left_mismatch += 1;
                } else {
                    right_mismatch += 1;
                }
            }
        }
    }
    assert!(
        left_mismatch >= 10,
        "left half should still be decoding, got {left_mismatch} mismatches"
    );
    assert!(
        right_mismatch >= 10,
        "right half should still be decoding, got {right_mismatch} mismatches"
    );

    // Mid-animation ANSI frame keeps the logo intact above the scrambled grid.
    let mid_ansi = splash_ansi_at(120, 34, false, Duration::from_millis(750), false)
        .expect("mid animation frame");
    let stripped: Vec<String> = mid_ansi.iter().map(|r| strip_ansi(r)).collect();
    let non_empty: Vec<&String> = stripped.iter().filter(|t| !t.trim().is_empty()).collect();
    let (logo_rows, wordmark_rows) = non_empty.split_at(non_empty.len() - banner.len());
    assert!(logo_rows.len() >= 6, "logo stays visible during the decode");
    assert!(logo_rows
        .iter()
        .all(|r| r.trim().chars().all(logo_decode_char)));
    let left_pad = (120 - watchtower::tui::SPLASH_WIDTH) / 2;
    for (row, expected_cells) in mid.iter().enumerate() {
        let row_cells: String = wordmark_rows[row]
            .chars()
            .skip(left_pad)
            .take(watchtower::tui::SPLASH_WIDTH)
            .collect();
        assert_eq!(
            row_cells, *expected_cells,
            "ANSI mid frame must match plain animation row {row}"
        );
    }
    assert_eq!(
        splash_ansi_at(120, 34, false, Duration::from_millis(1500), false),
        splash_ansi(120, 34, false),
        "finished animation equals the full splash"
    );

    // The plain NO_COLOR path animates as well, and reduced motion stays static.
    let plain_mid = splash_lines_at(90, 30, false, Duration::from_millis(750), false);
    let plain_full = splash_lines_at(90, 30, false, Duration::ZERO, true);
    assert_ne!(plain_mid, plain_full);
    assert_eq!(
        splash_lines_at(90, 30, false, Duration::from_millis(1500), false),
        plain_full
    );
}

#[test]
fn splash_tower_logo_decodes_into_the_sharp_lighthouse_in_one_second() {
    use watchtower::tui::{
        splash_ansi, splash_ansi_at, splash_lines_at, SPLASH_ANIM_HOLD, SPLASH_ANIM_STEP,
        SPLASH_LOGO_WIDTH, SPLASH_TOWER_ANIM_HOLD,
    };
    assert_eq!(SPLASH_ANIM_STEP, Duration::from_millis(100));
    assert_eq!(SPLASH_TOWER_ANIM_HOLD, Duration::from_millis(1000));
    let base = art::logo_art(SPLASH_LOGO_WIDTH, 16);
    assert_eq!(base.len(), 16);
    let base_grid: Vec<Vec<char>> = base.iter().map(|line| line.chars().collect()).collect();
    let at = |ms: u64| {
        splash_ansi_at(120, 34, false, Duration::from_millis(ms), false).expect("animated splash")
    };
    let g0 = splash_logo_grid(&at(0), 120);
    let g1 = splash_logo_grid(&at(100), 120);
    let g2 = splash_logo_grid(&at(200), 120);
    assert_ne!(g0, base_grid, "tower starts as scrambled terminal glyphs");
    assert_ne!(g0, g1, "tower glyphs swap on the 100ms step");
    assert_ne!(g1, g2);
    assert_eq!(
        splash_logo_grid(&at(140), 120),
        g1,
        "tower holds its frame between chunky steps"
    );
    let mid = splash_logo_grid(&at(500), 120);
    assert_ne!(mid, base_grid, "tower is still decoding at half a second");

    for grid in [&g0, &g1, &mid] {
        assert_eq!(grid.len(), base_grid.len());
        for (row, base_line) in base_grid.iter().enumerate() {
            assert_eq!(grid[row].len(), base_line.len());
            for (col, base_ch) in base_line.iter().enumerate() {
                if *base_ch == ' ' {
                    assert_eq!(
                        grid[row][col], ' ',
                        "tower blank cell stays blank at ({row}, {col})"
                    );
                } else {
                    assert!(
                        *base_ch == grid[row][col] || logo_decode_char(grid[row][col]),
                        "tower cell at ({row}, {col}) has unexpected glyph"
                    );
                }
            }
        }
    }

    let settled = splash_logo_grid(&at(1000), 120);
    assert_eq!(
        settled, base_grid,
        "tower locks into the sharp supplied lighthouse mark at one second"
    );
    assert_eq!(
        splash_logo_grid(&at(1900), 120),
        base_grid,
        "tower stays sharp after locking"
    );
    let reduced = splash_logo_grid(
        &splash_ansi_at(120, 34, false, Duration::ZERO, true).expect("reduced motion splash"),
        120,
    );
    assert_eq!(
        reduced, base_grid,
        "reduced motion shows the finished tower without decoding"
    );
    assert_eq!(
        splash_ansi_at(120, 34, false, SPLASH_ANIM_HOLD, false),
        splash_ansi(120, 34, false),
        "finished animation equals the full splash"
    );

    // The plain NO_COLOR path decodes the same tower art on the same steps.
    let plain_mid = plain(&splash_lines_at(
        90,
        30,
        false,
        Duration::from_millis(500),
        false,
    ));
    let plain_settled = plain(&splash_lines_at(
        90,
        30,
        false,
        Duration::from_millis(1000),
        false,
    ));
    assert_ne!(plain_mid, plain_settled);
    assert!(
        plain_settled
            .iter()
            .any(|line| line.contains('█') || line.contains('▀') || line.contains('▄')),
        "settled plain splash keeps the half-block tower"
    );
}

#[test]
fn ansi_painter_honors_no_color_and_truecolor() {
    let mut line = Line::new();
    line.push("ok", s(Ink::Good));
    line.push(" warn", watchtower::render::b(Ink::Warn));
    let plain = line.to_ansi(20, false);
    assert!(
        !plain.contains('\u{1b}'),
        "NO_COLOR output must be plain text"
    );
    assert_eq!(plain.chars().count(), 20);
    assert!(plain.starts_with("ok warn"));
    let colored = line.to_ansi(20, true);
    assert!(
        colored.contains("38;2;121;217;155"),
        "Good truecolor missing"
    );
    assert!(
        colored.contains("38;2;255;180;84"),
        "Warn truecolor missing"
    );
    assert!(
        colored.contains("48;2;0;0;0"),
        "pitch-black background missing"
    );
    assert!(colored.ends_with("\x1b[0m"));
    let stripped = strip_ansi(&colored);
    assert_eq!(stripped.chars().count(), 20);
}

fn strip_ansi(input: &str) -> String {
    let mut out = String::new();
    let mut chars = input.chars().peekable();
    while let Some(c) = chars.next() {
        if c == '\u{1b}' {
            if chars.peek() == Some(&'[') {
                chars.next();
                for n in chars.by_ref() {
                    if n.is_ascii_alphabetic() {
                        break;
                    }
                }
            }
        } else {
            out.push(c);
        }
    }
    out
}

#[test]
fn footer_shows_real_keys() {
    let now = 1_800_000_000;
    let snap = watchtower::model::Snapshot::default();
    let cfg = Config::default();
    let health = logic::evaluate(&snap, &cfg, now);
    let base = UiState {
        view: View::Services,
        ..Default::default()
    };
    let text = render_screen(&snap, &cfg, &health, &base, now, 140, 40).plain();
    let footer = text.lines().last().unwrap();
    for key in ["R refresh", "O audit", "? help", "P pause", "Q quit"] {
        assert!(footer.contains(key), "footer missing {key}: {footer}");
    }
}

#[test]
fn every_view_opens_at_the_first_row() {
    // Switching views must reset scroll; the pinned strip plus content start
    // are always the first rows the operator sees.
    let now = 1_800_000_000;
    let snap = watchtower::model::Snapshot::default();
    let cfg = Config::default();
    let health = logic::evaluate(&snap, &cfg, now);
    let mut ui = UiState {
        ..Default::default()
    };
    ui.scroll = 0;
    let home = render_screen(&snap, &cfg, &health, &ui, now, 110, 34);
    // No top app header: Home opens directly on its status block.
    assert!(
        !home.lines[0].text().contains("WATCHTOWER"),
        "{}",
        home.lines[0].text()
    );
    assert!(
        home.lines[0].text().contains('█'),
        "{}",
        home.lines[0].text()
    );
    let switched = View::Home.next();
    ui.switch_view(switched);
    assert_eq!(ui.scroll, 0);
    let services = render_screen(&snap, &cfg, &health, &ui, now, 110, 34);
    assert!(
        services.lines[0].text().contains("SERVICES"),
        "{}",
        services.lines[0].text()
    );
    assert_eq!(services.lines.len(), 34);
    // A modal replaces content starting at row zero and keeps the key bar.
    ui.modal = Modal::Help;
    let help = Screen {
        lines: render_screen(&snap, &cfg, &health, &ui, now, 110, 34).lines,
        ..Default::default()
    };
    assert!(help.lines[0].text().contains("WATCHTOWER HELP"));
    assert!(help.lines[33].text().contains("Esc close"));
}
