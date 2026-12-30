//! Read-only host security and maintenance facts.
//!
//! Every group runs independently with a hard timeout and degrades to an
//! explicit `available = false` plus a reason. No command mutates host state.
//! journalctl, ss, who, systemctl, smartctl and apt are invoked directly with
//! fixed argument vectors; no shell is involved.

use crate::collector::command::{require_success, run};
use crate::config::Config;
use crate::model::*;
use std::collections::BTreeMap;
use std::fs;
use std::path::Path;
use std::time::Duration;

const CMD_TIMEOUT: Duration = Duration::from_millis(2500);
const SMART_TIMEOUT: Duration = Duration::from_millis(4000);

pub fn collect_security(_cfg: &Config) -> SecurityFacts {
    std::thread::scope(|scope| {
        let ssh = scope.spawn(collect_ssh);
        let sessions = scope.spawn(collect_sessions);
        let ufw = scope.spawn(collect_ufw);
        let ports = scope.spawn(collect_ports);
        let units = scope.spawn(collect_failed_units);
        let logs = scope.spawn(collect_error_logs);
        let smart = scope.spawn(collect_smart);
        let updates = scope.spawn(collect_updates);
        let reboot = scope.spawn(collect_reboot);

        let ssh = ssh.join().unwrap_or_default();
        let sessions = sessions.join().unwrap_or_default();
        let ufw = ufw.join().unwrap_or_default();
        let ports = ports.join().unwrap_or_default();
        let units = units.join().unwrap_or_default();
        let logs = logs.join().unwrap_or_default();
        let smart = smart.join().unwrap_or_default();
        let updates = updates.join().unwrap_or_default();
        let (reboot_required_available, reboot_required, reboot_error) =
            reboot
                .join()
                .unwrap_or((false, false, Some("reboot check panicked".into())));

        let ssh_available = ssh.available; // keep field grouping below readable
        SecurityFacts {
            ssh_available,
            ssh_error: ssh.error,
            ssh_failed_24h: ssh.failed_24h,
            ssh_failed_7d: ssh.failed_7d,
            ssh_last_ip: sessions.last_remote.clone(),

            sessions_available: sessions.available,
            sessions_error: sessions.error,
            sessions: sessions.rows,

            ufw_available: ufw.available,
            ufw_error: ufw.error,
            ufw_blocks_24h: ufw.blocks_24h,

            ports_available: ports.available,
            ports_error: ports.error,
            ports: ports.rows,

            failed_units_available: units.available,
            failed_units_error: units.error,
            failed_units: units.units,

            error_logs_available: logs.available,
            error_logs_error: logs.error,
            error_logs_24h: logs.count_24h,
            error_logs_7d_avg: logs.avg_7d,

            smart_available: smart.available,
            smart_error: smart.error,
            smart_devices: smart.devices,

            updates_available: updates.available,
            updates_error: updates.error,
            updates_pending: updates.pending,

            reboot_required_available,
            reboot_required,
            reboot_error,
        }
    })
}

#[derive(Default)]
struct SshResult {
    available: bool,
    error: Option<String>,
    failed_24h: Option<u32>,
    failed_7d: Option<u32>,
}

fn collect_ssh() -> SshResult {
    let day = match journal_messages(&["-u", "ssh", "-u", "sshd", "--since", "24 hours ago"]) {
        Ok(s) => s,
        Err(e) => {
            return SshResult {
                available: false,
                error: Some(e),
                ..Default::default()
            }
        }
    };
    let week = journal_messages(&["-u", "ssh", "-u", "sshd", "--since", "7 days ago"]);
    let failed_24h = count_ssh_failures(&day);
    let failed_7d = match week {
        Ok(w) => Some(count_ssh_failures(&w)),
        Err(_) => None,
    };
    SshResult {
        available: true,
        error: None,
        failed_24h: Some(failed_24h),
        failed_7d,
    }
}

pub fn count_ssh_failures(text: &str) -> u32 {
    text.lines()
        .filter(|line| {
            line.contains("Failed password")
                || line.contains("Failed publickey")
                || line.contains("Failed keyboard-interactive")
                || line.contains("authentication failure")
        })
        .count() as u32
}

