//! Small formatting and time helpers (no external date crate needed).

use std::time::{SystemTime, UNIX_EPOCH};

pub fn now_unix() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

/// Compact age for metric rows: 42s, 14m, 3h, 2d.
pub fn age_short(seconds: u64) -> String {
    if seconds < 60 {
        format!("{seconds}s")
    } else if seconds < 3600 {
        format!("{}m", seconds / 60)
    } else if seconds < 86_400 {
        format!("{}h", seconds / 3600)
    } else {
        format!("{}d", seconds / 86_400)
    }
}

pub fn ago(seconds: u64) -> String {
    format!("{} ago", age_short(seconds))
}

/// Heartbeat label: keeps seconds visible around the stale boundary (e.g. 94s ago).
pub fn heartbeat_label(seconds: u64) -> String {
    if seconds < 120 {
        format!("{seconds}s ago")
    } else {
        ago(seconds)
    }
}

pub fn uptime_label(seconds: u64) -> String {
    let days = seconds / 86_400;
    let hours = (seconds % 86_400) / 3600;
    let mins = (seconds % 3600) / 60;
    if days > 0 {
        format!("{days}d {hours:02}h {mins:02}m")
    } else if hours > 0 {
        format!("{hours}h {mins:02}m")
    } else {
        format!("{mins}m")
    }
}

pub fn gib_label(bytes: u64) -> String {
    let g = bytes as f64 / 1_073_741_824.0;
    if g >= 10.0 {
        format!("{g:.0} GiB")
    } else {
        format!("{g:.1} GiB")
    }
}

pub fn mib_label(bytes: u64) -> String {
    let m = bytes as f64 / 1_048_576.0;
    if m >= 1024.0 {
        gib_label(bytes)
    } else {
        format!("{m:.0} MiB")
    }
}

pub fn rate_label(bytes_per_sec: u64) -> String {
    let b = bytes_per_sec as f64;
    if b >= 1_048_576.0 {
        format!("{:.1} MiB/s", b / 1_048_576.0)
    } else if b >= 1024.0 {
        format!("{:.0} KiB/s", b / 1024.0)
    } else {
        format!("{bytes_per_sec} B/s")
    }
}

pub fn pct_label(value: f64) -> String {
    format!("{:.0}%", value.clamp(0.0, 100.0))
}

/// UTC timestamp in `YYYY-MM-DDTHH:MM:SSZ` form.
pub fn iso_utc(unix: u64) -> String {
    let days = (unix / 86_400) as i64;
    let rem = unix % 86_400;
    let (year, month, day) = civil_from_days(days);
    format!(
        "{year:04}-{month:02}-{day:02}T{:02}:{:02}:{:02}Z",
        rem / 3600,
        (rem % 3600) / 60,
        rem % 60
    )
}

/// Howard Hinnant's civil date algorithm, valid for timestamps near the present.
fn civil_from_days(days_since_epoch: i64) -> (i64, u32, u32) {
    let z = days_since_epoch + 719_468;
    let era = if z >= 0 { z } else { z - 146_096 } / 146_097;
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let mut y = yoe + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    if m <= 2 {
        y += 1;
    }
    (y, m as u32, d as u32)
}

