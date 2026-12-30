//! Safe local service actions: allowlisted services only, explicit operator
//! confirmation (in the TUI), a JSON-lines audit trail written before the
//! action runs, post-action verification, and a mock backend for tests.

use crate::config::{validate_token, Config, ServiceConfig};
use crate::http::docker_request;
use crate::util::iso_utc;
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::fs;
use std::io::Write;
use std::os::unix::fs::OpenOptionsExt;
use std::path::Path;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Mutex;
use std::time::{Duration, Instant};

static ACTION_COUNTER: AtomicU64 = AtomicU64::new(0);

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ActionKind {
    Restart,
    Stop,
    Start,
    ComposeEdit,
}

impl ActionKind {
    pub fn as_str(self) -> &'static str {
        match self {
            ActionKind::Restart => "restart",
            ActionKind::Stop => "stop",
            ActionKind::Start => "start",
            ActionKind::ComposeEdit => "compose-edit",
        }
    }

    pub fn past_tense(self) -> &'static str {
        match self {
            ActionKind::Restart => "restarted",
            ActionKind::Stop => "stopped",
            ActionKind::Start => "started",
            ActionKind::ComposeEdit => "edited compose",
        }
    }

    pub fn endpoint(self) -> &'static str {
        match self {
            ActionKind::Restart => "restart",
            ActionKind::Stop => "stop",
            ActionKind::Start => "start",
            ActionKind::ComposeEdit => "compose-edit",
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct VerifyOutcome {
    /// Docker state, lower-case: running, exited, ...
    pub state: String,
    /// healthy, unhealthy, starting, none, or empty when no healthcheck exists.
    pub health: String,
}

pub trait ActionBackend: Send + Sync {
    fn perform(
        &self,
        socket: &str,
        container: &str,
        action: ActionKind,
        timeout: Duration,
    ) -> Result<(), String>;

    fn verify(
        &self,
        socket: &str,
        container: &str,
        action: ActionKind,
        poll: Duration,
        grace: Duration,
    ) -> Result<VerifyOutcome, String>;
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct AuditRecord {
    pub at_unix: u64,
    pub at_iso: String,
    pub phase: String,
    pub action_id: String,
    pub actor: String,
    pub host: String,
    pub service: String,
    pub container: String,
    pub action: ActionKind,
    /// `pending`, `ok`, `failed`, or `refused`.
    pub result: String,
    pub detail: String,
}

#[derive(Clone, Debug)]
pub struct ActionReceipt {
    pub action_id: String,
    pub service_id: String,
    pub container: String,
    pub action: ActionKind,
    pub ok: bool,
    /// Short inline receipt: `restarted · healthy`, `off · by you`, `failed · ...`.
    pub outcome: String,
    pub detail: String,
    pub at_unix: u64,
}

pub fn actor_name() -> String {
    std::env::var("USER")
        .or_else(|_| std::env::var("LOGNAME"))
        .ok()
        .filter(|s| !s.trim().is_empty())
        .unwrap_or_else(|| "unknown".into())
}

/// True only when both the global action switch and the per-service allowlist
/// permit mutations. This is the single source of truth for the TUI.
pub fn action_allowed(cfg: &Config, service: &ServiceConfig) -> bool {
    cfg.actions.enabled
        && service.allow_actions
        && validate_token("container", &service.container).is_ok()
}

/// Validate without touching any backend. Refusals are returned as messages the
/// TUI can display inline.
pub fn precheck<'a>(cfg: &'a Config, service_id: &str) -> Result<&'a ServiceConfig, String> {
    if !cfg.actions.enabled {
        return Err("service actions are disabled in config ([actions].enabled = false)".into());
    }
    let svc = cfg
        .service(service_id)
        .ok_or_else(|| format!("service '{service_id}' is not in [services]"))?;
    validate_token("service id", &svc.id)?;
    validate_token("container name", &svc.container)?;
    if !svc.allow_actions {
        return Err(format!(
            "'{service_id}' is not allowlisted for actions (set allow_actions = true on its [[services]] entry)"
        ));
    }
    if !cfg.collectors.docker_enabled {
        return Err("Docker collection is disabled; actions need the local Docker socket".into());
    }
    if !cfg.collectors.docker_socket.starts_with('/') {
        return Err("Docker socket must be an absolute local Unix socket path".into());
    }
    Ok(svc)
}