fn journal_messages(args: &[&str]) -> Result<String, String> {
    let mut full: Vec<&str> = vec!["--no-pager", "-o", "cat"];
    full.extend_from_slice(args);
    let out = run("journalctl", &full, CMD_TIMEOUT)?;
    if !out.success {
        let err = out.first_error();
        return Err(short_reason(&err));
    }
    let combined = format!("{}\n{}", out.stdout, out.stderr).to_ascii_lowercase();
    if combined.contains("insufficient permissions")
        || combined.contains("not seeing messages from other users")
    {
        return Err(
            "permission denied reading the system journal (add the user to systemd-journal)".into(),
        );
    }
    Ok(out.stdout)
}

fn short_reason(s: &str) -> String {
    let first = s.lines().next().unwrap_or(s).trim();
    first.chars().take(140).collect()
}

#[derive(Default)]
struct SessionsResult {
    available: bool,
    error: Option<String>,
    rows: Vec<SessionFacts>,
    last_remote: Option<String>,
}

fn collect_sessions() -> SessionsResult {
    let output = match run("who", &[], CMD_TIMEOUT) {
        Ok(o) if o.success => o.stdout,
        Ok(o) => {
            return SessionsResult {
                available: false,
                error: Some(short_reason(&o.first_error())),
                ..Default::default()
            }
        }
        Err(e) => {
            return SessionsResult {
                available: false,
                error: Some(e),
                ..Default::default()
            }
        }
    };
    let rows = parse_who(&output);
    let last_remote = rows
        .iter()
        .filter_map(|r| r.remote.clone())
        .find(|r| !r.is_empty());
    SessionsResult {
        available: true,
        error: None,
        rows,
        last_remote,
    }
}

pub fn parse_who(text: &str) -> Vec<SessionFacts> {
    let mut rows = Vec::new();
    for line in text.lines() {
        let cols: Vec<&str> = line.split_whitespace().collect();
        if cols.len() < 4 {
            continue;
        }
        let user = cols[0];
        if user == "LOGIN" || user.starts_with('#') {
            continue;
        }
        let terminal = cols[1].to_string();
        // `who` format depends on locale: `LC_ALL=C` prints `Mon DD HH:MM`,
        // while other locales may print `YYYY-MM-DD HH:MM`. Find the clock
        // token itself instead of assuming a fixed column.
        let since = cols
            .iter()
            .skip(2)
            .find(|c| {
                let b = c.as_bytes();
                b.len() >= 5
                    && b[0].is_ascii_digit()
                    && b[1].is_ascii_digit()
                    && b[2] == b':'
                    && b[3].is_ascii_digit()
                    && b[4].is_ascii_digit()
            })
            .map(|c| c[..5].to_string())
            .unwrap_or_else(|| cols.get(3).copied().unwrap_or("").to_string());
        let remote = cols
            .iter()
            .skip(2)
            .find(|c| c.starts_with('(') && c.ends_with(')'))
            .map(|c| c.trim_matches(['(', ')']).to_string())
            .filter(|s| !s.is_empty());
        rows.push(SessionFacts {
            user: user.to_string(),
            terminal,
            remote,
            since,
            is_new: false,
        });
    }
    rows
}

#[derive(Default)]
struct UfwResult {
    available: bool,
    error: Option<String>,
    blocks_24h: Option<u32>,
}

fn collect_ufw() -> UfwResult {
    if !which_on_path("ufw") {
        return UfwResult {
            available: false,
            error: Some("ufw is not installed on this host".into()),
            blocks_24h: None,
        };
    }
    let messages = match journal_messages(&["-k", "--since", "24 hours ago"]) {
        Ok(m) => m,
        Err(e) => {
            return UfwResult {
                available: false,
                error: Some(e),
                blocks_24h: None,
            }
        }
    };
    UfwResult {
        available: true,
        error: None,
        blocks_24h: Some(count_ufw_blocks(&messages)),
    }
}

pub fn count_ufw_blocks(text: &str) -> u32 {
    text.lines().filter(|l| l.contains("[UFW BLOCK]")).count() as u32
}

pub fn which_on_path(program: &str) -> bool {
    std::env::var_os("PATH")
        .map(|paths| {
            std::env::split_paths(&paths).any(|dir| {
                let p = dir.join(program);
                p.is_file()
            })
        })
        .unwrap_or(false)
}

