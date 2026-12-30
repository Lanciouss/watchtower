//! Persistent baseline of known listening ports, login sessions and SSH addrs.
//! New observations stay flagged until the operator explicitly accepts them.

use crate::model::{PortFacts, SecurityFacts, SessionFacts};
use serde::{Deserialize, Serialize};
use std::collections::BTreeSet;
use std::fs;
use std::io::Write;
use std::os::unix::fs::{OpenOptionsExt, PermissionsExt};
use std::path::Path;

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct Baseline {
    pub initialized_at_unix: u64,
    pub ports: BTreeSet<String>,
    pub sessions: BTreeSet<String>,
    /// Optional known remote SSH source addresses, kept for future baseline-aware checks.
    #[serde(default)]
    pub ssh_sources: BTreeSet<String>,
}

impl Baseline {
    pub fn from_security(sec: &SecurityFacts, now: u64) -> Self {
        Self {
            initialized_at_unix: now,
            ports: sec.ports.iter().map(PortFacts::key).collect(),
            sessions: sec.sessions.iter().map(SessionFacts::key).collect(),
            ssh_sources: sec.ssh_last_ip.iter().cloned().collect(),
        }
    }

    pub fn apply(&self, sec: &mut SecurityFacts) {
        for p in &mut sec.ports {
            p.is_new = !self.ports.contains(&p.key());
        }
        for s in &mut sec.sessions {
            s.is_new = !self.sessions.contains(&s.key());
        }
    }

    pub fn load(path: &Path) -> Result<Option<Self>, String> {
        if !path.exists() {
            return Ok(None);
        }
        let text = fs::read_to_string(path)
            .map_err(|e| format!("read baseline {}: {e}", path.display()))?;
        serde_json::from_str::<Baseline>(&text)
            .map(Some)
            .map_err(|e| format!("invalid baseline {}: {e}", path.display()))
    }

    pub fn save(&self, path: &Path) -> Result<(), String> {
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent).map_err(|e| format!("create {}: {e}", parent.display()))?;
        }
        let json = serde_json::to_string_pretty(self).map_err(|e| e.to_string())?;
        write_private(path, format!("{json}\n").as_bytes())
    }
}

pub fn write_private(path: &Path, bytes: &[u8]) -> Result<(), String> {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent).map_err(|e| format!("create {}: {e}", parent.display()))?;
    }
    let mut file = fs::OpenOptions::new()
        .create(true)
        .write(true)
        .truncate(true)
        .mode(0o600)
        .open(path)
        .map_err(|e| format!("open {}: {e}", path.display()))?;
    file.write_all(bytes)
        .map_err(|e| format!("write {}: {e}", path.display()))?;
    let _ = fs::set_permissions(path, fs::Permissions::from_mode(0o600));
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn facts() -> SecurityFacts {
        SecurityFacts {
            ports: vec![PortFacts {
                port: 22,
                protocol: "tcp".into(),
                bind: "0.0.0.0".into(),
                process: Some("sshd".into()),
                is_new: false,
            }],
            sessions: vec![SessionFacts {
                user: "seaf".into(),
                terminal: "tty1".into(),
                remote: None,
                since: "08:00".into(),
                is_new: false,
            }],
            ssh_last_ip: Some("203.0.113.24".into()),
            ..Default::default()
        }
    }

    #[test]
    fn new_ports_and_sessions_flagged_until_accepted() {
        let mut now_facts = facts();
        now_facts.ports.push(PortFacts {
            port: 3000,
            protocol: "tcp".into(),
            bind: "0.0.0.0".into(),
            process: Some("node".into()),
            is_new: false,
        });
        now_facts.sessions.push(SessionFacts {
            user: "root".into(),
            terminal: "pts/0".into(),
            remote: Some("198.51.100.77".into()),
            since: "12:00".into(),
            is_new: false,
        });
        let base = Baseline::from_security(&facts(), 100);
        base.apply(&mut now_facts);
        assert!(!now_facts.ports[0].is_new);
        assert!(now_facts.ports[1].is_new);
        assert!(!now_facts.sessions[0].is_new);
        assert!(now_facts.sessions[1].is_new);
        assert!(now_facts.sessions[1].is_remote_root());
        let accepted = Baseline::from_security(&now_facts, 200);
        accepted.apply(&mut now_facts);
        assert!(now_facts.ports.iter().all(|p| !p.is_new));
        assert!(now_facts.sessions.iter().all(|s| !s.is_new));
    }

    #[test]
    fn save_and_load_roundtrip() {
        let dir =
            std::env::temp_dir().join(format!("watchtower-baseline-test-{}", std::process::id()));
        let path = dir.join("baseline.json");
        let base = Baseline::from_security(&facts(), 42);
        base.save(&path).unwrap();
        let loaded = Baseline::load(&path).unwrap().unwrap();
        assert_eq!(loaded.initialized_at_unix, 42);
        assert!(loaded.ports.contains("22/tcp"));
        let mode = fs::metadata(&path).unwrap().permissions().mode() & 0o777;
        assert_eq!(mode, 0o600);
        let _ = fs::remove_dir_all(&dir);
    }
}