/// Execute a service action. This function never takes a command string or a
/// raw container name from the caller: everything comes from validated config.
pub fn execute_action(
    cfg: &Config,
    service_id: &str,
    action: ActionKind,
    backend: &dyn ActionBackend,
    now: u64,
) -> ActionReceipt {
    if action == ActionKind::ComposeEdit {
        return ActionReceipt {
            action_id: String::new(),
            service_id: service_id.to_string(),
            container: String::new(),
            action,
            ok: false,
            outcome: "blocked · compose edits use the dedicated Compose editor workflow".into(),
            detail: "compose-edit is not a container lifecycle action".into(),
            at_unix: now,
        };
    }
    let svc = match precheck(cfg, service_id) {
        Ok(s) => s,
        Err(reason) => {
            return ActionReceipt {
                action_id: String::new(),
                service_id: service_id.to_string(),
                container: String::new(),
                action,
                ok: false,
                outcome: format!("blocked · {reason}"),
                detail: reason,
                at_unix: now,
            };
        }
    };
    let container = svc.container.clone();
    let counter = ACTION_COUNTER.fetch_add(1, Ordering::Relaxed);
    let action_id = format!("{now}-{}-{}-{counter}", std::process::id(), action.as_str());
    let audit_path = cfg.audit_path();
    let base = AuditRecord {
        at_unix: now,
        at_iso: iso_utc(now),
        phase: "intent".into(),
        action_id: action_id.clone(),
        actor: actor_name(),
        host: crate::collector::hostname(),
        service: svc.id.clone(),
        container: container.clone(),
        action,
        result: "pending".into(),
        detail: format!(
            "requested {action:?} via local Docker socket (not shell)",
            action = action.as_str()
        ),
    };
    if let Err(e) = append_audit(&audit_path, &base) {
        let reason = format!("audit log unavailable; action not attempted: {e}");
        return ActionReceipt {
            action_id,
            service_id: svc.id.clone(),
            container,
            action,
            ok: false,
            outcome: "blocked · audit log unavailable".into(),
            detail: reason,
            at_unix: now,
        };
    }

    let timeout = Duration::from_secs(cfg.actions.timeout_secs.max(1));
    let poll = Duration::from_millis(cfg.actions.verify_poll_ms.max(1));
    let grace = Duration::from_millis(cfg.actions.health_grace_ms);

    let mut result = base.clone();
    let outcome: Result<(String, VerifyOutcome), String> = (|| {
        backend.perform(&cfg.collectors.docker_socket, &container, action, timeout)?;
        let verified = backend.verify(
            &cfg.collectors.docker_socket,
            &container,
            action,
            poll,
            grace,
        )?;
        let receipt = receipt_text(action, &verified);
        Ok((receipt, verified))
    })();

    let (ok, outcome_text, detail) = match &outcome {
        Ok((receipt, v)) => (
            true,
            receipt.clone(),
            format!("verified state={} health={}", v.state, v.health),
        ),
        Err(e) => (false, format!("failed · {}", clip(e)), e.clone()),
    };
    result.phase = "result".into();
    result.result = if ok { "ok".into() } else { "failed".into() };
    result.detail = detail.clone();
    let audit_note = match append_audit(&audit_path, &result) {
        Ok(()) => String::new(),
        Err(e) => format!(" (warning: result audit append failed: {e})"),
    };
    ActionReceipt {
        action_id,
        service_id: svc.id.clone(),
        container,
        action,
        ok,
        outcome: outcome_text,
        detail: format!("{detail}{audit_note}"),
        at_unix: now,
    }
}

