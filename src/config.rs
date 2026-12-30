//! TOML configuration and defaults.
//!
//! Operators can tune thresholds without rebuilding.

use serde::{Deserialize, Serialize};
use std::collections::BTreeSet;
use std::env;
use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(default)]
pub struct Config {
    /// Local HTTP snapshot server bind address (`watchtower serve`).
    pub api_bind: String,
    /// Seconds between read-only collection passes in the TUI.
    pub refresh_secs: u64,
    /// Slow security facts are refreshed on this cadence and cached in between.
    pub security_refresh_secs: u64,
    /// Systemd unit inventory is refreshed on this cadence and cached in between.
    pub systemd_refresh_secs: u64,
    /// Whether the startup logo/wordmark loading animation plays.
    /// `--no-splash` always overrides this to off.
    pub startup_splash: bool,
    /// Explicitly authorized directories where Docker Compose files may be edited.
    /// Empty by default: Compose editing stays read-only until a root is added.
    pub compose_edit_roots: Vec<String>,
    /// Explicit list of units that count as critical in the Security view.
    pub critical_units: Vec<String>,
    /// Optional path to a file or directory whose mtime is the last backup.
    pub backup_path: Option<String>,
    pub thresholds: Thresholds,
    pub collectors: CollectorsConfig,
    pub actions: ActionsConfig,
    pub services: Vec<ServiceConfig>,
}

