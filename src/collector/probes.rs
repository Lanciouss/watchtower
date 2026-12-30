//! Local application probes: HTTP liveness, Ollama, n8n, ngrok and backup age.
//! Every collector returns explicit unavailable facts with a reason instead of
//! inventing zeros.

use crate::config::CollectorsConfig;
use crate::http::{get_tcp, HttpResponse};
use crate::logic::{backup_age_hours, ngrok_verdict, ollama_verdict};
use crate::model::*;
use crate::util::parse_rfc3339;
use serde_json::Value;
use std::collections::HashMap;
use std::time::{Duration, Instant};

const API_TIMEOUT: Duration = Duration::from_millis(1800);

pub fn probe_http(url: &str, timeout: Duration) -> Result<HttpResponse, String> {
    get_tcp(url, &[], timeout)
}

/// Ollama collector with a small in-memory first-seen table so "loaded 2h 18m"
/// reflects how long the model has been resident while Watchtower is watching.
pub fn collect_ollama(
    cfg: &CollectorsConfig,
    gpu_vram_total: Option<u64>,
    loaded_since: &mut HashMap<String, u64>,
    now: u64,
) -> OllamaFacts {
    if !cfg.ollama_enabled {
        return OllamaFacts {
            enabled: false,
            available: false,
            reason: Some("Ollama monitoring disabled in config".into()),
            ..Default::default()
        };
    }
    let base = cfg.ollama_url.trim_end_matches('/');
    let mut facts = OllamaFacts {
        enabled: true,
        ..Default::default()
    };
    let started = Instant::now();
    let ps = match get_tcp(&format!("{base}/api/ps"), &[], API_TIMEOUT) {
        Ok(r) if r.status == 200 => r,
        Ok(r) => {
            facts.reason = Some(format!("Ollama /api/ps returned HTTP {}", r.status));
            return facts;
        }
        Err(e) => {
            facts.reason = Some(e);
            return facts;
        }
    };
    let version_started = Instant::now();
    match get_tcp(&format!("{base}/api/version"), &[], API_TIMEOUT) {
        Ok(r) if r.status == 200 => {
            facts.response_ms = Some(version_started.elapsed().as_millis() as u64);
        }
        Ok(r) => {
            facts.reason = Some(format!("Ollama /api/version returned HTTP {}", r.status));
            return facts;
        }
        Err(e) => {
            facts.reason = Some(e);
            return facts;
        }
    }
    let _ = started;
    let body = match ps.json() {
        Ok(v) => v,
        Err(e) => {
            facts.reason = Some(e);
            return facts;
        }
    };
    let mut models = Vec::new();
    let mut vram_used: u64 = 0;
    let mut any_vram = false;
    let mut seen = Vec::new();
    if let Some(list) = body.get("models").and_then(Value::as_array) {
        for m in list {
            let name = m
                .get("name")
                .or_else(|| m.get("model"))
                .and_then(Value::as_str)
                .unwrap_or("unnamed")
                .to_string();
            let size = m.get("size").and_then(Value::as_u64).unwrap_or(0);
            let size_vram = m.get("size_vram").and_then(Value::as_u64).unwrap_or(0);
            if size_vram > 0 {
                any_vram = true;
                vram_used = vram_used.saturating_add(size_vram);
            }
            let first_seen = *loaded_since.entry(name.clone()).or_insert(now);
            seen.push(name.clone());
            models.push(OllamaModel {
                name,
                size_bytes: size,
                size_vram_bytes: size_vram,
                loaded_since_unix: Some(first_seen),
            });
        }
    }
    loaded_since.retain(|k, _| seen.contains(k));
    facts.models = models;
    if any_vram {
        facts.vram_used_bytes = Some(vram_used);
        facts.vram_total_bytes = cfg
            .ollama_vram_total_gb
            .map(|gb| (gb * 1_073_741_824.0) as u64)
            .or(gpu_vram_total)
            .or(Some(vram_used)); // avoid claiming a percentage without a real total
        if facts.vram_total_bytes == Some(vram_used)
            && cfg.ollama_vram_total_gb.is_none()
            && gpu_vram_total.is_none()
        {
            // A self-referential total would always read 100%; leave the total
            // unknown so the verdict does not fabricate VRAM pressure.
            facts.vram_total_bytes = None;
        }
    }
    facts.available = true;
    facts
}