/// Parse RFC 3339 timestamps such as `2026-12-28T08:00:00.000Z` or with a
/// numeric offset (`+08:00`). Returns Unix seconds. Without a date crate.
pub fn parse_rfc3339(raw: &str) -> Option<u64> {
    let s = raw.trim().trim_matches('"');
    if s.len() < 20 {
        return None;
    }
    let year: i64 = s.get(0..4)?.parse().ok()?;
    let month: u32 = s.get(5..7)?.parse().ok()?;
    let day: u32 = s.get(8..10)?.parse().ok()?;
    if s.as_bytes().get(4) != Some(&b'-') || s.as_bytes().get(7) != Some(&b'-') {
        return None;
    }
    let sep = s.as_bytes().get(10).copied()?;
    if sep != b'T' && sep != b't' && sep != b' ' {
        return None;
    }
    let hour: i64 = s.get(11..13)?.parse().ok()?;
    let min: i64 = s.get(14..16)?.parse().ok()?;
    let sec: i64 = s.get(17..19)?.parse().ok()?;
    if !(1..=12).contains(&month) || !(1..=31).contains(&day) || hour > 23 || min > 59 || sec > 60 {
        return None;
    }
    let mut rest = &s[19..];
    if let Some(stripped) = rest.strip_prefix('.') {
        let digits = stripped.bytes().take_while(|b| b.is_ascii_digit()).count();
        rest = &stripped[digits..];
    }
    let offset_secs: i64 = match rest.as_bytes().first().copied()? {
        b'Z' | b'z' if rest.len() == 1 => 0,
        b'+' | b'-' => {
            if rest.len() != 6 {
                return None;
            }
            let sign = if rest.starts_with('+') { 1 } else { -1 };
            let oh: i64 = rest.get(1..3)?.parse().ok()?;
            let om: i64 = rest.get(4..6)?.parse().ok()?;
            sign * (oh * 3600 + om * 60)
        }
        _ => return None,
    };
    let days = days_from_civil(year, month, day);
    let unix = days * 86_400 + hour * 3600 + min * 60 + sec - offset_secs;
    if unix < 0 {
        None
    } else {
        Some(unix as u64)
    }
}

fn days_from_civil(year: i64, month: u32, day: u32) -> i64 {
    let y = if month <= 2 { year - 1 } else { year };
    let era = if y >= 0 { y } else { y - 399 } / 400;
    let yoe = y - era * 400;
    let m = month as i64;
    let doy = (153 * (m + if m > 2 { -3 } else { 9 }) + 2) / 5 + day as i64 - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    era * 146_097 + doe - 719_468
}

/// Human duration for model load time: `2h 18m`, `14m`, `42s`.
pub fn duration_hm(seconds: u64) -> String {
    let days = seconds / 86_400;
    let hours = (seconds % 86_400) / 3600;
    let mins = (seconds % 3600) / 60;
    if days > 0 {
        format!("{days}d {hours}h")
    } else if hours > 0 {
        format!("{hours}h {mins:02}m")
    } else if mins > 0 {
        format!("{mins}m")
    } else {
        format!("{seconds}s")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rfc3339_parses_zulu_and_offsets() {
        assert_eq!(parse_rfc3339("1970-01-01T00:00:00Z"), Some(0));
        assert_eq!(parse_rfc3339("2023-11-14T22:13:20Z"), Some(1_700_000_000));
        assert_eq!(
            parse_rfc3339("2023-11-14T22:13:20.123Z"),
            Some(1_700_000_000)
        );
        assert_eq!(
            parse_rfc3339("2023-11-15T06:13:20+08:00"),
            Some(1_700_000_000)
        );
        assert_eq!(
            parse_rfc3339("2023-11-14T20:13:20-02:00"),
            Some(1_700_000_000)
        );
        assert_eq!(parse_rfc3339("not a date"), None);
    }

    #[test]
    fn durations_read_naturally() {
        assert_eq!(duration_hm(2 * 3600 + 18 * 60), "2h 18m");
        assert_eq!(duration_hm(14 * 60), "14m");
        assert_eq!(duration_hm(42), "42s");
    }

    #[test]
    fn dates_render_in_utc() {
        assert_eq!(iso_utc(0), "1970-01-01T00:00:00Z");
        assert_eq!(iso_utc(1_700_000_000), "2023-11-14T22:13:20Z");
    }

    #[test]
    fn ages_are_compact() {
        assert_eq!(age_short(42), "42s");
        assert_eq!(age_short(14 * 60), "14m");
        assert_eq!(age_short(26 * 3600), "1d");
        assert_eq!(heartbeat_label(94), "94s ago");
        assert_eq!(
            uptime_label(12 * 86_400 + 4 * 3600 + 37 * 60),
            "12d 04h 37m"
        );
    }

    #[test]
    fn byte_and_rate_labels() {
        assert_eq!(gib_label(12 * 1_073_741_824), "12 GiB");
        assert_eq!(mib_label(380 * 1_048_576), "380 MiB");
        assert_eq!(rate_label(1_888_744), "1.8 MiB/s");
    }
}