impl Default for Config {
    fn default() -> Self {
        Self {
            api_bind: "127.0.0.1:8787".into(),
            refresh_secs: 2,
            security_refresh_secs: 300,
            systemd_refresh_secs: 60,
            startup_splash: true,
            compose_edit_roots: Vec::new(),
            critical_units: vec![
                "docker.service".into(),
                "ssh.service".into(),
                "sshd.service".into(),
            ],
            backup_path: None,
            thresholds: Thresholds::default(),
            collectors: CollectorsConfig::default(),
            actions: ActionsConfig::default(),
            services: Vec::new(),
        }
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(default)]
pub struct ActionsConfig {
    /// Permit interactive systemctl operations with the operator’s sudo credentials.
    pub systemd_enabled: bool,
    /// Real local actions are off unless explicitly enabled here.
    pub enabled: bool,
    pub audit_log: Option<String>,
    pub timeout_secs: u64,
    pub verify_poll_ms: u64,
    pub health_grace_ms: u64,
}

impl Default for ActionsConfig {
    fn default() -> Self {
        Self {
            enabled: false,
            systemd_enabled: false,
            audit_log: None,
            timeout_secs: 60,
            verify_poll_ms: 1000,
            health_grace_ms: 5000,
        }
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(default)]
pub struct CollectorsConfig {
    pub docker_enabled: bool,
    pub docker_socket: String,
    /// Bounded network reachability probe for packet loss and latency.
    pub net_probe_enabled: bool,
    /// ICMP target (IP address or hostname). Never passed through a shell.
    pub net_probe_target: String,
    pub net_probe_interval_secs: u64,
    pub net_probe_timeout_ms: u64,
    pub net_probe_window: u32,
    pub ollama_enabled: bool,
    pub ollama_url: String,
    pub n8n_enabled: bool,
    pub n8n_url: String,
    /// Name of the environment variable holding the n8n API key.
    pub n8n_api_key_env: String,
    pub n8n_window_hours: u32,
    pub n8n_stuck_after_mins: u32,
    pub ngrok_enabled: bool,
    pub ngrok_url: String,
    pub baseline_path: Option<String>,
    pub ollama_vram_total_gb: Option<f64>,
    pub backup_path: Option<String>,
}

impl Default for CollectorsConfig {
    fn default() -> Self {
        Self {
            docker_enabled: true,
            docker_socket: "/var/run/docker.sock".into(),
            net_probe_enabled: false,
            net_probe_target: "1.1.1.1".into(),
            net_probe_interval_secs: 10,
            net_probe_timeout_ms: 1200,
            net_probe_window: 20,
            ollama_enabled: false,
            ollama_url: "http://127.0.0.1:11434".into(),
            n8n_enabled: false,
            n8n_url: "http://127.0.0.1:5678".into(),
            n8n_api_key_env: "WATCHTOWER_N8N_API_KEY".into(),
            n8n_window_hours: 24,
            n8n_stuck_after_mins: 30,
            ngrok_enabled: false,
            ngrok_url: "http://127.0.0.1:4040".into(),
            baseline_path: None,
            ollama_vram_total_gb: None,
            backup_path: None,
        }
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(default)]
pub struct Thresholds {
    pub stale_after_secs: u64,
    pub cpu_warn: f64,
    pub cpu_fire: f64,
    pub gpu_warn: f64,
    pub gpu_fire: f64,
    pub vram_warn: f64,
    pub vram_fire: f64,
    pub ram_warn: f64,
    pub ram_fire: f64,
    pub swap_warn: f64,
    pub swap_fire: f64,
    pub disk_warn: f64,
    pub disk_fire: f64,
    pub backup_warn_hours: f64,
    pub backup_fire_hours: f64,
    pub http_slow_ms: u64,
    pub n8n_failed_warn: u32,
    pub n8n_failed_fire: u32,
    pub n8n_stuck_warn: u32,
    pub n8n_stuck_fire: u32,
    pub n8n_no_success_fire_mins: u64,
    pub ollama_vram_warn: f64,
    pub ollama_vram_fire: f64,
    pub ollama_slow_ms: u64,
    pub ngrok_error_rate_warn: f64,
    pub ngrok_error_rate_fire: f64,
    pub ssh_spike_min: u32,
    pub ssh_spike_multiplier: f64,
    pub ufw_warn: u32,
    pub ufw_fire: u32,
    pub error_logs_min_warn: u32,
    pub error_logs_spike_multiplier: f64,
    pub updates_warn: u32,
    pub updates_fire: u32,
}

impl Default for Thresholds {
    fn default() -> Self {
        Self {
            stale_after_secs: 30,
            cpu_warn: 70.0,
            cpu_fire: 90.0,
            gpu_warn: 80.0,
            gpu_fire: 92.0,
            vram_warn: 80.0,
            vram_fire: 92.0,
            ram_warn: 70.0,
            ram_fire: 85.0,
            swap_warn: 60.0,
            swap_fire: 85.0,
            disk_warn: 78.0,
            disk_fire: 92.0,
            backup_warn_hours: 24.0,
            backup_fire_hours: 48.0,
            http_slow_ms: 1000,
            n8n_failed_warn: 1,
            n8n_failed_fire: 5,
            n8n_stuck_warn: 1,
            n8n_stuck_fire: 3,
            n8n_no_success_fire_mins: 60,
            ollama_vram_warn: 80.0,
            ollama_vram_fire: 92.0,
            ollama_slow_ms: 2000,
            ngrok_error_rate_warn: 1.0,
            ngrok_error_rate_fire: 5.0,
            ssh_spike_min: 10,
            ssh_spike_multiplier: 3.0,
            ufw_warn: 50,
            ufw_fire: 200,
            error_logs_min_warn: 10,
            error_logs_spike_multiplier: 2.0,
            updates_warn: 1,
            updates_fire: 50,
        }
    }
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub struct ServiceConfig {
    /// Stable key accepted by the action allowlist. Never interpolated as a shell command.
    pub id: String,
    /// Friendly label shown to the operator. Defaults to `id` if left blank.
    #[serde(default)]
    pub name: String,
    /// Docker container name. Restricted to a conservative name charset.
    pub container: String,
    #[serde(default = "yes")]
    pub critical: bool,
    /// Optional services are allowed to be off without raising an alert.
    #[serde(default)]
    pub optional: bool,
    /// Whether the service is expected to be running. false means intentionally off by default.
    #[serde(default = "yes")]
    pub auto_start: bool,
    /// Optional plain-HTTP loopback health URL for a latency/status check.
    #[serde(default)]
    pub health_url: Option<String>,
    /// Must be true, along with [actions].enabled, before the TUI may change this container.
    #[serde(default)]
    pub allow_actions: bool,
}

fn yes() -> bool {
    true
}

#[cfg(test)]
pub(crate) fn default_services() -> Vec<ServiceConfig> {
    vec![
        svc(
            "n8n",
            "n8n",
            true,
            false,
            true,
            Some("http://127.0.0.1:5678/healthz"),
            true,
        ),
        svc(
            "ollama",
            "ollama",
            true,
            false,
            true,
            Some("http://127.0.0.1:11434/api/version"),
            true,
        ),
        svc(
            "chromadb",
            "chromadb",
            false,
            false,
            true,
            Some("http://127.0.0.1:8000/"),
            true,
        ),
        svc(
            "searxng",
            "searxng",
            false,
            false,
            true,
            Some("http://127.0.0.1:8080/"),
            true,
        ),
        svc(
            "portainer",
            "portainer",
            false,
            false,
            true,
            Some("http://127.0.0.1:9000/"),
            false,
        ),
        svc("odysseus", "odysseus", false, false, true, None, true),
        svc(
            "paperless",
            "paperless",
            false,
            true,
            false,
            Some("http://127.0.0.1:8001/"),
            true,
        ),
    ]
}

#[cfg(test)]
fn svc(
    id: &str,
    container: &str,
    critical: bool,
    optional: bool,
    auto_start: bool,
    health_url: Option<&str>,
    allow_actions: bool,
) -> ServiceConfig {
    ServiceConfig {
        id: id.into(),
        name: id.into(),
        container: container.into(),
        critical,
        optional,
        auto_start,
        health_url: health_url.map(str::to_string),
        allow_actions,
    }
}

pub fn home_dir() -> PathBuf {
    env::var_os("HOME")
        .filter(|v| !v.is_empty())
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from("."))
}

pub fn expand_tilde(raw: &str) -> PathBuf {
    if raw == "~" {
        return home_dir();
    }
    if let Some(rest) = raw.strip_prefix("~/") {
        return home_dir().join(rest);
    }
    PathBuf::from(raw)
}

pub fn default_config_path() -> PathBuf {
    if let Some(p) = env::var_os("WATCHTOWER_CONFIG").filter(|v| !v.is_empty()) {
        return PathBuf::from(p);
    }
    if let Some(dir) = env::var_os("XDG_CONFIG_HOME").filter(|v| !v.is_empty()) {
        return PathBuf::from(dir).join("watchtower/watchtower.toml");
    }
    home_dir().join(".config/watchtower/watchtower.toml")
}

pub fn default_state_dir() -> PathBuf {
    if let Some(dir) = env::var_os("XDG_STATE_HOME").filter(|v| !v.is_empty()) {
        return PathBuf::from(dir).join("watchtower");
    }
    home_dir().join(".local/state/watchtower")
}

impl Config {
    pub fn load(path: &Path) -> Result<Self, String> {
        let mut cfg = if path.exists() {
            let text = fs::read_to_string(path)
                .map_err(|e| format!("cannot read {}: {e}", path.display()))?;
            toml::from_str::<Config>(&text)
                .map_err(|e| format!("invalid config {}: {e}", path.display()))?
        } else {
            Config::default()
        };
        if cfg.backup_path.is_none() {
            cfg.backup_path = cfg.collectors.backup_path.clone();
        }
        cfg.validate()?;
        Ok(cfg)
    }