/// Count-list helper for tests.
pub fn ollama_verdict_label(f: &OllamaFacts, t: &crate::config::Thresholds, stale: bool) -> String {
    ollama_verdict(f, t, stale).label
}

pub fn collect_n8n(cfg: &CollectorsConfig, now: u64) -> N8nFacts {
    collect_n8n_with_key(
        cfg,
        std::env::var(&cfg.n8n_api_key_env).ok().as_deref(),
        now,
    )
}

pub fn collect_n8n_with_key(cfg: &CollectorsConfig, api_key: Option<&str>, now: u64) -> N8nFacts {
    if !cfg.n8n_enabled {
        return N8nFacts {
            enabled: false,
            available: false,
            reason: Some("n8n monitoring disabled in config".into()),
            window_hours: cfg.n8n_window_hours,
            stuck_after_mins: cfg.n8n_stuck_after_mins,
            ..Default::default()
        };
    }
    let mut facts = N8nFacts {
        enabled: true,
        window_hours: cfg.n8n_window_hours.max(1),
        stuck_after_mins: cfg.n8n_stuck_after_mins.max(1),
        ..Default::default()
    };
    let Some(key) = api_key.map(str::trim).filter(|k| !k.is_empty()) else {
        facts.reason = Some(format!(
            "read-only API key not set (export {})",
            cfg.n8n_api_key_env
        ));
        return facts;
    };
    let base = cfg.n8n_url.trim_end_matches('/');
    let window_secs = facts.window_hours as u64 * 3600;
    let window_start = now.saturating_sub(window_secs);
    let stuck_secs = facts.stuck_after_mins as u64 * 60;
    let mut cursor: Option<String> = None;
    let mut executions: Vec<Value> = Vec::new();
    for _page in 0..5 {
        let mut path = format!("{base}/api/v1/executions?limit=100&includeData=false");
        if let Some(c) = &cursor {
            path.push_str("&cursor=");
            path.push_str(&percent_encode(c));
        }
        let resp = match get_tcp(&path, &[("X-N8N-API-KEY", key)], API_TIMEOUT) {
            Ok(r) => r,
            Err(e) => {
                facts.reason = Some(e);
                return facts;
            }
        };
        if resp.status == 401 || resp.status == 403 {
            facts.reason = Some(format!(
                "n8n API rejected the read-only key (HTTP {})",
                resp.status
            ));
            return facts;
        }
        if resp.status != 200 {
            facts.reason = Some(format!("n8n API returned HTTP {}", resp.status));
            return facts;
        }
        let body = match resp.json() {
            Ok(v) => v,
            Err(e) => {
                facts.reason = Some(e);
                return facts;
            }
        };
        let mut reached_old = false;
        if let Some(items) = body.get("data").and_then(Value::as_array) {
            for item in items {
                let started = execution_time(item);
                if let Some(ts) = started {
                    if ts < window_start {
                        reached_old = true;
                    }
                }
                executions.push(item.clone());
            }
        }
        let next = body
            .get("nextCursor")
            .and_then(Value::as_str)
            .filter(|s| !s.is_empty())
            .map(str::to_string);
        match next {
            Some(n) if n != cursor.clone().unwrap_or_default() && !reached_old => cursor = Some(n),
            _ => break,
        }
    }

    let mut last_success: Option<(u64, Option<String>)> = None;
    for item in &executions {
        let status = item
            .get("status")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_ascii_lowercase();
        let started = execution_time(item);
        let in_window = started.map(|s| s >= window_start).unwrap_or(false);
        if matches!(status.as_str(), "error" | "crashed" | "failed") {
            if in_window {
                facts.failed += 1;
            }
        } else if matches!(status.as_str(), "running" | "waiting" | "new") {
            if let Some(s) = started {
                if now.saturating_sub(s) >= stuck_secs {
                    facts.stuck += 1;
                }
            }
        } else if status == "success" {
            if let Some(s) = started {
                if last_success
                    .as_ref()
                    .map(|(best, _)| s > *best)
                    .unwrap_or(true)
                {
                    let wf = item.get("workflowId").map(|v| {
                        v.as_str()
                            .map(str::to_string)
                            .unwrap_or_else(|| v.to_string())
                    });
                    last_success = Some((s, wf));
                }
            }
        }
    }
    if let Some((ts, wf_id)) = last_success {
        facts.last_success_unix = Some(ts);
        facts.workflow = wf_id
            .as_deref()
            .and_then(|id| fetch_workflow_name(base, key, id))
            .or(wf_id);
    }
    facts.available = true;
    facts
}

