//! Minimal plain-HTTP client for loopback probes and the local Docker socket.
//! Everything stays local; HTTPS and remote collectors are intentionally absent.

use serde_json::Value;
use std::io::{Read, Write};
use std::net::{TcpStream, ToSocketAddrs};
use std::os::unix::net::UnixStream;
use std::time::Duration;

#[derive(Clone, Debug)]
pub struct HttpResponse {
    pub status: u16,
    pub headers: Vec<(String, String)>,
    pub body: Vec<u8>,
}

impl HttpResponse {
    pub fn text(&self) -> String {
        String::from_utf8_lossy(&self.body).into_owned()
    }

    pub fn json(&self) -> Result<Value, String> {
        serde_json::from_slice(&self.body)
            .map_err(|e| format!("invalid JSON (HTTP {}): {e}", self.status))
    }
}

fn permission_hint(err: &std::io::Error) -> String {
    if err.kind() == std::io::ErrorKind::PermissionDenied {
        "permission denied (check group membership or socket permissions)".into()
    } else {
        err.to_string()
    }
}

fn parse_url(url: &str) -> Result<(String, u16, String), String> {
    let rest = url
        .strip_prefix("http://")
        .ok_or_else(|| format!("unsupported URL '{url}' (plain http:// loopback only)"))?;
    let (authority, path) = match rest.find('/') {
        Some(i) => (&rest[..i], rest[i..].to_string()),
        None => (rest, "/".to_string()),
    };
    let (host, port) = if authority.starts_with('[') {
        let end = authority
            .find(']')
            .ok_or_else(|| format!("bad IPv6 authority in '{url}'"))?;
        let host = authority[..=end].to_string();
        let tail = &authority[end + 1..];
        let port = if let Some(p) = tail.strip_prefix(':') {
            p.parse::<u16>()
                .map_err(|_| format!("bad port in '{url}'"))?
        } else {
            80
        };
        (host, port)
    } else if let Some((h, p)) = authority.rsplit_once(':') {
        (
            h.to_string(),
            p.parse::<u16>()
                .map_err(|_| format!("bad port in '{url}'"))?,
        )
    } else {
        (authority.to_string(), 80)
    };
    if host.is_empty() {
        return Err(format!("missing host in '{url}'"));
    }
    Ok((host, port, path))
}

pub fn get_tcp(
    url: &str,
    headers: &[(&str, &str)],
    timeout: Duration,
) -> Result<HttpResponse, String> {
    let (host, port, path) = parse_url(url)?;
    let addr_string = format!("{host}:{port}");
    let addr = addr_string
        .to_socket_addrs()
        .map_err(|e| format!("resolve {addr_string}: {e}"))?
        .next()
        .ok_or_else(|| format!("no address for {addr_string}"))?;
    let mut stream = TcpStream::connect_timeout(&addr, timeout)
        .map_err(|e| format!("connect {addr_string}: {}", permission_hint(&e)))?;
    let _ = stream.set_read_timeout(Some(timeout));
    let _ = stream.set_write_timeout(Some(timeout));
    let mut req = format!("GET {path} HTTP/1.1\r\nHost: {host}:{port}\r\nConnection: close\r\nAccept: application/json\r\nUser-Agent: watchtower/0.1\r\n");
    for (k, v) in headers {
        if v.contains(['\r', '\n']) || k.contains(['\r', '\n']) {
            return Err("invalid newline in HTTP header".into());
        }
        req.push_str(&format!("{k}: {v}\r\n"));
    }
    req.push_str("\r\n");
    stream
        .write_all(req.as_bytes())
        .map_err(|e| format!("HTTP write failed: {e}"))?;
    let mut raw = Vec::new();
    stream
        .read_to_end(&mut raw)
        .map_err(|e| format!("HTTP read failed: {e}"))?;
    parse_response(&raw)
}