#[derive(Default)]
struct PortsResult {
    available: bool,
    error: Option<String>,
    rows: Vec<PortFacts>,
}

fn collect_ports() -> PortsResult {
    let last_error = match run("ss", &["-H", "-tulpn"], CMD_TIMEOUT) {
        Ok(o) if o.success => {
            let rows = parse_ss(&o.stdout);
            if !rows.is_empty() {
                return PortsResult {
                    available: true,
                    error: None,
                    rows,
                };
            }
            Some("ss reported no listening sockets".to_string())
        }
        Ok(o) => Some(short_reason(&o.first_error())),
        Err(e) => Some(e),
    };
    match parse_proc_net_ports() {
        Ok(rows) => PortsResult {
            available: true,
            error: None,
            rows,
        },
        Err(e) => PortsResult {
            available: false,
            error: Some(match last_error {
                Some(first) => format!("{first}; /proc/net fallback: {e}"),
                None => e,
            }),
            rows: Vec::new(),
        },
    }
}

pub fn parse_ss(text: &str) -> Vec<PortFacts> {
    let mut map: BTreeMap<String, PortFacts> = BTreeMap::new();
    for line in text.lines() {
        let cols: Vec<&str> = line.split_whitespace().collect();
        if cols.len() < 5 {
            continue;
        }
        let netid = cols[0].to_ascii_lowercase();
        let protocol = if netid.starts_with("tcp") {
            "tcp"
        } else if netid.starts_with("udp") {
            "udp"
        } else {
            continue;
        };
        let state = cols[1].to_ascii_uppercase();
        if protocol == "tcp" && !state.is_empty() && state != "LISTEN" {
            continue;
        }
        let local = cols[4];
        let Some((bind_raw, port_raw)) = local.rsplit_once(':') else {
            continue;
        };
        let Ok(port) = port_raw.parse::<u16>() else {
            continue;
        };
        let bind = bind_raw.split('%').next().unwrap_or(bind_raw).to_string();
        let process = line
            .split("((\"")
            .nth(1)
            .and_then(|s| s.split('"').next())
            .map(str::to_string);
        let key = format!("{port}/{protocol}");
        let candidate = PortFacts {
            port,
            protocol: protocol.to_string(),
            bind: bind.clone(),
            process,
            is_new: false,
        };
        map.entry(key)
            .and_modify(|existing| {
                if !existing.is_exposed() && candidate.is_exposed() {
                    existing.bind = candidate.bind.clone();
                }
                if existing.process.is_none() {
                    existing.process = candidate.process.clone();
                }
            })
            .or_insert(candidate);
    }
    let mut rows: Vec<PortFacts> = map.into_values().collect();
    rows.sort_by(|a, b| (a.port, &a.protocol).cmp(&(b.port, &b.protocol)));
    rows
}

fn parse_proc_net_ports() -> Result<Vec<PortFacts>, String> {
    let mut map: BTreeMap<String, PortFacts> = BTreeMap::new();
    let mut any_file = false;
    for (file, protocol, is_tcp) in [
        ("/proc/net/tcp", "tcp", true),
        ("/proc/net/tcp6", "tcp", true),
        ("/proc/net/udp", "udp", false),
        ("/proc/net/udp6", "udp", false),
    ] {
        let Ok(text) = fs::read_to_string(file) else {
            continue;
        };
        any_file = true;
        for p in parse_proc_net(&text, protocol, is_tcp) {
            map.entry(p.key()).or_insert(p);
        }
    }
    if !any_file {
        return Err("no /proc/net socket tables were readable".into());
    }
    let mut rows: Vec<PortFacts> = map.into_values().collect();
    rows.sort_by(|a, b| (a.port, &a.protocol).cmp(&(b.port, &b.protocol)));
    Ok(rows)
}