fn receipt_text(action: ActionKind, v: &VerifyOutcome) -> String {
    let health = v.health.to_ascii_lowercase();
    let state = v.state.to_ascii_lowercase();
    match action {
        ActionKind::Stop => "off · by you".into(),
        ActionKind::Restart => {
            if health == "healthy" {
                "restarted · healthy".into()
            } else if health == "unhealthy" {
                "restarted · unhealthy".into()
            } else if health == "starting" {
                "restarted · starting".into()
            } else {
                format!("restarted · {state}")
            }
        }
        ActionKind::Start => {
            if health == "healthy" {
                "started · healthy".into()
            } else if health == "unhealthy" {
                "started · unhealthy".into()
            } else if health == "starting" {
                "started · starting".into()
            } else {
                format!("started · {state}")
            }
        }
        ActionKind::ComposeEdit => "saved · compose file updated".into(),
    }
}

fn clip(s: &str) -> String {
    let clean = s.lines().next().unwrap_or(s).trim();
    let mut out: String = clean.chars().take(120).collect();
    if clean.chars().count() > 120 {
        out.push('…');
    }
    out
}

/// Append one JSON line. The file is created with mode 0600 and an exclusive
/// `flock` serializes concurrent writers (TUI and CLI).
pub fn append_audit(path: &Path, record: &AuditRecord) -> Result<(), String> {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent).map_err(|e| format!("create {}: {e}", parent.display()))?;
    }
    let line = serde_json::to_string(record).map_err(|e| e.to_string())?;
    let mut file = fs::OpenOptions::new()
        .create(true)
        .append(true)
        .mode(0o600)
        .open(path)
        .map_err(|e| format!("open {}: {e}", path.display()))?;
    use std::os::unix::io::AsRawFd;
    let fd = file.as_raw_fd();
    let locked = unsafe { libc::flock(fd, libc::LOCK_EX) } == 0;
    let write_result = file
        .write_all(format!("{line}\n").as_bytes())
        .and_then(|_| file.flush());
    let _ = fs::set_permissions(path, std::os::unix::fs::PermissionsExt::from_mode(0o600));
    if locked {
        let _ = unsafe { libc::flock(fd, libc::LOCK_UN) };
    }
    write_result.map_err(|e| format!("write {}: {e}", path.display()))
}

/// Read the last `limit` audit records, tolerating malformed trailing lines.
pub fn read_audit(path: &Path, limit: usize) -> Result<Vec<AuditRecord>, String> {
    if !path.exists() {
        return Ok(Vec::new());
    }
    let text = fs::read_to_string(path).map_err(|e| format!("read {}: {e}", path.display()))?;
    let mut all: Vec<AuditRecord> = Vec::new();
    for line in text.lines().filter(|l| !l.trim().is_empty()) {
        if let Ok(rec) = serde_json::from_str::<AuditRecord>(line) {
            all.push(rec);
        }
    }
    if all.len() > limit {
        all.drain(..all.len() - limit);
    }
    Ok(all)
}

/// One display line per record for the TUI audit overlay and `watchtower audit`.
pub fn format_audit_record(rec: &AuditRecord) -> String {
    let time = rec.at_iso.get(11..19).unwrap_or("--:--:--");
    let phase = if rec.phase == "intent" {
        "intent"
    } else {
        "result"
    };
    format!(
        "{time} UTC  {phase:<6}  {:<7}  {:<10}  {:<6}  {}  (by {}, {})",
        rec.action.as_str(),
        rec.service,
        rec.result,
        rec.detail,
        rec.actor,
        rec.action_id
    )
}

pub fn audit_tail_lines(path: &Path, limit: usize) -> Result<Vec<String>, String> {
    Ok(read_audit(path, limit)?
        .iter()
        .map(format_audit_record)
        .collect())
}

// ---------------------------------------------------------------------------
// Docker Engine backend (local Unix socket only)
// ---------------------------------------------------------------------------

pub struct DockerBackend;

impl ActionBackend for DockerBackend {
    fn perform(
        &self,
        socket: &str,
        container: &str,
        action: ActionKind,
        timeout: Duration,
    ) -> Result<(), String> {
        if action == ActionKind::ComposeEdit {
            return Err("compose-edit is not a Docker container action".into());
        }
        if validate_token("container", container).is_err() {
            return Err("refusing unsafe container name".into());
        }
        let target = format!("/v1.45/containers/{container}/{}", action.endpoint());
        let resp = docker_request(socket, "POST", &target, None, timeout)?;
        match resp.status {
            204 | 304 | 200 => Ok(()),
            404 => Err(format!("Docker has no container named '{container}'")),
            409 => Err(format!(
                "Docker refused {} for '{container}': {}",
                action.as_str(),
                clip(&resp.text())
            )),
            code => Err(format!(
                "Docker API returned HTTP {code}: {}",
                clip(&resp.text())
            )),
        }
    }