fn unix_exchange(
    socket: &str,
    method: &str,
    target: &str,
    headers: &[(&str, &str)],
    body: Option<&[u8]>,
    timeout: Duration,
) -> Result<HttpResponse, String> {
    if !socket.starts_with('/') {
        return Err("Docker socket must be an absolute path".into());
    }
    if target.contains(['\r', '\n']) || target.contains(' ') {
        return Err("invalid HTTP target".into());
    }
    let mut stream = UnixStream::connect(socket)
        .map_err(|e| format!("connect {socket}: {}", permission_hint(&e)))?;
    let _ = stream.set_read_timeout(Some(timeout));
    let _ = stream.set_write_timeout(Some(timeout));
    let mut req = format!("{method} {target} HTTP/1.1\r\nHost: localhost\r\nConnection: close\r\nAccept: application/json\r\nUser-Agent: watchtower/0.1\r\n");
    for (k, v) in headers {
        if v.contains(['\r', '\n']) || k.contains(['\r', '\n']) {
            return Err("invalid newline in HTTP header".into());
        }
        req.push_str(&format!("{k}: {v}\r\n"));
    }
    if let Some(b) = body {
        req.push_str(&format!(
            "Content-Type: application/json\r\nContent-Length: {}\r\n",
            b.len()
        ));
    }
    req.push_str("\r\n");
    stream
        .write_all(req.as_bytes())
        .map_err(|e| format!("Docker request write failed: {e}"))?;
    if let Some(b) = body {
        stream
            .write_all(b)
            .map_err(|e| format!("Docker request body write failed: {e}"))?;
    }
    let mut raw = Vec::new();
    stream
        .read_to_end(&mut raw)
        .map_err(|e| format!("Docker response read failed: {e}"))?;
    parse_response(&raw)
}

pub fn docker_request(
    socket: &str,
    method: &str,
    target: &str,
    body: Option<&[u8]>,
    timeout: Duration,
) -> Result<HttpResponse, String> {
    unix_exchange(socket, method, target, &[], body, timeout)
}

pub fn post_generic(
    url: &str,
    headers: &[(&str, &str)],
    body: &[u8],
    timeout: Duration,
) -> Result<HttpResponse, String> {
    let (host, port, path) = parse_url(url)?;
    let addr = format!("{host}:{port}")
        .to_socket_addrs()
        .map_err(|e| format!("resolve {host}:{port}: {e}"))?
        .next()
        .ok_or_else(|| format!("no address for {host}:{port}"))?;
    let mut stream = TcpStream::connect_timeout(&addr, timeout)
        .map_err(|e| format!("connect {host}:{port}: {e}"))?;
    let _ = stream.set_read_timeout(Some(timeout));
    let _ = stream.set_write_timeout(Some(timeout));
    let mut req = format!("POST {path} HTTP/1.1\r\nHost: {host}:{port}\r\nConnection: close\r\nAccept: application/json\r\nUser-Agent: watchtower/0.1\r\n");
    for (k, v) in headers {
        if v.contains(['\r', '\n']) || k.contains(['\r', '\n']) {
            return Err("invalid newline in HTTP header".into());
        }
        req.push_str(&format!("{k}: {v}\r\n"));
    }
    req.push_str(&format!("Content-Length: {}\r\n\r\n", body.len()));
    stream
        .write_all(req.as_bytes())
        .map_err(|e| e.to_string())?;
    stream.write_all(body).map_err(|e| e.to_string())?;
    let mut raw = Vec::new();
    stream.read_to_end(&mut raw).map_err(|e| e.to_string())?;
    parse_response(&raw)
}

fn find_header_end(raw: &[u8]) -> Option<usize> {
    raw.windows(4).position(|w| w == b"\r\n\r\n")
}

fn parse_response(raw: &[u8]) -> Result<HttpResponse, String> {
    let header_end =
        find_header_end(raw).ok_or_else(|| "truncated HTTP response (no headers)".to_string())?;
    let head = String::from_utf8_lossy(&raw[..header_end]);
    let mut lines = head.split("\r\n");
    let status_line = lines.next().unwrap_or("");
    let mut parts = status_line.split_whitespace();
    let _http = parts.next().unwrap_or("");
    let status = parts
        .next()
        .and_then(|s| s.parse::<u16>().ok())
        .ok_or_else(|| format!("bad HTTP status line: {status_line}"))?;
    let mut headers = Vec::new();
    let mut chunked = false;
    let mut content_length: Option<usize> = None;
    for line in lines {
        if let Some((k, v)) = line.split_once(':') {
            let k = k.trim().to_ascii_lowercase();
            let v = v.trim();
            if k == "transfer-encoding" && v.to_ascii_lowercase().contains("chunked") {
                chunked = true;
            }
            if k == "content-length" {
                content_length = v.parse::<usize>().ok();
            }
            headers.push((k, v.to_string()));
        }
    }
    let raw_body = &raw[header_end + 4..];
    let body = if chunked {
        decode_chunked(raw_body)?
    } else if let Some(len) = content_length {
        raw_body[..raw_body.len().min(len)].to_vec()
    } else {
        raw_body.to_vec()
    };
    Ok(HttpResponse {
        status,
        headers,
        body,
    })
}