pub fn parse_proc_net(text: &str, protocol: &str, is_tcp: bool) -> Vec<PortFacts> {
    let mut map: BTreeMap<String, PortFacts> = BTreeMap::new();
    for line in text.lines().skip(1) {
        let cols: Vec<&str> = line.split_whitespace().collect();
        if cols.len() < 4 {
            continue;
        }
        let state = cols[3];
        if is_tcp && state != "0A" {
            continue;
        }
        let Some((addr, port_hex)) = cols[1].split_once(':') else {
            continue;
        };
        let Ok(port) = u16::from_str_radix(port_hex, 16) else {
            continue;
        };
        let bind = decode_proc_addr(addr);
        let key = format!("{port}/{protocol}");
        map.entry(key).or_insert(PortFacts {
            port,
            protocol: protocol.to_string(),
            bind,
            process: None,
            is_new: false,
        });
    }
    map.into_values().collect()
}

fn decode_proc_addr(hex: &str) -> String {
    if hex.len() == 8 {
        let bytes: Vec<u8> = (0..4)
            .map(|i| u8::from_str_radix(&hex[i * 2..i * 2 + 2], 16).unwrap_or(0))
            .collect();
        return format!("{}.{}.{}.{}", bytes[3], bytes[2], bytes[1], bytes[0]);
    }
    if hex.len() == 32 {
        let mut out = Vec::new();
        for word in 0..4 {
            let chunk = &hex[word * 8..word * 8 + 8];
            for pair in 0..4 {
                if let Ok(b) = u8::from_str_radix(&chunk[pair * 2..pair * 2 + 2], 16) {
                    out.push(b);
                }
            }
            // Each 32-bit word is stored little-endian on the wire.
            let start = out.len() - 4;
            out[start..].reverse();
        }
        let all_zero = out.iter().all(|b| *b == 0);
        if all_zero {
            return "::".into();
        }
        if out[..15].iter().all(|b| *b == 0) && out[15] == 1 {
            return "::1".into();
        }
        return (0..8)
            .map(|i| format!("{:x}", ((out[i * 2] as u16) << 8) | out[i * 2 + 1] as u16))
            .collect::<Vec<_>>()
            .join(":");
    }
    hex.to_string()
}

#[derive(Default)]
struct UnitsResult {
    available: bool,
    error: Option<String>,
    units: Vec<String>,
}

fn collect_failed_units() -> UnitsResult {
    let out = match run(
        "systemctl",
        &["--failed", "--no-legend", "--plain", "--no-pager"],
        CMD_TIMEOUT,
    ) {
        Ok(o) => o,
        Err(e) => {
            return UnitsResult {
                available: false,
                error: Some(e),
                ..Default::default()
            }
        }
    };
    if !out.success {
        return UnitsResult {
            available: false,
            error: Some(short_reason(&out.first_error())),
            units: Vec::new(),
        };
    }
    UnitsResult {
        available: true,
        error: None,
        units: parse_failed_units(&out.stdout),
    }
}

pub fn parse_failed_units(text: &str) -> Vec<String> {
    text.lines()
        .filter_map(|line| line.split_whitespace().next())
        .filter(|u| {
            u.ends_with(".service")
                || u.ends_with(".socket")
                || u.ends_with(".timer")
                || u.ends_with(".mount")
                || u.ends_with(".target")
        })
        .map(str::to_string)
        .collect()
}

#[derive(Default)]
struct LogsResult {
    available: bool,
    error: Option<String>,
    count_24h: Option<u32>,
    avg_7d: Option<f64>,
}

fn count_journal_errors(since: &str) -> Result<u32, String> {
    let text = journal_messages(&["-p", "err", "--since", since])?;
    Ok(text
        .lines()
        .map(str::trim)
        .filter(|l| !l.is_empty() && !l.starts_with("-- "))
        .count() as u32)
}

fn collect_error_logs() -> LogsResult {
    let count = match count_journal_errors("24 hours ago") {
        Ok(c) => c,
        Err(e) => {
            return LogsResult {
                available: false,
                error: Some(e),
                ..Default::default()
            }
        }
    };
    let avg = count_journal_errors("7 days ago")
        .ok()
        .map(|w| w as f64 / 7.0);
    LogsResult {
        available: true,
        error: None,
        count_24h: Some(count),
        avg_7d: avg,
    }
}

#[derive(Default)]
struct SmartResult {
    available: bool,
    error: Option<String>,
    devices: Vec<SmartDevice>,
}

