//! Fact types shared by collectors, evaluation, the TUI, and the local API.
//!
//! A snapshot contains observations only. It never contains colors, verdicts,
//! or display thresholds; those are computed by the evaluator so the keyboard
//! interface and the HTTP snapshot agree.

use serde::{Deserialize, Serialize};

pub const SCHEMA_VERSION: u32 = 1;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Tone {
    #[default]
    Good,
    Warn,
    Fire,
    Stale,
}

impl Tone {
    pub fn status_label(self) -> &'static str {
        match self {
            Tone::Good => "ALL GOOD",
            Tone::Warn => "WARNING",
            Tone::Fire => "ON FIRE",
            Tone::Stale => "STALE",
        }
    }

    pub fn key(self) -> &'static str {
        match self {
            Tone::Good => "good",
            Tone::Warn => "warn",
            Tone::Fire => "fire",
            Tone::Stale => "stale",
        }
    }
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct Snapshot {
    pub schema: u32,
    pub seq: u64,
    pub hostname: String,
    pub collected_at_unix: u64,
    pub uptime_secs: Option<u64>,
    pub cpu: CpuFacts,
    pub memory: MemoryFacts,
    pub gpu: GpuFacts,
    pub disks: Vec<DiskFacts>,
    pub network: NetworkFacts,
    pub docker: DockerFacts,
    pub ollama: OllamaFacts,
    pub n8n: N8nFacts,
    pub ngrok: NgrokFacts,
    pub security: SecurityFacts,
    pub backup: BackupFacts,
    /// Persisted recent activity events, newest first. Bounded by the activity log.
    #[serde(default)]
    pub activity: Vec<ActivityEvent>,
    /// Installed systemd service unit inventory (system scope).
    #[serde(default)]
    pub systemd: SystemdFacts,
}

/// One meaningful state transition recorded by the activity history subsystem.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ActivityEvent {
    pub at_unix: u64,
    /// Stable dedupe key, e.g. `container:n8n:stopped` or `host:tone:warn`.
    #[serde(default)]
    pub key: String,
    pub tone: Tone,
    pub text: String,
}

/// Bounded rolling reachability probe facts. Unreachable is a valid sample;
/// missing capability is reported as unavailable instead.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct ProbeFacts {
    pub available: bool,
    #[serde(default)]
    pub reason: Option<String>,
    #[serde(default)]
    pub target: String,
    /// Completed samples in the rolling window: received + failed + timed_out.
    #[serde(default)]
    pub sent: u32,
    #[serde(default)]
    pub received: u32,
    #[serde(default)]
    pub failed: u32,
    #[serde(default)]
    pub timed_out: u32,
    #[serde(default)]
    pub loss_pct: Option<f64>,
    /// Latest successful probe round-trip time in milliseconds.
    #[serde(default)]
    pub latency_ms: Option<u64>,
    #[serde(default)]
    pub last_sample_unix: Option<u64>,
}

impl ProbeFacts {
    pub fn lost(&self) -> u32 {
        self.failed.saturating_add(self.timed_out)
    }