    pub fn validate(&self) -> Result<(), String> {
        let t = &self.thresholds;
        if self.refresh_secs == 0 || self.refresh_secs > 60 {
            return Err("refresh_secs must be between 1 and 60".into());
        }
        if self.systemd_refresh_secs == 0 || self.systemd_refresh_secs > 3600 {
            return Err("systemd_refresh_secs must be between 1 and 3600".into());
        }
        if self.collectors.net_probe_enabled {
            validate_probe_target(&self.collectors.net_probe_target)?;
            if self.collectors.net_probe_interval_secs == 0
                || self.collectors.net_probe_interval_secs > 3600
            {
                return Err("collectors.net_probe_interval_secs must be between 1 and 3600".into());
            }
            if self.collectors.net_probe_timeout_ms < 100
                || self.collectors.net_probe_timeout_ms > 10_000
            {
                return Err("collectors.net_probe_timeout_ms must be between 100 and 10000".into());
            }
            if self.collectors.net_probe_window == 0 || self.collectors.net_probe_window > 200 {
                return Err("collectors.net_probe_window must be between 1 and 200".into());
            }
        }
        if t.stale_after_secs == 0 {
            return Err("thresholds.stale_after_secs must be greater than zero".into());
        }
        for (name, warn, fire) in [
            ("cpu", t.cpu_warn, t.cpu_fire),
            ("gpu", t.gpu_warn, t.gpu_fire),
            ("vram", t.vram_warn, t.vram_fire),
            ("ram", t.ram_warn, t.ram_fire),
            ("swap", t.swap_warn, t.swap_fire),
            ("disk", t.disk_warn, t.disk_fire),
            ("backup_hours", t.backup_warn_hours, t.backup_fire_hours),
            ("ollama_vram", t.ollama_vram_warn, t.ollama_vram_fire),
            (
                "ngrok_error_rate",
                t.ngrok_error_rate_warn,
                t.ngrok_error_rate_fire,
            ),
        ] {
            if warn < 0.0 || fire < warn {
                return Err(format!(
                    "thresholds.{name}: fire must be >= warn and both non-negative"
                ));
            }
        }
        for s in &self.services {
            validate_token("service id", &s.id)?;
            validate_token("container name", &s.container)?;
            if let Some(url) = &s.health_url {
                validate_local_http_url(url)?;
            }
        }
        let mut ids = BTreeSet::new();
        for s in &self.services {
            if !ids.insert(s.id.as_str()) {
                return Err(format!("duplicate service id '{}'", s.id));
            }
        }
        validate_local_http_url(&self.collectors.ollama_url)?;
        validate_local_http_url(&self.collectors.n8n_url)?;
        validate_local_http_url(&self.collectors.ngrok_url)?;
        if !self.collectors.docker_socket.starts_with('/') {
            return Err("collectors.docker_socket must be an absolute Unix socket path".into());
        }
        if self.actions.verify_poll_ms == 0 {
            return Err("actions.verify_poll_ms must be greater than zero".into());
        }
        Ok(())
    }