fn collect_smart() -> SmartResult {
    let scan = match run("smartctl", &["--scan"], SMART_TIMEOUT) {
        Ok(o) if o.success => o.stdout,
        Ok(o) => {
            // smartctl can exit non-zero with a useful scan listing on stderr.
            if o.stdout.trim().is_empty() {
                return SmartResult {
                    available: false,
                    error: Some(short_reason(&o.first_error())),
                    devices: Vec::new(),
                };
            }
            o.stdout
        }
        Err(e) => {
            return SmartResult {
                available: false,
                error: Some(e),
                devices: Vec::new(),
            }
        }
    };
    let devices: Vec<String> = scan
        .lines()
        .filter_map(|l| l.split_whitespace().next())
        .filter(|d| d.starts_with("/dev/"))
        .map(str::to_string)
        .collect();
    let mut out = Vec::new();
    for dev in devices {
        let result = run("smartctl", &["-H", &dev], SMART_TIMEOUT);
        let (passed, note) = match result {
            Ok(o) => parse_smart_health(&o.stdout),
            Err(e) => (None, Some(e)),
        };
        out.push(SmartDevice {
            device: dev,
            passed,
            note,
        });
    }
    SmartResult {
        available: true,
        error: None,
        devices: out,
    }
}

pub fn parse_smart_health(text: &str) -> (Option<bool>, Option<String>) {
    for line in text.lines() {
        let lower = line.to_ascii_lowercase();
        if lower.contains("overall-health self-assessment test result:") {
            if lower.contains("passed") {
                return (Some(true), Some(extract_after_colon(line)));
            }
            if lower.contains("failed") {
                return (Some(false), Some(extract_after_colon(line)));
            }
        }
        if lower.contains("smart health status:") {
            if lower.contains("ok") {
                return (Some(true), Some(extract_after_colon(line)));
            }
            if lower.contains("failed") || lower.contains("critical") {
                return (Some(false), Some(extract_after_colon(line)));
            }
        }
    }
    (None, Some("SMART health line not present".into()))
}

fn extract_after_colon(line: &str) -> String {
    line.split_once(':')
        .map(|(_, v)| v.trim().to_string())
        .unwrap_or_else(|| line.trim().to_string())
}

#[derive(Default)]
struct UpdatesResult {
    available: bool,
    error: Option<String>,
    pending: Option<u32>,
}

fn collect_updates() -> UpdatesResult {
    let out = match run(
        "apt",
        &["list", "--upgradable"],
        Duration::from_millis(3500),
    ) {
        Ok(o) => o,
        Err(e) => {
            return UpdatesResult {
                available: false,
                error: Some(e),
                pending: None,
            }
        }
    };
    if !out.success {
        return UpdatesResult {
            available: false,
            error: Some(short_reason(&out.first_error())),
            pending: None,
        };
    }
    UpdatesResult {
        available: true,
        error: None,
        pending: Some(parse_apt_upgradable(&out.stdout)),
    }
}

pub fn parse_apt_upgradable(text: &str) -> u32 {
    text.lines()
        .filter(|l| l.contains("upgradable from"))
        .count() as u32
}

fn collect_reboot() -> (bool, bool, Option<String>) {
    if let Err(e) = fs::metadata("/run") {
        return (false, false, Some(format!("/run unavailable: {e}")));
    }
    let required = Path::new("/var/run/reboot-required").exists()
        || Path::new("/run/reboot-required").exists();
    (true, required, None)
}

