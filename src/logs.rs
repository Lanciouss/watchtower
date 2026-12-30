//! Bounded, read-only Docker log fetching and sanitization.

use crate::collector::docker::get;
use crate::config::Config;
use std::time::Duration;

pub const MAX_LOG_LINES: usize = 200;
pub const MAX_LOG_BYTES: usize = 64 * 1024;
const MAX_LINE_CHARS: usize = 400;

pub fn fetch_container_logs(cfg: &Config, container_id: &str) -> Result<Vec<String>, String> {
    if !cfg.collectors.docker_enabled {
        return Err("Docker monitoring is disabled in config".into());
    }
    let id = container_id.trim();
    if id.is_empty()
        || id.len() > 128
        || !id
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '_' | '-' | '.'))
    {
        return Err("refusing unsafe container id".into());
    }
    let target =
        format!("/containers/{id}/logs?stdout=1&stderr=1&tail={MAX_LOG_LINES}&timestamps=0");
    let resp = get(
        &cfg.collectors.docker_socket,
        &target,
        Duration::from_millis(2500),
    )?;
    if resp.status != 200 {
        let first = resp
            .text()
            .lines()
            .next()
            .unwrap_or("")
            .chars()
            .take(160)
            .collect::<String>();
        return Err(format!("Docker logs HTTP {}: {first}", resp.status));
    }
    let raw = demux_logs(&resp.body);
    Ok(bound_lines(&sanitize_log_text(&raw)))
}

/// Docker multiplexes stdout/stderr into 8-byte framed chunks when TTY is off.
pub fn demux_logs(body: &[u8]) -> Vec<u8> {
    if body.len() >= 8 && body[0] <= 2 && body[1..4] == [0, 0, 0] {
        let mut out = Vec::new();
        let mut i = 0usize;
        let mut framed = true;
        while i < body.len() {
            if i + 8 > body.len() {
                framed = false;
                break;
            }
            if body[i] > 2 || body[i + 1..i + 4] != [0, 0, 0] {
                framed = false;
                break;
            }
            let len =
                u32::from_be_bytes([body[i + 4], body[i + 5], body[i + 6], body[i + 7]]) as usize;
            let start = i + 8;
            let end = start.saturating_add(len);
            if end > body.len() {
                framed = false;
                break;
            }
            out.extend_from_slice(&body[start..end]);
            i = end;
        }
        if framed && !out.is_empty() {
            return out;
        }
    }
    body.to_vec()
}

pub fn sanitize_log_text(bytes: &[u8]) -> String {
    let text = String::from_utf8_lossy(bytes);
    let mut out = String::with_capacity(text.len());
    let mut chars = text.chars().peekable();
    while let Some(c) = chars.next() {
        if c == '\u{1b}' {
            // Skip ANSI CSI / OSC escape sequences.
            if chars.peek() == Some(&'[') {
                chars.next();
                for n in chars.by_ref() {
                    if n.is_ascii_alphabetic() || n == '~' {
                        break;
                    }
                }
            } else if chars.peek() == Some(&']') {
                chars.next();
                for n in chars.by_ref() {
                    if n == '\u{7}' {
                        break;
                    }
                }
            }
            continue;
        }
        match c {
            '\n' | '\t' => out.push(c),
            '\r' => {}
            c if c.is_control() => out.push(' '),
            c => out.push(c),
        }
    }
    out.lines()
        .map(redact_sensitive)
        .collect::<Vec<_>>()
        .join("\n")
}

fn redact_sensitive(line: &str) -> String {
    let lower = line.to_ascii_lowercase();
    let keys = [
        "password=",
        "passwd=",
        "secret=",
        "token=",
        "api_key=",
        "apikey=",
        "authorization:",
    ];
    if keys.iter().any(|k| lower.contains(k)) {
        let mut out = String::new();
        let mut rest = line;
        loop {
            let low = rest.to_ascii_lowercase();
            let found = keys
                .iter()
                .filter_map(|k| low.find(k).map(|i| (i, k.len())))
                .min_by_key(|(i, _)| *i);
            let Some((idx, klen)) = found else {
                out.push_str(rest);
                break;
            };
            let key_end = idx + klen;
            out.push_str(&rest[..key_end]);
            let after = &rest[key_end..];
            let ws = after.find(char::is_whitespace).unwrap_or(after.len());
            if after[..ws].is_empty() {
                out.push_str(" ***");
                rest = &after[ws..];
            } else {
                out.push_str("***");
                rest = &after[ws..];
            }
        }
        if line.to_ascii_lowercase().contains("bearer ") {
            out = redact_bearer(&out);
        }
        out
    } else if lower.contains("bearer ") {
        redact_bearer(line)
    } else {
        line.to_string()
    }
}

fn redact_bearer(line: &str) -> String {
    let lower = line.to_ascii_lowercase();
    if let Some(idx) = lower.find("bearer ") {
        let start = idx + 7;
        let rest = &line[start..];
        let end = rest.find(char::is_whitespace).unwrap_or(rest.len());
        if end > 0 {
            return format!("{}***{}", &line[..start], &rest[end..]);
        }
    }
    line.to_string()
}

pub fn bound_lines(text: &str) -> Vec<String> {
    let mut lines: Vec<String> = Vec::new();
    let mut bytes = 0usize;
    let all: Vec<&str> = text.lines().collect();
    let start = all.len().saturating_sub(MAX_LOG_LINES);
    for line in all[start..].iter() {
        let clipped: String = line.chars().take(MAX_LINE_CHARS).collect();
        let size = clipped.len() + 1;
        if bytes + size > MAX_LOG_BYTES && !lines.is_empty() {
            break;
        }
        bytes += size;
        lines.push(clipped);
    }
    lines
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn demuxes_docker_framed_streams() {
        let mut body = Vec::new();
        for chunk in [b"hello\n".as_slice(), b"world\n".as_slice()] {
            body.push(1);
            body.extend_from_slice(&[0, 0, 0]);
            body.extend_from_slice(&(chunk.len() as u32).to_be_bytes());
            body.extend_from_slice(chunk);
        }
        assert_eq!(demux_logs(&body), b"hello\nworld\n");
        assert_eq!(demux_logs(b"plain text\n"), b"plain text\n");
    }

    #[test]
    fn strips_control_sequences_and_redacts_secrets() {
        let text =
            "\u{1b}[31mERROR\u{1b}[0m password=hunter2 token=abc123\x07\nBearer secret-token ok\n";
        let clean = sanitize_log_text(text.as_bytes());
        assert!(!clean.contains("hunter2"));
        assert!(!clean.contains("abc123"));
        assert!(!clean.contains("secret-token"));
        assert!(clean.contains("***"));
        assert!(!clean.contains('\u{1b}'));
        assert!(!clean.contains('\u{7}'));
        assert!(clean.contains("ERROR"));
    }

    #[test]
    fn logs_are_bounded_by_lines_and_bytes() {
        let text = (0..500)
            .map(|i| format!("line {i}"))
            .collect::<Vec<_>>()
            .join("\n");
        let lines = bound_lines(&text);
        assert_eq!(lines.len(), MAX_LOG_LINES);
        assert_eq!(lines.first().unwrap(), "line 300");
        assert_eq!(lines.last().unwrap(), "line 499");

        let long = format!("{}\nsecond", "x".repeat(1000));
        let lines = bound_lines(&long);
        assert!(lines[0].chars().count() <= MAX_LINE_CHARS);
    }
}