fn execution_time(item: &Value) -> Option<u64> {
    let raw = item
        .get("stoppedAt")
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())
        .or_else(|| item.get("startedAt").and_then(Value::as_str))?;
    parse_rfc3339(raw)
}

fn fetch_workflow_name(base: &str, key: &str, id: &str) -> Option<String> {
    if id.is_empty()
        || !id
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_'))
    {
        return None;
    }
    let resp = get_tcp(
        &format!("{base}/api/v1/workflows/{id}"),
        &[("X-N8N-API-KEY", key)],
        API_TIMEOUT,
    )
    .ok()?;
    if resp.status != 200 {
        return None;
    }
    resp.json().ok()?.get("name")?.as_str().map(str::to_string)
}

fn percent_encode(input: &str) -> String {
    let mut out = String::new();
    for b in input.bytes() {
        if b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.' | b'~') {
            out.push(b as char);
        } else {
            out.push_str(&format!("%{b:02X}"));
        }
    }
    out
}

pub fn collect_ngrok(cfg: &CollectorsConfig) -> NgrokFacts {
    if !cfg.ngrok_enabled {
        return NgrokFacts {
            enabled: false,
            available: false,
            reason: Some("ngrok monitoring disabled in config".into()),
            ..Default::default()
        };
    }
    let base = cfg.ngrok_url.trim_end_matches('/');
    let mut facts = NgrokFacts {
        enabled: true,
        ..Default::default()
    };
    let tunnels = match get_tcp(&format!("{base}/api/tunnels"), &[], API_TIMEOUT) {
        Ok(r) if r.status == 200 => r,
        Ok(r) => {
            facts.reason = Some(format!("ngrok admin API returned HTTP {}", r.status));
            return facts;
        }
        Err(e) => {
            facts.reason = Some(e);
            return facts;
        }
    };
    let tunnels_json = match tunnels.json() {
        Ok(v) => v,
        Err(e) => {
            facts.reason = Some(e);
            return facts;
        }
    };
    facts.tunnels = tunnels_json
        .get("tunnels")
        .and_then(Value::as_array)
        .map(|a| a.len() as u32)
        .unwrap_or(0);

    // Request history is in-memory and capped by the agent. Count the most
    // recent window we can read, and say so rather than claiming a total.
    match get_tcp(
        &format!("{base}/api/requests/http?limit=500"),
        &[],
        API_TIMEOUT,
    ) {
        Ok(r) if r.status == 200 => {
            if let Ok(body) = r.json() {
                let list = body
                    .get("requests")
                    .and_then(Value::as_array)
                    .or_else(|| body.as_array());
                if let Some(list) = list {
                    let total = list.len() as u64;
                    let mut errors = 0u64;
                    for item in list {
                        let code = item
                            .pointer("/response/status_code")
                            .and_then(Value::as_i64)
                            .or_else(|| item.get("status_code").and_then(Value::as_i64));
                        match code {
                            Some(c) if !(100..500).contains(&c) => errors += 1,
                            None => errors += 1,
                            _ => {}
                        }
                    }
                    facts.requests = Some(total);
                    facts.errors = Some(errors);
                    facts.note = Some(if total == 0 {
                        "no requests in the recent inspection window".into()
                    } else {
                        format!("of the last {total} requests in memory")
                    });
                }
            }
        }
        Ok(_) | Err(_) => {
            facts.note = Some("request history unavailable; tunnel count only".into());
        }
    }
    facts.available = true;
    facts
}