fn decode_chunked(mut data: &[u8]) -> Result<Vec<u8>, String> {
    let mut out = Vec::new();
    loop {
        let Some(pos) = data.windows(2).position(|w| w == b"\r\n") else {
            return Err("truncated chunked response".into());
        };
        let line = String::from_utf8_lossy(&data[..pos]);
        let size_text = line.split(';').next().unwrap_or("").trim();
        let size = usize::from_str_radix(size_text, 16)
            .map_err(|_| format!("bad chunk size '{size_text}'"))?;
        data = &data[pos + 2..];
        if size == 0 {
            break;
        }
        if data.len() < size + 2 {
            return Err("truncated chunk body".into());
        }
        out.extend_from_slice(&data[..size]);
        data = &data[size + 2..];
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write;
    use std::net::TcpListener;
    use std::os::unix::net::UnixListener;
    use std::thread;

    fn serve_tcp(response: &'static [u8]) -> String {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();
        thread::spawn(move || {
            if let Ok((mut s, _)) = listener.accept() {
                let mut buf = [0u8; 2048];
                let _ = s.read(&mut buf);
                let _ = s.write_all(response);
            }
        });
        format!("http://127.0.0.1:{}/test", addr.port())
    }

    #[test]
    fn tcp_get_parses_json_and_headers() {
        let url = serve_tcp(b"HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: 11\r\n\r\n{\"ok\":true}");
        let resp = get_tcp(&url, &[("X-Test", "1")], Duration::from_secs(2)).unwrap();
        assert_eq!(resp.status, 200);
        assert_eq!(resp.json().unwrap()["ok"], true);
    }

    #[test]
    fn non_2xx_and_connection_refused_are_observable() {
        let url = serve_tcp(b"HTTP/1.1 503 Nope\r\nContent-Length: 0\r\n\r\n");
        let resp = get_tcp(&url, &[], Duration::from_secs(2)).unwrap();
        assert_eq!(resp.status, 503);
        // A closed loopback port should refuse quickly.
        let dead = TcpListener::bind("127.0.0.1:0").unwrap();
        let port = dead.local_addr().unwrap().port();
        drop(dead);
        let err = get_tcp(
            &format!("http://127.0.0.1:{port}/"),
            &[],
            Duration::from_millis(250),
        )
        .unwrap_err();
        assert!(err.contains("connect"), "unexpected error: {err}");
    }

    #[test]
    fn chunked_responses_decode() {
        let raw = b"HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\n\r\n5\r\nhello\r\n6\r\n world\r\n0\r\n\r\n";
        let resp = parse_response(raw).unwrap();
        assert_eq!(resp.text(), "hello world");
    }

    #[test]
    fn unix_socket_exchange_roundtrip() {
        let dir = std::env::temp_dir().join(format!("watchtower-http-test-{}", std::process::id()));
        let _ = std::fs::create_dir_all(&dir);
        let path = dir.join("d.sock");
        let _ = std::fs::remove_file(&path);
        let listener = UnixListener::bind(&path).unwrap();
        let path_s = path.to_string_lossy().to_string();
        thread::spawn(move || {
            if let Ok((mut s, _)) = listener.accept() {
                let mut buf = [0u8; 2048];
                let _ = s.read(&mut buf);
                let _ = s.write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 2\r\n\r\n[]");
            }
        });
        let resp = docker_request(
            &path_s,
            "GET",
            "/v1.45/containers/json?all=1",
            None,
            Duration::from_secs(2),
        )
        .unwrap();
        assert_eq!(resp.status, 200);
        assert_eq!(resp.text(), "[]");
        let _ = std::fs::remove_dir_all(&dir);
    }
}