    fn verify(
        &self,
        socket: &str,
        container: &str,
        action: ActionKind,
        poll: Duration,
        grace: Duration,
    ) -> Result<VerifyOutcome, String> {
        let deadline = Instant::now() + grace.max(Duration::from_millis(500));
        let mut last = VerifyOutcome {
            state: "unknown".into(),
            health: String::new(),
        };
        let mut last_err = String::from("no inspect response");
        loop {
            match inspect_container_state(socket, container) {
                Ok(outcome) => {
                    let state_ok = match action {
                        ActionKind::Stop => {
                            !matches!(outcome.state.as_str(), "running" | "restarting")
                        }
                        ActionKind::Restart | ActionKind::Start => outcome.state == "running",
                        ActionKind::ComposeEdit => true,
                    };
                    let health_settled = outcome.health != "starting";
                    if state_ok && (health_settled || Instant::now() >= deadline) {
                        return Ok(outcome);
                    }
                    last = outcome;
                }
                Err(e) => last_err = e,
            }
            if Instant::now() >= deadline {
                return Err(if last.state == "unknown" {
                    format!(
                        "could not verify '{container}' after {}: {last_err}",
                        action.as_str()
                    )
                } else {
                    format!(
                        "verification timed out after {}: state={} health={}",
                        action.as_str(),
                        last.state,
                        if last.health.is_empty() {
                            "none"
                        } else {
                            &last.health
                        }
                    )
                });
            }
            std::thread::sleep(poll);
        }
    }
}

fn inspect_container_state(socket: &str, container: &str) -> Result<VerifyOutcome, String> {
    let resp = docker_request(
        socket,
        "GET",
        &format!("/v1.45/containers/{container}/json"),
        None,
        Duration::from_millis(1500),
    )?;
    if resp.status != 200 {
        return Err(format!("inspect HTTP {}", resp.status));
    }
    let json = resp.json()?;
    let state = json
        .pointer("/State/Status")
        .and_then(|v| v.as_str())
        .unwrap_or("unknown")
        .to_ascii_lowercase();
    let health = json
        .pointer("/State/Health/Status")
        .and_then(|v| v.as_str())
        .unwrap_or("")
        .to_ascii_lowercase();
    Ok(VerifyOutcome { state, health })
}

// ---------------------------------------------------------------------------
// Mock backend used by tests. Never reachable from the CLI.
// ---------------------------------------------------------------------------

#[derive(Clone, Debug)]
struct MockContainer {
    state: String,
    health: String,
    /// Health reported by the next verify after a Start/Restart. Defaults to healthy.
    start_health: String,
}

#[derive(Default)]
struct MockInner {
    containers: HashMap<String, MockContainer>,
    calls: Vec<(String, ActionKind)>,
    fail_perform: Option<String>,
    fail_verify: Option<String>,
    perform_delay_ms: u64,
}

pub struct MockBackend {
    inner: Mutex<MockInner>,
}

impl MockBackend {
    pub fn new() -> Self {
        let mut containers = HashMap::new();
        for (name, state, health) in [
            ("n8n", "running", "healthy"),
            ("ollama", "running", "healthy"),
            ("odoo", "exited", "none"),
        ] {
            containers.insert(
                name.to_string(),
                MockContainer {
                    state: state.into(),
                    health: health.into(),
                    start_health: "healthy".into(),
                },
            );
        }
        Self {
            inner: Mutex::new(MockInner {
                containers,
                ..Default::default()
            }),
        }
    }

    pub fn with_start_health(self, container: &str, health: &str) -> Self {
        {
            let mut inner = self.inner.lock().unwrap();
            inner
                .containers
                .entry(container.to_string())
                .or_insert(MockContainer {
                    state: "exited".into(),
                    health: "none".into(),
                    start_health: health.into(),
                })
                .start_health = health.to_string();
        }
        self
    }