    pub fn baseline_path(&self) -> PathBuf {
        self.collectors
            .baseline_path
            .as_deref()
            .map(expand_tilde)
            .unwrap_or_else(|| default_state_dir().join("baseline.json"))
    }

    pub fn audit_path(&self) -> PathBuf {
        self.actions
            .audit_log
            .as_deref()
            .map(expand_tilde)
            .unwrap_or_else(|| default_state_dir().join("audit.log"))
    }

    pub fn activity_path(&self) -> PathBuf {
        default_state_dir().join("activity.json")
    }

    pub fn compose_backup_dir(&self) -> PathBuf {
        default_state_dir().join("compose-backups")
    }

    pub fn compose_edit_root_paths(&self) -> Vec<PathBuf> {
        self.compose_edit_roots
            .iter()
            .map(|r| expand_tilde(r.trim()))
            .collect()
    }

    pub fn service(&self, id: &str) -> Option<&ServiceConfig> {
        self.services.iter().find(|s| s.id == id)
    }

    /// TOML with every default spelled out. Used by `watchtower config init`.
    pub fn sample_toml(&self) -> String {
        toml::to_string_pretty(self).unwrap_or_else(|_| String::new())
    }
}

pub fn validate_token(label: &str, value: &str) -> Result<(), String> {
    if value.is_empty()
        || value.len() > 64
        || !value
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '_' | '-' | '.'))
    {
        return Err(format!(
            "{label} '{value}' must use only letters, digits, '.', '_' or '-' (max 64 chars)"
        ));
    }
    Ok(())
}

/// Validate a reachability probe target before it can become a command argument.
/// Accepts bare IPv4/IPv6 literals and DNS hostnames, never options or whitespace.
pub fn validate_probe_target(value: &str) -> Result<(), String> {
    let target = value.trim();
    if target.is_empty() || target.len() > 253 {
        return Err("collectors.net_probe_target must be 1-253 characters".into());
    }
    if target.starts_with('-') {
        return Err("collectors.net_probe_target must not start with '-'".into());
    }
    if !target
        .chars()
        .all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | ':' | '-' | '_'))
    {
        return Err(format!(
            "collectors.net_probe_target '{target}' contains unsafe characters"
        ));
    }
    Ok(())
}

