//! Read-only local HTTP API for `watchtower serve`.
//!
//! Loopback only. GET endpoints only. No endpoint mutates host state, changes
//! config, or triggers a service action; the action audit log is exposed
//! read-only. A background thread refreshes the snapshot on the configured
//! cadence.

use crate::collector::Collector;
use crate::config::Config;
use crate::report::{self, Report};
use crate::util::now_unix;
use crate::VERSION;
use std::io::{Read, Write};
use std::net::{SocketAddr, TcpListener, TcpStream};
use std::sync::{Arc, RwLock};
use std::thread;
use std::time::Duration;

fn resolve_bind(raw: &str) -> Result<SocketAddr, String> {
    let trimmed = raw.trim();
    let candidate = if let Some(rest) = trimmed.strip_prefix("localhost:") {
        format!("127.0.0.1:{rest}")
    } else if let Some(rest) = trimmed.strip_prefix("[::1]:") {
        format!("[::1]:{rest}")
    } else {
        trimmed.to_string()
    };
    let addr: SocketAddr = candidate.parse().map_err(|_| {
        format!("invalid bind address '{raw}' (expected IP:port, e.g. 127.0.0.1:8787)")
    })?;
    if !addr.ip().is_loopback() {
        return Err(format!(
            "refusing to bind {addr}: `watchtower serve` is loopback-only and never exposes a network listener"
        ));
    }
    Ok(addr)
}

fn finish_report(collector: &mut Collector, cfg: &Config, now: u64) -> Report {
    let snap = collector.collect(now);
    report::build_report(&snap, cfg, now)
}

fn status_text(code: u16) -> &'static str {
    match code {
        200 => "OK",
        400 => "Bad Request",
        404 => "Not Found",
        405 => "Method Not Allowed",
        500 => "Internal Server Error",
        _ => "Error",
    }
}

fn respond(stream: &mut TcpStream, code: u16, body: &str) {
    let mut head = format!(
        "HTTP/1.1 {code} {}\r\nContent-Type: application/json; charset=utf-8\r\nContent-Length: {}\r\nCache-Control: no-store\r\nConnection: close\r\nX-Content-Type-Options: nosniff\r\n",
        status_text(code),
        body.len()
    );
    if code == 405 {
        head.push_str("Allow: GET\r\n");
    }
    head.push_str("\r\n");
    let _ = stream.write_all(head.as_bytes());
    let _ = stream.write_all(body.as_bytes());
    let _ = stream.flush();
}

fn json_error(message: &str) -> String {
    serde_json::json!({ "error": message }).to_string()
}

fn parse_limit(query: &str) -> usize {
    query
        .split('&')
        .filter_map(|pair| pair.split_once('='))
        .find(|(k, _)| *k == "limit")
        .and_then(|(_, v)| v.parse::<usize>().ok())
        .unwrap_or(50)
        .clamp(1, 500)
}

/// Route one request. Returns (status code, JSON body).
pub fn route(method: &str, target: &str, state: &Report, cfg: &Config) -> (u16, String) {
    if method != "GET" {
        return (405, json_error("read-only API: only GET is allowed"));
    }
    let (path, query) = target.split_once('?').unwrap_or((target, ""));
    match path {
        "/" => (
            200,
            serde_json::json!({
                "service": "watchtower",
                "version": VERSION,
                "read_only": true,
                "endpoints": ["/healthz", "/api/snapshot", "/api/health", "/api/report", "/api/audit?limit=N"],
            })
            .to_string(),
        ),
        "/healthz" => (
            200,
            serde_json::json!({
                "status": "ok",
                "service": "watchtower",
                "version": VERSION,
                "read_only": true,
                "generated_at_unix": state.generated_at_unix,
            })
            .to_string(),
        ),
        "/api/snapshot" => (200, serde_json::to_string(&state.snapshot).unwrap_or_else(|e| json_error(&e.to_string()))),
        "/api/health" => (200, serde_json::to_string(&state.health).unwrap_or_else(|e| json_error(&e.to_string()))),
        "/api/report" => (200, serde_json::to_string(state).unwrap_or_else(|e| json_error(&e.to_string()))),
        "/api/audit" => {
            let limit = parse_limit(query);
            match report::audit_response(cfg, limit) {
                Ok(resp) => (200, serde_json::to_string(&resp).unwrap_or_else(|e| json_error(&e.to_string()))),
                Err(e) => (500, json_error(&e)),
            }
        }
        _ => (404, json_error("not found")),
    }
}

fn handle_client(mut stream: TcpStream, state: Arc<RwLock<Report>>, cfg: Config) {
    let _ = stream.set_read_timeout(Some(Duration::from_secs(2)));
    let _ = stream.set_write_timeout(Some(Duration::from_secs(2)));
    let mut buf = [0u8; 8192];
    let mut filled = 0usize;
    loop {
        match stream.read(&mut buf[filled..]) {
            Ok(0) => break,
            Ok(n) => {
                filled += n;
                if buf[..filled].windows(4).any(|w| w == b"\r\n\r\n") || filled == buf.len() {
                    break;
                }
            }
            Err(_) => break,
        }
    }
    if filled == 0 {
        return;
    }
    let text = String::from_utf8_lossy(&buf[..filled]);
    let Some(line) = text.lines().next() else {
        respond(&mut stream, 400, &json_error("malformed request"));
        return;
    };
    let mut parts = line.split_whitespace();
    let method = parts.next().unwrap_or("");
    let target = parts.next().unwrap_or("");
    let version = parts.next().unwrap_or("");
    if !version.starts_with("HTTP/1.") {
        respond(&mut stream, 400, &json_error("malformed request line"));
        return;
    }
    let guard = match state.read() {
        Ok(g) => g,
        Err(_) => {
            respond(&mut stream, 500, &json_error("state lock poisoned"));
            return;
        }
    };
    let (code, body) = route(method, target, &guard, &cfg);
    drop(guard);
    respond(&mut stream, code, &body);
}

/// Start the read-only API. Blocks until the process is interrupted.
pub fn serve(
    mut collector: Collector,
    cfg: Config,
    bind_override: Option<&str>,
) -> Result<(), String> {
    let bind_raw = bind_override.unwrap_or(&cfg.api_bind);
    let addr = resolve_bind(bind_raw)?;
    let listener = TcpListener::bind(addr).map_err(|e| format!("cannot bind {addr}: {e}"))?;
    let local = listener.local_addr().map_err(|e| e.to_string())?;

    let initial = finish_report(&mut collector, &cfg, now_unix());
    let state = Arc::new(RwLock::new(initial));

    // Background refresh loop: collectors never run on the request threads.
    {
        let state = Arc::clone(&state);
        let cfg = cfg.clone();
        let cadence = cfg.refresh_secs.max(1);
        thread::spawn(move || loop {
            thread::sleep(Duration::from_secs(cadence));
            let now = now_unix();
            let report = finish_report(&mut collector, &cfg, now);
            if let Ok(mut guard) = state.write() {
                *guard = report;
            }
        });
    }

    println!(
        "watchtower {VERSION} read-only API listening on http://{local} (loopback only). Press Ctrl-C to stop."
    );
    let _ = std::io::stdout().flush();
    for incoming in listener.incoming() {
        match incoming {
            Ok(stream) => {
                let state = Arc::clone(&state);
                let cfg = cfg.clone();
                thread::spawn(move || handle_client(stream, state, cfg));
            }
            Err(e) => eprintln!("watchtower: accept failed: {e}"),
        }
    }
    Ok(())
}