    pub fn failing_perform() -> Self {
        let mock = Self::new();
        mock.inner.lock().unwrap().fail_perform = Some("simulated Docker failure".into());
        mock
    }

    pub fn failing_verify() -> Self {
        let mock = Self::new();
        mock.inner.lock().unwrap().fail_verify = Some("simulated verify timeout".into());
        mock
    }

    pub fn add_container(&self, name: &str, state: &str, health: &str) {
        self.inner.lock().unwrap().containers.insert(
            name.to_string(),
            MockContainer {
                state: state.into(),
                health: health.into(),
                start_health: "healthy".into(),
            },
        );
    }

    pub fn state_of(&self, container: &str) -> Option<(String, String)> {
        self.inner
            .lock()
            .unwrap()
            .containers
            .get(container)
            .map(|c| (c.state.clone(), c.health.clone()))
    }

    pub fn calls(&self) -> Vec<(String, ActionKind)> {
        self.inner.lock().unwrap().calls.clone()
    }
}

impl Default for MockBackend {
    fn default() -> Self {
        Self::new()
    }
}

impl ActionBackend for MockBackend {
    fn perform(
        &self,
        _socket: &str,
        container: &str,
        action: ActionKind,
        _timeout: Duration,
    ) -> Result<(), String> {
        let mut inner = self.inner.lock().unwrap();
        let delay = inner.perform_delay_ms;
        if delay > 0 {
            drop(inner);
            std::thread::sleep(Duration::from_millis(delay));
            inner = self.inner.lock().unwrap();
        }
        if let Some(e) = &inner.fail_perform {
            return Err(e.clone());
        }
        inner.calls.push((container.to_string(), action));
        match inner.containers.get_mut(container) {
            Some(c) => {
                match action {
                    ActionKind::Restart | ActionKind::Start => {
                        c.state = "running".into();
                        c.health = c.start_health.clone();
                    }
                    ActionKind::Stop => {
                        c.state = "exited".into();
                        c.health = "none".into();
                    }
                    ActionKind::ComposeEdit => {
                        return Err("compose-edit is not a mock container action".into());
                    }
                }
                Ok(())
            }
            None => Err(format!("no such mock container '{container}'")),
        }
    }

    fn verify(
        &self,
        _socket: &str,
        container: &str,
        _action: ActionKind,
        _poll: Duration,
        _grace: Duration,
    ) -> Result<VerifyOutcome, String> {
        let inner = self.inner.lock().unwrap();
        if let Some(e) = &inner.fail_verify {
            return Err(e.clone());
        }
        let c = inner
            .containers
            .get(container)
            .ok_or_else(|| format!("no such mock container '{container}'"))?;
        Ok(VerifyOutcome {
            state: c.state.clone(),
            health: c.health.clone(),
        })
    }
}

/// Only loaded inventory names, never patterns, templates or command options.
pub fn unit_actions(unit: &crate::model::SystemdUnit) -> &'static [ActionKind] {
    let name = &unit.unit;
    if !name.ends_with(".service")
        || name.len() <= 8
        || name.starts_with('-')
        || name.ends_with("@.service")
        || unit.enabled.starts_with("masked")
        || !name
            .bytes()
            .all(|c| c.is_ascii_alphanumeric() || b"._-@:".contains(&c))
    {
        return &[];
    }
    match unit.state.as_str() {
        "active" => &[ActionKind::Restart, ActionKind::Stop],
        "inactive" | "failed" | "unknown" | "dead" => &[ActionKind::Start],
        _ => &[],
    }
}

fn unit_state(name: &str) -> Result<String, String> {
    use crate::collector::command::{require_success, run};
    let out = run(
        "/usr/bin/systemctl",
        &["show", "--property=ActiveState", "--value", "--", name],
        Duration::from_secs(4),
    )?;
    Ok(require_success(out)?.trim().to_owned())
}