    pub fn has_samples(&self) -> bool {
        self.sent > 0
    }
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct SystemdFacts {
    pub available: bool,
    #[serde(default)]
    pub reason: Option<String>,
    #[serde(default)]
    pub units: Vec<SystemdUnit>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct SystemdUnit {
    /// Full unit name, e.g. `ssh.service`.
    pub unit: String,
    /// Runtime active state: active, inactive, failed, activating, ...
    #[serde(default)]
    pub state: String,
    /// Unit-file state: enabled, disabled, static, masked, ...
    #[serde(default)]
    pub enabled: String,
    #[serde(default)]
    pub description: String,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct CpuFacts {
    pub pct: Option<f64>,
    pub cores: Option<u32>,
    pub load1: Option<f64>,
    pub load5: Option<f64>,
    pub load15: Option<f64>,
    pub temp_c: Option<f64>,
    pub error: Option<String>,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct MemoryFacts {
    pub ram_total_bytes: Option<u64>,
    pub ram_used_bytes: Option<u64>,
    pub ram_pct: Option<f64>,
    pub swap_total_bytes: Option<u64>,
    pub swap_used_bytes: Option<u64>,
    pub swap_pct: Option<f64>,
    pub error: Option<String>,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct GpuFacts {
    /// True when an NVIDIA-compatible tool answered. Absence is not an alarm.
    pub available: bool,
    pub reason: Option<String>,
    pub utilization_pct: Option<f64>,
    pub vram_used_bytes: Option<u64>,
    pub vram_total_bytes: Option<u64>,
    pub temp_c: Option<f64>,
    pub power_w: Option<f64>,
    pub fan_pct: Option<f64>,
}

impl GpuFacts {
    pub fn vram_pct(&self) -> Option<f64> {
        percent(
            self.vram_used_bytes.map(|v| v as f64),
            self.vram_total_bytes.map(|v| v as f64),
        )
    }
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct DiskFacts {
    pub mount: String,
    pub device: String,
    pub total_bytes: u64,
    pub used_bytes: u64,
    pub pct: f64,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct NetworkFacts {
    pub available: bool,
    pub reason: Option<String>,
    pub down_bps: u64,
    pub up_bps: u64,
    /// Recent throughput samples in bytes/sec, oldest first, at most 16 points.
    pub down_spark: Vec<u64>,
    pub up_spark: Vec<u64>,
    /// Reachability probe measurements (packet loss and latency).
    #[serde(default)]
    pub probe: ProbeFacts,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct DockerFacts {
    pub enabled: bool,
    pub available: bool,
    pub reason: Option<String>,
    pub containers: Vec<ContainerFacts>,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct ContainerFacts {
    /// Stable configured service ID when this container matches config; empty for discovered-only rows.
    pub service_id: String,
    /// Display name shown in the interface (configured name or container name).
    pub name: String,
    pub container_name: String,
    pub container_id: Option<String>,
    pub image: String,
    /// running, exited, restarting, paused, dead, created, missing, unknown
    pub state: String,
    /// healthy, unhealthy, starting, none, or unavailable
    pub health: String,
    pub restarts: u32,
    pub cpu_pct: Option<f64>,
    pub mem_bytes: Option<u64>,
    pub http: Option<HttpProbe>,
    pub expected_running: bool,
    pub optional: bool,
    pub critical: bool,
    pub allow_actions: bool,
    /// Published/exposed port mappings, e.g. `8080->80/tcp`.
    #[serde(default)]
    pub ports: Vec<String>,
    /// Attached Docker network names.
    #[serde(default)]
    pub networks: Vec<String>,
    /// Docker Compose project metadata from real container labels, when present.
    #[serde(default)]
    pub compose: Option<ComposeInfo>,
}

/// Compose project metadata derived only from Docker's Compose labels.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ComposeInfo {
    #[serde(default)]
    pub project: String,
    #[serde(default)]
    pub service: String,
    #[serde(default)]
    pub working_dir: Option<String>,
    #[serde(default)]
    pub config_files: Vec<String>,
}

impl ContainerFacts {
    pub fn is_running(&self) -> bool {
        self.state == "running" || self.state == "restarting"
    }

    pub fn is_busy(&self) -> bool {
        self.state == "restarting"
    }

    /// A row intentionally off by user choice or optional configuration.
    pub fn is_off(&self) -> bool {
        !self.is_running() && !self.expected_running
    }

    pub fn is_crashed(&self) -> bool {
        !self.is_running() && self.expected_running
    }
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct HttpProbe {
    pub status_code: Option<u16>,
    pub latency_ms: Option<u64>,
    pub error: Option<String>,
}

impl HttpProbe {
    pub fn ok(&self) -> bool {
        self.status_code
            .map(|c| (200..300).contains(&c))
            .unwrap_or(false)
    }
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct OllamaFacts {
    pub enabled: bool,
    pub available: bool,
    pub reason: Option<String>,
    pub vram_used_bytes: Option<u64>,
    pub vram_total_bytes: Option<u64>,
    pub response_ms: Option<u64>,
    pub models: Vec<OllamaModel>,
}

impl OllamaFacts {
    pub fn vram_pct(&self) -> Option<f64> {
        percent(
            self.vram_used_bytes.map(|v| v as f64),
            self.vram_total_bytes.map(|v| v as f64),
        )
    }
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct OllamaModel {
    pub name: String,
    pub size_bytes: u64,
    pub size_vram_bytes: u64,
    pub loaded_since_unix: Option<u64>,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct N8nFacts {
    pub enabled: bool,
    pub available: bool,
    pub reason: Option<String>,
    pub failed: u32,
    pub stuck: u32,
    pub last_success_unix: Option<u64>,
    pub workflow: Option<String>,
    pub window_hours: u32,
    pub stuck_after_mins: u32,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct NgrokFacts {
    pub enabled: bool,
    pub available: bool,
    pub reason: Option<String>,
    pub tunnels: u32,
    pub requests: Option<u64>,
    pub errors: Option<u64>,
    pub note: Option<String>,
}

impl NgrokFacts {
    pub fn error_rate_pct(&self) -> Option<f64> {
        match (self.errors, self.requests) {
            (Some(e), Some(r)) if r > 0 => Some(e as f64 * 100.0 / r as f64),
            _ => None,
        }
    }
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct SecurityFacts {
    pub ssh_available: bool,
    pub ssh_error: Option<String>,
    pub ssh_failed_24h: Option<u32>,
    pub ssh_failed_7d: Option<u32>,
    pub ssh_last_ip: Option<String>,

    pub sessions_available: bool,
    pub sessions_error: Option<String>,
    pub sessions: Vec<SessionFacts>,

    pub ufw_available: bool,
    pub ufw_error: Option<String>,
    pub ufw_blocks_24h: Option<u32>,

    pub ports_available: bool,
    pub ports_error: Option<String>,
    pub ports: Vec<PortFacts>,

    pub failed_units_available: bool,
    pub failed_units_error: Option<String>,
    pub failed_units: Vec<String>,

    pub error_logs_available: bool,
    pub error_logs_error: Option<String>,
    pub error_logs_24h: Option<u32>,
    pub error_logs_7d_avg: Option<f64>,

    pub smart_available: bool,
    pub smart_error: Option<String>,
    pub smart_devices: Vec<SmartDevice>,

    pub updates_available: bool,
    pub updates_error: Option<String>,
    pub updates_pending: Option<u32>,

    pub reboot_required_available: bool,
    pub reboot_required: bool,
    pub reboot_error: Option<String>,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq, Eq)]
pub struct SessionFacts {
    pub user: String,
    pub terminal: String,
    pub remote: Option<String>,
    pub since: String,
    pub is_new: bool,
}

impl SessionFacts {
    pub fn key(&self) -> String {
        format!(
            "{}@{}@{}",
            self.user,
            self.terminal,
            self.remote.as_deref().unwrap_or("local")
        )
    }

    pub fn is_remote_root(&self) -> bool {
        self.user == "root"
            && self
                .remote
                .as_deref()
                .map(|r| !r.is_empty())
                .unwrap_or(false)
    }
}

#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq, Eq)]
pub struct PortFacts {
    pub port: u16,
    pub protocol: String,
    pub bind: String,
    pub process: Option<String>,
    pub is_new: bool,
}

impl PortFacts {
    pub fn key(&self) -> String {
        format!("{}/{}", self.port, self.protocol)
    }

    pub fn is_exposed(&self) -> bool {
        matches!(self.bind.as_str(), "0.0.0.0" | "*" | "[::]" | "::")
    }
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct SmartDevice {
    pub device: String,
    pub passed: Option<bool>,
    pub note: Option<String>,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct BackupFacts {
    pub configured: bool,
    pub available: bool,
    pub path: Option<String>,
    pub last_success_unix: Option<u64>,
    pub error: Option<String>,
}

pub fn percent(used: Option<f64>, total: Option<f64>) -> Option<f64> {
    match (used, total) {
        (Some(u), Some(t)) if t > 0.0 => Some((u / t * 100.0).clamp(0.0, 100.0)),
        _ => None,
    }
}

pub fn gib(bytes: u64) -> f64 {
    bytes as f64 / 1_073_741_824.0
}

pub fn mib(bytes: u64) -> f64 {
    bytes as f64 / 1_048_576.0
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn percent_handles_zero_and_missing_totals() {
        assert_eq!(percent(Some(5.0), Some(10.0)), Some(50.0));
        assert_eq!(percent(Some(5.0), Some(0.0)), None);
        assert_eq!(percent(None, Some(10.0)), None);
    }

    #[test]
    fn optional_stopped_container_is_off_not_crashed() {
        let c = ContainerFacts {
            state: "exited".into(),
            expected_running: false,
            optional: true,
            ..Default::default()
        };
        assert!(c.is_off());
        assert!(!c.is_crashed());
    }

    #[test]
    fn expected_container_exited_is_crashed() {
        let c = ContainerFacts {
            state: "exited".into(),
            expected_running: true,
            ..Default::default()
        };
        assert!(c.is_crashed());
    }

    #[test]
    fn remote_root_detected() {
        let s = SessionFacts {
            user: "root".into(),
            terminal: "pts/0".into(),
            remote: Some("198.51.100.77".into()),
            ..Default::default()
        };
        assert!(s.is_remote_root());
        let local = SessionFacts {
            user: "root".into(),
            remote: None,
            ..Default::default()
        };
        assert!(!local.is_remote_root());
    }

    #[test]
    fn ngrok_rate_requires_denominator() {
        let mut n = NgrokFacts {
            tunnels: 1,
            requests: Some(0),
            errors: Some(0),
            ..Default::default()
        };
        assert_eq!(n.error_rate_pct(), None);
        n.requests = Some(200);
        n.errors = Some(10);
        assert_eq!(n.error_rate_pct(), Some(5.0));
    }
}