pub fn collect_backup(cfg: &CollectorsConfig) -> BackupFacts {
    let Some(raw) = cfg.backup_path.as_deref().filter(|s| !s.trim().is_empty()) else {
        return BackupFacts {
            configured: false,
            available: false,
            path: None,
            last_success_unix: None,
            error: None,
        };
    };
    let path = crate::config::expand_tilde(raw);
    match std::fs::metadata(&path) {
        Ok(meta) => {
            let mtime = meta
                .modified()
                .ok()
                .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
                .map(|d| d.as_secs());
            BackupFacts {
                configured: true,
                available: mtime.is_some(),
                path: Some(path.display().to_string()),
                last_success_unix: mtime,
                error: if mtime.is_some() {
                    None
                } else {
                    Some("file modification time unavailable".into())
                },
            }
        }
        Err(e) => BackupFacts {
            configured: true,
            available: false,
            path: Some(path.display().to_string()),
            last_success_unix: None,
            error: Some(format!("{}: {e}", path.display())),
        },
    }
}

/// Human summary of the backup age, reusing the evaluator's thresholds so the
/// report and the TUI agree.
pub fn backup_age_label(backup: &BackupFacts, now: u64) -> String {
    match backup_age_hours(backup, now) {
        Some(h) if h >= 1.0 => format!("{}h ago", h.round() as u64),
        Some(h) => format!("{}m ago", (h * 60.0).round() as u64),
        None => "unavailable".into(),
    }
}