/// Persist only the startup splash preference, preserving unrelated TOML
/// values and comments. Uses a private temp file + rename so a crash cannot
/// truncate the operator's configuration.
pub fn set_startup_splash(config_path: &Path, enabled: bool) -> Result<(), String> {
    let existing = if config_path.exists() {
        Some(
            fs::read_to_string(config_path)
                .map_err(|e| format!("read {}: {e}", config_path.display()))?,
        )
    } else {
        None
    };
    let text = existing.clone().unwrap_or_default();
    let mut lines: Vec<String> = text.lines().map(str::to_string).collect();
    let trailing_newline = text.ends_with('\n') || text.is_empty();
    let value = if enabled { "true" } else { "false" };
    let first_table = lines
        .iter()
        .position(|l| {
            let t = l.trim_start();
            t.starts_with('[')
        })
        .unwrap_or(lines.len());
    let existing_idx = lines[..first_table].iter().position(|l| {
        l.trim_start()
            .strip_prefix("startup_splash")
            .map(|rest| rest.trim_start().starts_with('='))
            .unwrap_or(false)
    });
    let replacement = match existing_idx.and_then(|i| lines[i].find('#')) {
        Some(comment_at) => format!(
            "startup_splash = {} {}",
            value,
            lines[existing_idx.unwrap()][comment_at..].trim()
        ),
        None => format!("startup_splash = {value}"),
    };
    match existing_idx {
        Some(i) => lines[i] = replacement,
        None => lines.insert(0, replacement),
    }
    let mut new_text = lines.join("\n");
    if trailing_newline {
        new_text.push('\n');
    }
    // Never write a file that no longer parses as a valid config.
    let parsed: Config =
        toml::from_str(&new_text).map_err(|e| format!("refusing to write invalid config: {e}"))?;
    if parsed.startup_splash != enabled {
        return Err("config update did not take effect".into());
    }
    if let Some(parent) = config_path.parent() {
        if !parent.as_os_str().is_empty() {
            fs::create_dir_all(parent).map_err(|e| format!("create {}: {e}", parent.display()))?;
        }
    }
    let mode = existing
        .as_ref()
        .and_then(|_| fs::metadata(config_path).ok())
        .map(|m| m.permissions().mode())
        .unwrap_or(0o600);
    let tmp = config_path.with_extension(format!("toml.tmp.{}", std::process::id()));
    {
        use std::io::Write;
        use std::os::unix::fs::{OpenOptionsExt, PermissionsExt};
        let mut file = fs::OpenOptions::new()
            .create(true)
            .write(true)
            .truncate(true)
            .mode(mode & 0o777)
            .open(&tmp)
            .map_err(|e| format!("open {}: {e}", tmp.display()))?;
        file.write_all(new_text.as_bytes())
            .map_err(|e| format!("write {}: {e}", tmp.display()))?;
        let _ = fs::set_permissions(&tmp, fs::Permissions::from_mode(mode & 0o777));
    }
    fs::rename(&tmp, config_path).map_err(|e| {
        let _ = fs::remove_file(&tmp);
        format!("replace {}: {e}", config_path.display())
    })
}

/// Health probes in this build intentionally use plain HTTP on loopback only.
/// Avoid sending a configured URL off-host or over a TLS-less external path.
pub fn validate_local_http_url(url: &str) -> Result<(), String> {
    let rest = url
        .strip_prefix("http://")
        .ok_or_else(|| format!("URL '{url}' must start with http:// (local plain HTTP only)"))?;
    let authority = rest.split('/').next().unwrap_or("");
    let host_port = authority.rsplit('@').next().unwrap_or(authority);
    let host = if host_port.starts_with('[') {
        host_port
            .split(']')
            .next()
            .unwrap_or("")
            .trim_start_matches('[')
    } else {
        host_port.split(':').next().unwrap_or("")
    };
    if !matches!(host, "127.0.0.1" | "localhost" | "::1" | "[::1]") {
        return Err(format!(
            "URL '{url}' must point to loopback (127.0.0.1, localhost, or ::1)"
        ));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn defaults_are_valid_and_actions_are_off() {
        let cfg = Config::default();
        assert!(cfg.validate().is_ok());
        assert!(cfg.services.is_empty());
        assert!(!cfg.actions.enabled);
    }

    #[test]
    fn partial_collectors_section_keeps_other_defaults() {
        let text = r#"
[collectors]
ollama_url = "http://127.0.0.1:22434"
docker_enabled = false
"#;
        let cfg: Config = toml::from_str(text).unwrap();
        assert_eq!(cfg.collectors.ollama_url, "http://127.0.0.1:22434");
        assert!(!cfg.collectors.docker_enabled);
        assert_eq!(cfg.collectors.docker_socket, "/var/run/docker.sock");
        assert_eq!(cfg.thresholds.cpu_warn, 70.0);
    }

    #[test]
    fn rejects_remote_and_https_probe_urls() {
        assert!(validate_local_http_url("http://127.0.0.1:8080/").is_ok());
        assert!(validate_local_http_url("http://localhost:11434/api/version").is_ok());
        assert!(validate_local_http_url("http://example.com/").is_err());
        assert!(validate_local_http_url("https://127.0.0.1/").is_err());
    }

    #[test]
    fn rejects_bad_tokens_and_threshold_order() {
        assert!(validate_token("id", "n8n").is_ok());
        assert!(validate_token("id", "n8n; rm -rf /").is_err());
        assert!(validate_token("id", "../etc").is_err());
        let mut cfg = Config::default();
        cfg.thresholds.cpu_warn = 95.0;
        cfg.thresholds.cpu_fire = 90.0;
        assert!(cfg.validate().is_err());
    }

    #[test]
    fn sample_config_round_trips() {
        let sample = Config::default().sample_toml();
        let parsed: Config = toml::from_str(&sample).unwrap();
        assert!(parsed.services.is_empty());
        assert!(!parsed.collectors.ollama_enabled);
        assert!(!parsed.actions.enabled);
    }
}