/// Used by `watchtower baseline accept` to reuse the same bounded commands.
#[allow(dead_code)]
pub fn require_ss_text() -> Result<String, String> {
    require_success(run("ss", &["-H", "-tulpn"], CMD_TIMEOUT)?)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn counts_ssh_failures_only_for_failed_auth_lines() {
        let text = "Dec 28 08:00:01 host sshd[1]: Accepted password for seaf from 1.2.3.4\n\
Dec 28 08:00:02 host sshd[1]: Failed password for root from 1.2.3.4 port 22\n\
Dec 28 08:00:03 host sshd[1]: Failed publickey for invalid user admin from 1.2.3.4\n\
Dec 28 08:00:04 host sshd[1]: pam_unix(sshd:auth): authentication failure\n";
        assert_eq!(count_ssh_failures(text), 3);
    }

    #[test]
    fn parses_who_rows_with_local_and_remote_sessions() {
        let text = "seaf     pts/0        2026-12-28 08:12 (203.0.113.24)\n\
seaf     tty1         2026-12-28 08:00\n\
root     pts/2        2026-12-28 12:04 (198.51.100.77)\n\
seaf     sshd         Dec 28 18:12 (172.27.0.2)\n";
        let rows = parse_who(text);
        assert_eq!(rows.len(), 4);
        assert_eq!(rows[0].since, "08:12");
        assert_eq!(rows[0].remote.as_deref(), Some("203.0.113.24"));
        assert_eq!(rows[1].remote, None);
        assert_eq!(rows[2].user, "root");
        assert_eq!(rows[3].since, "18:12");
        assert_eq!(rows[3].remote.as_deref(), Some("172.27.0.2"));
    }

    #[test]
    fn parses_ss_with_process_names_and_dedupes() {
        let text = "tcp   LISTEN 0      4096         0.0.0.0:22        0.0.0.0:*    users:((\"sshd\",pid=123,fd=3))\n\
tcp   LISTEN 0      4096         127.0.0.1:5678    0.0.0.0:*    users:((\"node\",pid=456,fd=20))\n\
udp   UNCONN 0      0            127.0.0.53%lo:53  0.0.0.0:*    users:((\"systemd-resolve\",pid=99,fd=13))\n\
tcp   ESTAB  0      0            10.0.0.2:22        10.0.0.1:5555\n";
        let rows = parse_ss(text);
        let keys: Vec<String> = rows
            .iter()
            .map(|r| format!("{}:{}", r.port, r.protocol))
            .collect();
        assert_eq!(keys, vec!["22:tcp", "53:udp", "5678:tcp"]);
        assert_eq!(rows[0].process.as_deref(), Some("sshd"));
        assert_eq!(rows[1].bind, "127.0.0.53");
        assert!(rows[0].is_exposed());
    }

    #[test]
    fn parses_proc_net_fallback_addresses() {
        let v4 = "  sl  local_address rem_address   st tx_queue rx_queue tr tm->when retrnsmt   uid  timeout inode\n\
   0: 0100007F:1F90 00000000:0000 0A 00000000:00000000 00:00000000 00000000     0        0 12345 1 0\n\
   1: 00000000:0016 00000000:0000 0A 00000000:00000000 00:00000000 00000000     0        0 12345 1 0\n";
        let rows = parse_proc_net(v4, "tcp", true);
        assert_eq!(rows.len(), 2);
        assert_eq!(rows[0].port, 22);
        assert_eq!(rows[0].bind, "0.0.0.0");
        assert_eq!(rows[1].bind, "127.0.0.1");
        assert_eq!(decode_proc_addr("00000000000000000000000001000000"), "::1");
        assert_eq!(decode_proc_addr("00000000000000000000000000000000"), "::");
    }

    #[test]
    fn parses_failed_units_and_updates_and_smart() {
        let units = parse_failed_units("docker.service loaded failed failed Docker\nfoo.timer loaded failed failed Foo\nnot-a-unit text\n");
        assert_eq!(units, vec!["docker.service", "foo.timer"]);
        let apt = "Listing...\ncurl/jammy-updates 7.88.1-10ubuntu1 amd64 [upgradable from: 7.81]\nnginx/jammy 1.18 amd64 [upgradable from: 1.17]\n";
        assert_eq!(parse_apt_upgradable(apt), 2);
        let (passed, _) =
            parse_smart_health("SMART overall-health self-assessment test result: PASSED");
        assert_eq!(passed, Some(true));
        let (failed, _) =
            parse_smart_health("SMART overall-health self-assessment test result: FAILED!");
        assert_eq!(failed, Some(false));
    }

    #[test]
    fn collector_is_bounded_and_never_panics_on_minimal_host() {
        let facts = collect_security(&Config::default());
        // At least the reboot check relies only on the filesystem.
        assert!(facts.reboot_required_available);
        // Any unavailable group must carry a reason.
        if !facts.ssh_available {
            assert!(facts.ssh_error.is_some());
        }
        if !facts.ports_available {
            assert!(facts.ports_error.is_some());
        }
    }
}