/// Small wrapper so the module compiles on hosts without any of these tools.
pub fn ngrok_label(f: &NgrokFacts, t: &crate::config::Thresholds, stale: bool) -> String {
    ngrok_verdict(f, t, stale).label
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::collector::http_probe;
    use std::io::{Read, Write};
    use std::net::TcpListener;
    use std::thread;

    fn serve_once(status: u16, body: &'static str) -> String {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        thread::spawn(move || {
            if let Ok((mut s, _)) = listener.accept() {
                let mut buf = [0u8; 4096];
                let _ = s.read(&mut buf);
                let resp = format!(
                    "HTTP/1.1 {status} OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                    body.len()
                );
                let _ = s.write_all(resp.as_bytes());
            }
        });
        format!("http://127.0.0.1:{port}")
    }

    #[test]
    fn n8n_missing_key_is_explicit_and_not_available() {
        let cfg = CollectorsConfig {
            n8n_enabled: true,
            ollama_enabled: true,
            ngrok_enabled: true,
            n8n_url: "http://127.0.0.1:1".into(),
            ..Default::default()
        };
        let f = collect_n8n_with_key(&cfg, None, 1_000);
        assert!(f.enabled);
        assert!(!f.available);
        assert!(f.reason.unwrap().contains("API key"));
    }

    #[test]
    fn n8n_parses_executions_into_failed_stuck_and_last_success() {
        let now = 1_700_000_000u64;
        let body = r#"{"data":[
            {"id":"1","status":"error","startedAt":"2023-11-14T21:50:00Z","stoppedAt":"2023-11-14T21:51:00Z","workflowId":"wf1"},
            {"id":"2","status":"running","startedAt":"2023-11-14T21:00:00Z","stoppedAt":null,"workflowId":"wf1"},
            {"id":"3","status":"success","startedAt":"2023-11-14T21:40:00Z","stoppedAt":"2023-11-14T21:41:00Z","workflowId":"wf1"},
            {"id":"4","status":"error","startedAt":"2023-11-10T10:00:00Z","stoppedAt":"2023-11-10T10:01:00Z","workflowId":"wf1"}
        ],"nextCursor":null}"#;
        let base = serve_once(200, body);
        let cfg = CollectorsConfig {
            n8n_enabled: true,
            ollama_enabled: true,
            ngrok_enabled: true,
            n8n_url: base,
            n8n_window_hours: 24,
            n8n_stuck_after_mins: 30,
            ..Default::default()
        };
        let f = collect_n8n_with_key(&cfg, Some("secret"), now);
        assert!(f.available, "reason: {:?}", f.reason);
        assert_eq!(f.failed, 1, "old error outside 24h window must not count");
        assert_eq!(f.stuck, 1);
        // Last success stopped at 21:41 UTC; `now` is 22:13:20 UTC.
        assert_eq!(f.last_success_unix, Some(now - (32 * 60 + 20)));
    }

    #[test]
    fn ollama_parses_models_and_rejects_self_referential_total() {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        thread::spawn(move || {
            for _ in 0..2 {
                if let Ok((mut s, _)) = listener.accept() {
                    let mut buf = [0u8; 4096];
                    let n = s.read(&mut buf).unwrap_or(0);
                    let req = String::from_utf8_lossy(&buf[..n]);
                    let body = if req.starts_with("GET /api/ps") {
                        r#"{"models":[{"name":"m1","size":100,"size_vram":80}]}"#
                    } else {
                        r#"{"version":"0.1"}"#
                    };
                    let resp = format!(
                        "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                        body.len()
                    );
                    let _ = s.write_all(resp.as_bytes());
                }
            }
        });
        let cfg = CollectorsConfig {
            n8n_enabled: true,
            ollama_enabled: true,
            ngrok_enabled: true,
            ollama_url: format!("http://127.0.0.1:{port}"),
            ..Default::default()
        };
        let mut seen = HashMap::new();
        let f = collect_ollama(&cfg, None, &mut seen, 1000);
        assert!(f.available, "reason: {:?}", f.reason);
        assert_eq!(f.models.len(), 1);
        assert_eq!(f.vram_used_bytes, Some(80));
        assert_eq!(f.vram_total_bytes, None);
        assert_eq!(f.vram_pct(), None);
        // Second observation keeps the first-seen timestamp.
        let _ = collect_ollama(&cfg, None, &mut seen, 2000);
        assert_eq!(seen.get("m1"), Some(&1000));
    }

    #[test]
    fn ngrok_counts_errors_and_tunnels() {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        thread::spawn(move || {
            for _ in 0..2 {
                if let Ok((mut s, _)) = listener.accept() {
                    let mut buf = [0u8; 4096];
                    let n = s.read(&mut buf).unwrap_or(0);
                    let req = String::from_utf8_lossy(&buf[..n]);
                    let body = if req.starts_with("GET /api/tunnels") {
                        r#"{"tunnels":[{"name":"a","public_url":"https://x.ngrok.app"}]}"#
                    } else {
                        r#"{"requests":[{"response":{"status_code":200}},{"response":{"status_code":502}},{"response":{"status_code":503}},{"response":{}}]}"#
                    };
                    let resp = format!(
                        "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                        body.len()
                    );
                    let _ = s.write_all(resp.as_bytes());
                }
            }
        });
        let cfg = CollectorsConfig {
            n8n_enabled: true,
            ollama_enabled: true,
            ngrok_enabled: true,
            ngrok_url: format!("http://127.0.0.1:{port}"),
            ..Default::default()
        };
        let f = collect_ngrok(&cfg);
        assert!(f.available, "reason: {:?}", f.reason);
        assert_eq!(f.tunnels, 1);
        assert_eq!(f.requests, Some(4));
        assert_eq!(f.errors, Some(3));
        assert_eq!(f.error_rate_pct(), Some(75.0));
    }

    #[test]
    fn backup_reports_missing_path_explicitly() {
        let cfg = CollectorsConfig {
            backup_path: Some("/tmp/watchtower-no-such-backup-file".into()),
            ..Default::default()
        };
        let f = collect_backup(&cfg);
        assert!(f.configured);
        assert!(!f.available);
        assert!(f.error.is_some());
        let unset = collect_backup(&CollectorsConfig::default());
        assert!(!unset.configured);
    }

    #[test]
    fn http_probe_records_status_and_latency() {
        let base = serve_once(204, "");
        let probe = http_probe(&format!("{base}/healthz"), Duration::from_millis(800));
        assert_eq!(probe.status_code, Some(204));
        assert!(probe.ok());
        assert!(probe.latency_ms.is_some());
        assert!(probe.error.is_none());
    }
}