pub fn execute_unit(
    cfg: &Config,
    unit: &crate::model::SystemdUnit,
    action: ActionKind,
    now: u64,
) -> Result<String, String> {
    execute_unit_with(cfg, unit, action, now, unit_state, |name, action| {
        println!("Watchtower   {}   {}", action.as_str(), name);
        let status = std::process::Command::new("/usr/bin/sudo")
            .args([
                "-k",
                "--",
                "/usr/bin/systemctl",
                "--no-pager",
                action.as_str(),
                "--",
                name,
            ])
            .status()
            .map_err(|e| e.to_string())?;
        if !status.success() {
            return Err(format!("sudo or systemctl failed ({status})"));
        }
        Ok(())
    })
}

fn execute_unit_with(
    cfg: &Config,
    unit: &crate::model::SystemdUnit,
    action: ActionKind,
    now: u64,
    mut state_of: impl FnMut(&str) -> Result<String, String>,
    perform: impl FnOnce(&str, ActionKind) -> Result<(), String>,
) -> Result<String, String> {
    if !cfg.actions.enabled || !cfg.actions.systemd_enabled || !unit_actions(unit).contains(&action)
    {
        return Err("Service action unavailable".into());
    }
    let name = &unit.unit;
    let path = cfg.audit_path();
    let mut record = AuditRecord {
        at_unix: now,
        at_iso: iso_utc(now),
        phase: "intent".into(),
        action_id: format!(
            "{now}-{}-unit-{}",
            std::process::id(),
            ACTION_COUNTER.fetch_add(1, Ordering::Relaxed)
        ),
        actor: actor_name(),
        host: crate::collector::hostname(),
        service: name.clone(),
        container: String::new(),
        action,
        result: "pending".into(),
        detail: "Interactive systemctl request".into(),
    };
    append_audit(&path, &record)?;
    let result = (|| -> Result<String, String> {
        let state = state_of(name)?;
        let mut current = unit.clone();
        current.state = state;
        if !unit_actions(&current).contains(&action) {
            return Err("State changed. Refresh and retry".into());
        }
        perform(name, action)?;
        let state = state_of(name)?;
        let expected = if action == ActionKind::Stop {
            "inactive"
        } else {
            "active"
        };
        if state != expected {
            return Err(format!("Expected {expected}, observed {state}"));
        }
        Ok(format!("{} ({state})", action.past_tense()))
    })();
    record.phase = "result".into();
    record.result = if result.is_ok() { "ok" } else { "failed" }.into();
    record.detail = match &result {
        Ok(t) | Err(t) => t.clone(),
    };
    append_audit(&path, &record).map_err(|_| format!("{} / result audit failed", record.detail))?;
    result
}
#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn unit_controls_verify_and_audit_all_three_operations() {
        let dir = temp_dir("units");
        let mut cfg = test_cfg(&dir);
        cfg.actions.systemd_enabled = true;
        for (action, before, after) in [
            (ActionKind::Start, "inactive", "active"),
            (ActionKind::Restart, "active", "active"),
            (ActionKind::Stop, "active", "inactive"),
        ] {
            let unit = crate::model::SystemdUnit {
                unit: "example.service".into(),
                state: before.into(),
                ..Default::default()
            };
            let mut readings = [before, after].into_iter();
            let done = execute_unit_with(
                &cfg,
                &unit,
                action,
                123,
                |_| Ok(readings.next().unwrap().into()),
                |name, op| {
                    assert_eq!(name, "example.service");
                    assert_eq!(op, action);
                    assert_eq!(read_audit(&cfg.audit_path(), 1).unwrap()[0].phase, "intent");
                    Ok(())
                },
            );
            assert!(done.is_ok());
            assert_eq!(read_audit(&cfg.audit_path(), 1).unwrap()[0].result, "ok");
        }
        assert_eq!(read_audit(&cfg.audit_path(), 10).unwrap().len(), 6);
    }

    #[test]
    fn unit_controls_refuse_patterns_disabled_and_changed_state() {
        let mut cfg = test_cfg(&temp_dir("unit-refusal"));
        let mut unit = crate::model::SystemdUnit {
            unit: "example.service".into(),
            state: "active".into(),
            ..Default::default()
        };
        assert!(execute_unit(&cfg, &unit, ActionKind::Stop, 123).is_err());
        cfg.actions.systemd_enabled = true;
        assert!(execute_unit_with(
            &cfg,
            &unit,
            ActionKind::Stop,
            123,
            |_| Ok("inactive".into()),
            |_, _| panic!("changed state")
        )
        .is_err());
        for invalid in [
            "*.service",
            "--all.service",
            "example@.service",
            "bad/name.service",
            "ssh.socket",
        ] {
            unit.unit = invalid.into();
            assert!(unit_actions(&unit).is_empty());
        }
    }

    fn test_cfg(dir: &Path) -> Config {
        let mut cfg = Config {
            services: crate::config::default_services(),
            ..Config::default()
        };
        cfg.actions.enabled = true;
        cfg.actions.audit_log = Some(dir.join("audit.log").display().to_string());
        cfg.collectors.baseline_path = Some(dir.join("baseline.json").display().to_string());
        // Test uses the mock backend, never the real socket.
        cfg
    }

    fn temp_dir(tag: &str) -> std::path::PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "watchtower-actions-{tag}-{}-{}",
            std::process::id(),
            ACTION_COUNTER.fetch_add(1, Ordering::Relaxed)
        ));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    fn modes(path: &Path) -> u32 {
        use std::os::unix::fs::PermissionsExt;
        fs::metadata(path).unwrap().permissions().mode() & 0o777
    }

    #[test]
    fn disabled_actions_are_refused_without_calls_or_audit() {
        let dir = temp_dir("disabled");
        let mut cfg = test_cfg(&dir);
        cfg.actions.enabled = false;
        let mock = MockBackend::new();
        let receipt = execute_action(&cfg, "n8n", ActionKind::Restart, &mock, 1_800_000_000);
        assert!(!receipt.ok);
        assert!(receipt.outcome.starts_with("blocked"));
        assert!(mock.calls().is_empty());
        assert!(!dir.join("audit.log").exists());
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn non_allowlisted_and_unknown_services_are_refused() {
        let dir = temp_dir("allowlist");
        let mut cfg = test_cfg(&dir);
        // portainer exists in defaults with allow_actions = false.
        let mock = MockBackend::new();
        let r1 = execute_action(&cfg, "portainer", ActionKind::Restart, &mock, 100);
        assert!(!r1.ok);
        assert!(r1.detail.contains("not allowlisted"));
        let r2 = execute_action(
            &cfg,
            "not-a-service; rm -rf /",
            ActionKind::Stop,
            &mock,
            100,
        );
        assert!(!r2.ok);
        assert!(r2.detail.contains("not in [services]"));
        assert!(mock.calls().is_empty());
        // Adding an allowlisted custom service still works.
        cfg.services.push(ServiceConfig {
            id: "odoo".into(),
            name: "odoo".into(),
            container: "odoo".into(),
            critical: false,
            optional: true,
            auto_start: true,
            health_url: None,
            allow_actions: true,
        });
        let r3 = execute_action(&cfg, "odoo", ActionKind::Start, &mock, 100);
        assert!(r3.ok, "detail: {}", r3.detail);
        assert_eq!(r3.outcome, "started · healthy");
        assert_eq!(mock.calls(), vec![("odoo".to_string(), ActionKind::Start)]);
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn container_names_cannot_be_overridden_by_service_id() {
        let dir = temp_dir("token");
        let mut cfg = test_cfg(&dir);
        assert!(cfg.service("n8n").is_some());
        // Mutating the config to an unsafe container must be rejected by precheck.
        cfg.services[0].container = "n8n; reboot".into();
        let mock = MockBackend::new();
        let r = execute_action(&cfg, "n8n", ActionKind::Restart, &mock, 100);
        assert!(!r.ok);
        assert!(mock.calls().is_empty());
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn restart_stop_start_flow_receipts_and_audit() {
        let dir = temp_dir("flow");
        let cfg = test_cfg(&dir);
        let mock = MockBackend::new();

        let r = execute_action(&cfg, "n8n", ActionKind::Restart, &mock, 1_800_000_000);
        assert!(r.ok, "{}", r.detail);
        assert_eq!(r.outcome, "restarted · healthy");
        assert_eq!(
            mock.state_of("n8n"),
            Some(("running".into(), "healthy".into()))
        );

        let r = execute_action(&cfg, "n8n", ActionKind::Stop, &mock, 1_800_000_002);
        assert!(r.ok, "{}", r.detail);
        assert_eq!(r.outcome, "off · by you");
        assert_eq!(mock.state_of("n8n"), Some(("exited".into(), "none".into())));

        let r = execute_action(&cfg, "n8n", ActionKind::Start, &mock, 1_800_000_004);
        assert!(r.ok, "{}", r.detail);
        assert_eq!(r.outcome, "started · healthy");

        assert_eq!(
            mock.calls(),
            vec![
                ("n8n".to_string(), ActionKind::Restart),
                ("n8n".to_string(), ActionKind::Stop),
                ("n8n".to_string(), ActionKind::Start),
            ]
        );
        let audit_path = dir.join("audit.log");
        assert_eq!(modes(&audit_path), 0o600);
        let records = read_audit(&audit_path, 100).unwrap();
        assert_eq!(records.len(), 6, "intent + result per action");
        assert_eq!(records[0].phase, "intent");
        assert_eq!(records[1].phase, "result");
        assert_eq!(records[0].action_id, records[1].action_id);
        assert_eq!(records[1].result, "ok");
        assert!(records[1].detail.contains("state=running health=healthy"));
        assert_eq!(records[0].service, "n8n");
        assert_eq!(records[0].container, "n8n");
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn backend_failure_and_verify_failure_are_audited() {
        let dir = temp_dir("fail");
        let cfg = test_cfg(&dir);
        let mock = MockBackend::failing_perform();
        let r = execute_action(&cfg, "n8n", ActionKind::Restart, &mock, 100);
        assert!(!r.ok);
        assert!(r.outcome.starts_with("failed · simulated Docker failure"));
        let recs = read_audit(&dir.join("audit.log"), 10).unwrap();
        assert_eq!(recs.len(), 2);
        assert_eq!(recs[1].result, "failed");

        let verify_fail = MockBackend::failing_verify();
        let r = execute_action(&cfg, "n8n", ActionKind::Restart, &verify_fail, 200);
        assert!(!r.ok);
        assert!(r.outcome.contains("simulated verify timeout"));
        // The mock performed the call before verification failed.
        assert_eq!(verify_fail.calls().len(), 1);
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn audit_failure_blocks_the_action_before_backend_call() {
        let dir = temp_dir("auditfail");
        let cfg = test_cfg(&dir);
        // Make the audit path a directory so opening it as a file fails.
        fs::create_dir_all(dir.join("audit.log")).unwrap();
        let mock = MockBackend::new();
        let r = execute_action(&cfg, "n8n", ActionKind::Restart, &mock, 100);
        assert!(!r.ok);
        assert!(r.outcome.contains("audit log unavailable"));
        assert!(mock.calls().is_empty());
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn unhealthy_after_restart_is_reported_truthfully() {
        let dir = temp_dir("unhealthy");
        let cfg = test_cfg(&dir);
        let mock = MockBackend::new().with_start_health("n8n", "unhealthy");
        let r = execute_action(&cfg, "n8n", ActionKind::Restart, &mock, 100);
        assert!(!r.ok || r.ok); // action ran; receipt must say unhealthy
        assert_eq!(r.outcome, "restarted · unhealthy");
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn audit_records_format_for_overlay() {
        let rec = AuditRecord {
            at_unix: 1_700_000_000,
            at_iso: iso_utc(1_700_000_000),
            phase: "result".into(),
            action_id: "id-1".into(),
            actor: "seaf".into(),
            host: "fixture".into(),
            service: "n8n".into(),
            container: "n8n".into(),
            action: ActionKind::Restart,
            result: "ok".into(),
            detail: "verified state=running health=healthy".into(),
        };
        let line = format_audit_record(&rec);
        assert!(line.contains("22:13:20 UTC"));
        assert!(line.contains("restart"));
        assert!(line.contains("n8n"));
        assert!(line.contains("by seaf"));
    }
}
