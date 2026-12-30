//! Bounded, persisted recent-activity history.
//!
//! Events come from observed state transitions between successive snapshots,
//! not from refresh ticks. The first observation of an entity only records its
//! baseline state, so a fresh install never fabricates startup events.

use crate::actions::ActionKind;
use crate::baseline::write_private;
use crate::config::Config;
use crate::logic::Health;
use crate::model::*;
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::path::Path;

pub const HOME_EVENT_LIMIT: usize = 4;
pub const HISTORY_LIMIT: usize = 100;

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
struct Suppression {
    state: String,
    until_unix: u64,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
struct StoredActivity {
    #[serde(default)]
    last: BTreeMap<String, String>,
    #[serde(default)]
    suppress: BTreeMap<String, Suppression>,
    /// Newest first.
    #[serde(default)]
    events: Vec<ActivityEvent>,
}

#[derive(Clone, Debug)]
pub struct ActivityLog {
    path: std::path::PathBuf,
    stored: StoredActivity,
}

impl ActivityLog {
    pub fn load(path: impl AsRef<Path>) -> Self {
        let path = path.as_ref().to_path_buf();
        let stored = std::fs::read_to_string(&path)
            .ok()
            .and_then(|text| serde_json::from_str::<StoredActivity>(&text).ok())
            .unwrap_or_default();
        let mut log = Self { path, stored };
        log.normalize();
        log
    }

    fn normalize(&mut self) {
        self.stored
            .events
            .sort_by_key(|a| std::cmp::Reverse(a.at_unix));
        self.stored.events.truncate(HISTORY_LIMIT);
    }

    pub fn events(&self) -> &[ActivityEvent] {
        &self.stored.events
    }

    pub fn home_events(&self) -> Vec<ActivityEvent> {
        self.stored
            .events
            .iter()
            .take(HOME_EVENT_LIMIT)
            .cloned()
            .collect()
    }

    fn emit(&mut self, now: u64, key: &str, tone: Tone, text: String) {
        // Avoid duplicating the exact same transition if a caller records it
        // twice (for example, an audit event followed by reconciliation).
        if self
            .stored
            .events
            .iter()
            .any(|e| e.key == key && e.text == text && now.saturating_sub(e.at_unix) < 5)
        {
            return;
        }
        self.stored.events.insert(
            0,
            ActivityEvent {
                at_unix: now,
                key: key.to_string(),
                tone,
                text,
            },
        );
        self.stored
            .events
            .sort_by_key(|a| std::cmp::Reverse(a.at_unix));
        self.stored.events.truncate(HISTORY_LIMIT);
    }

    fn emit_container_transition(
        &mut self,
        now: u64,
        name: &str,
        key: &str,
        prev: &str,
        state: &str,
        c: &ContainerFacts,
    ) {
        let intentional_off = matches!(state, "stopped") && !c.expected_running;
        let (tone, text) = match (prev, state) {
            (_, "running") if matches!(prev, "crashed" | "unhealthy" | "stopped") => {
                (Tone::Good, format!("{name} recovered"))
            }
            (_, "running") => (Tone::Good, format!("{name} started")),
            (_, "restarting") => (Tone::Warn, format!("{name} restarting")),
            (_, "unhealthy") => (Tone::Warn, format!("{name} became unhealthy")),
            (_, "crashed") => (Tone::Fire, format!("{name} stopped unexpectedly")),
            (_, "stopped") if intentional_off => {
                (Tone::Good, format!("{name} stopped intentionally"))
            }
            (_, "stopped") => (Tone::Warn, format!("{name} stopped")),
            _ => (Tone::Warn, format!("{name} state changed to {state}")),
        };
        self.emit(now, key, tone, text);
    }

    /// Compare the current snapshot with the previously observed states and
    /// append meaningful transitions. Returns true when anything changed.
    pub fn observe(&mut self, snapshot: &Snapshot, health: &Health, now: u64) -> bool {
        let before_events = self.stored.events.len();
        let before_last = self.stored.last.clone();
        let before_suppress = self.stored.suppress.len();

        // Containers.
        for c in &snapshot.docker.containers {
            if !snapshot.docker.available {
                break;
            }
            let name = if c.name.trim().is_empty() {
                c.container_name.clone()
            } else {
                c.name.clone()
            };
            if name.trim().is_empty() {
                continue;
            }
            let state = container_state_key(c);
            let key = format!("container:{name}");
            let prev = self.stored.last.insert(key.clone(), state.to_string());
            if let Some(prev) = prev {
                if prev == state {
                    // Nothing changed. Clear any stale suppression once the
                    // reconciled state matches it.
                    if self
                        .stored
                        .suppress
                        .get(&key)
                        .map(|s| suppression_matches(s, state))
                        .unwrap_or(false)
                    {
                        self.stored.suppress.remove(&key);
                    }
                } else if let Some(sup) = self.stored.suppress.get(&key).cloned() {
                    if suppression_matches(&sup, state) && now <= sup.until_unix {
                        // A Watchtower action already recorded this transition;
                        // consume the suppression without duplicating it.
                        self.stored.suppress.remove(&key);
                    } else {
                        self.emit_container_transition(now, &name, &key, &prev, state, c);
                    }
                } else {
                    self.emit_container_transition(now, &name, &key, &prev, state, c);
                }
            }

            // HTTP probe transitions for configured services.
            if !c.service_id.is_empty() && c.is_running() {
                if let Some(http) = &c.http {
                    let ok = if http.ok() { "ok" } else { "failed" };
                    let hkey = format!("http:{}", c.service_id);
                    if let Some(hprev) = self.stored.last.insert(hkey.clone(), ok.to_string()) {
                        if hprev != ok {
                            if ok == "failed" {
                                self.emit(
                                    now,
                                    &hkey,
                                    Tone::Warn,
                                    format!("{name} HTTP check failed"),
                                );
                            } else {
                                self.emit(
                                    now,
                                    &hkey,
                                    Tone::Good,
                                    format!("{name} HTTP check recovered"),
                                );
                            }
                        }
                    }
                }
            }
        }

        // Systemd unit failures and recovery.
        if snapshot.systemd.available {
            for unit in &snapshot.systemd.units {
                let failed = unit.state == "failed";
                let state = if failed { "failed" } else { "ok" };
                let key = format!("systemd:{}", unit.unit);
                if let Some(prev) = self.stored.last.insert(key.clone(), state.to_string()) {
                    if prev != state {
                        if failed {
                            self.emit(now, &key, Tone::Fire, format!("{} failed", unit.unit));
                        } else {
                            self.emit(now, &key, Tone::Good, format!("{} recovered", unit.unit));
                        }
                    }
                }
            }
        }

        // Host network interface collector availability (never probe reachability).
        let net_state = if snapshot.network.available {
            "up"
        } else {
            "down"
        };
        if let Some(prev) = self
            .stored
            .last
            .insert("network:throughput".into(), net_state.into())
        {
            if prev != net_state {
                if net_state == "up" {
                    self.emit(
                        now,
                        "network:throughput",
                        Tone::Good,
                        "Network connectivity restored".into(),
                    );
                } else {
                    self.emit(
                        now,
                        "network:throughput",
                        Tone::Warn,
                        "Network connectivity lost".into(),
                    );
                }
            }
        }

        // Backup success timestamp changes / availability transitions.
        let backup_state = match (&snapshot.backup, snapshot.backup.last_success_unix) {
            (b, Some(ts)) if b.available => format!("success:{ts}"),
            (b, _) if !b.configured => "unconfigured".into(),
            (b, _) if !b.available => "unavailable".into(),
            _ => "pending".into(),
        };
        if let Some(prev) = self
            .stored
            .last
            .insert("backup:state".into(), backup_state.clone())
        {
            if prev != backup_state {
                if backup_state.starts_with("success:") {
                    self.emit(
                        now,
                        "backup:state",
                        Tone::Good,
                        "Backup completed successfully".into(),
                    );
                } else if backup_state == "unavailable" {
                    self.emit(
                        now,
                        "backup:state",
                        Tone::Warn,
                        "Backup check unavailable".into(),
                    );
                } else if backup_state == "unconfigured" && prev.starts_with("success:") {
                    self.emit(
                        now,
                        "backup:state",
                        Tone::Stale,
                        "Backup monitoring removed".into(),
                    );
                }
            }
        }

        // Overall host-health tone transitions (the Home verdict).
        let tone_state = health.tone.key();
        if let Some(prev) = self
            .stored
            .last
            .insert("host:tone".into(), tone_state.to_string())
        {
            if prev != tone_state {
                let (tone, text) = match health.tone {
                    Tone::Good => (Tone::Good, "Host status returned to ALL GOOD".to_string()),
                    Tone::Warn => (Tone::Warn, "Host status changed to WARNING".to_string()),
                    Tone::Fire => (Tone::Fire, "Host status changed to ON FIRE".to_string()),
                    Tone::Stale => (Tone::Stale, "Host telemetry went stale".to_string()),
                };
                self.emit(now, "host:tone", tone, text);
            }
        }

        self.normalize();
        before_events != self.stored.events.len()
            || before_last != self.stored.last
            || before_suppress != self.stored.suppress.len()
    }

    pub fn save(&self) -> Result<(), String> {
        let text = serde_json::to_string_pretty(&self.stored)
            .map_err(|e| format!("serialize activity: {e}"))?;
        write_private(&self.path, format!("{text}\n").as_bytes())
    }
}

fn suppression_matches(sup: &Suppression, state: &str) -> bool {
    // A Stop action may reconcile as either "stopped" (intentionally off) or
    // "crashed" (configured auto_start). Both are the same operator action.
    sup.state == state || (sup.state == "stopped" && state == "crashed")
}

fn container_state_key(c: &ContainerFacts) -> &'static str {
    if c.state == "restarting" {
        "restarting"
    } else if c.is_running() {
        if c.health == "unhealthy" {
            "unhealthy"
        } else {
            "running"
        }
    } else if c.is_crashed() {
        "crashed"
    } else {
        "stopped"
    }
}

/// Record a Watchtower-initiated action result in the activity history and
/// suppress the matching state-reconciliation transition.
pub fn record_action(
    cfg: &Config,
    container_name: &str,
    action: ActionKind,
    ok: bool,
    outcome: &str,
    now: u64,
) {
    record_action_at(
        &cfg.activity_path(),
        container_name,
        action,
        ok,
        outcome,
        now,
    );
}

pub fn record_action_at(
    activity_path: &Path,
    container_name: &str,
    action: ActionKind,
    ok: bool,
    outcome: &str,
    now: u64,
) {
    let mut log = ActivityLog::load(activity_path);
    let key = format!("container:{container_name}");
    let (tone, text) = if ok {
        (
            Tone::Good,
            format!("{container_name} {} successfully", action.past_tense()),
        )
    } else {
        (
            Tone::Fire,
            format!("{container_name} {} failed", action.as_str()),
        )
    };
    let _ = outcome;
    log.emit(
        now,
        &format!("action:{container_name}:{}", action.as_str()),
        tone,
        text,
    );
    if ok {
        let expected = match action {
            ActionKind::Stop => "stopped",
            ActionKind::Start | ActionKind::Restart => "running",
            ActionKind::ComposeEdit => "edited",
        };
        log.stored.suppress.insert(
            key,
            Suppression {
                state: expected.to_string(),
                until_unix: now.saturating_add(180),
            },
        );
    }
    let _ = log.save();
}

/// Record a non-container Watchtower event (for example a Compose file save).
pub fn record_note(cfg: &Config, key: &str, tone: Tone, text: String, now: u64) {
    let mut log = ActivityLog::load(cfg.activity_path());
    log.emit(now, key, tone, text);
    let _ = log.save();
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::fixture;
    use crate::logic;

    fn temp_path(tag: &str) -> std::path::PathBuf {
        let n = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or(0);
        std::env::temp_dir().join(format!(
            "watchtower-activity-{tag}-{}-{n}.json",
            std::process::id()
        ))
    }

    #[test]
    fn first_snapshot_fabricates_no_events() {
        let now = 1_800_000_000;
        let snap = fixture::fixture("good", now);
        let cfg = Config::default();
        let health = logic::evaluate(&snap, &cfg, now);
        let mut log = ActivityLog::load(temp_path("first"));
        log.observe(&snap, &health, now);
        assert!(
            log.events().is_empty(),
            "first observation must only baseline: {:?}",
            log.events()
        );
    }

    #[test]
    fn detects_transition_once_and_persists_newest_first() {
        let now = 1_800_000_000;
        let cfg = Config::default();
        let a = fixture::fixture("good", now);
        let health_a = logic::evaluate(&a, &cfg, now);
        let path = temp_path("transition");
        let mut log = ActivityLog::load(&path);
        log.observe(&a, &health_a, now);
        log.save().unwrap();

        let mut b = a.clone();
        b.docker.containers[0].state = "exited".into();
        b.docker.containers[0].health = "none".into();
        let health_b = logic::evaluate(&b, &cfg, now + 5);
        let mut log = ActivityLog::load(&path);
        assert!(log.observe(&b, &health_b, now + 5));
        let count = log.events().len();
        assert!(
            log.events().iter().any(|e| e.text.contains("stopped")),
            "{:?}",
            log.events()
        );
        // Unchanged refresh does not duplicate.
        assert!(!log.observe(&b, &health_b, now + 7));
        assert_eq!(log.events().len(), count);

        // A restart creates a newer event at the front.
        let mut c = b.clone();
        c.docker.containers[0].state = "running".into();
        c.docker.containers[0].health = "healthy".into();
        let health_c = logic::evaluate(&c, &cfg, now + 9);
        log.observe(&c, &health_c, now + 9);
        assert!(log.events()[0].at_unix == now + 9);
        for pair in log.events().windows(2) {
            assert!(pair[0].at_unix >= pair[1].at_unix, "newest first");
        }
    }

    #[test]
    fn home_events_are_bounded_to_four_and_corrupt_file_is_ignored() {
        let path = temp_path("corrupt");
        let mut log = ActivityLog::load(&path);
        for i in 0..10 {
            log.emit(100 + i, &format!("k{i}"), Tone::Good, format!("event {i}"));
        }
        assert_eq!(log.home_events().len(), 4);
        log.save().unwrap();
        std::fs::write(&path, "{not json").unwrap();
        let loaded = ActivityLog::load(&path);
        assert!(loaded.events().is_empty());
        let _ = std::fs::remove_file(&path);
    }

    #[test]
    fn action_event_suppresses_duplicate_reconciliation_event() {
        let now = 1_800_000_000;
        let cfg = Config::default();
        let path = temp_path("suppress");
        let a = fixture::fixture("good", now);
        let health_a = logic::evaluate(&a, &cfg, now);
        let mut log = ActivityLog::load(&path);
        log.observe(&a, &health_a, now);
        log.save().unwrap();
        record_action_at(
            &path,
            "n8n",
            ActionKind::Stop,
            true,
            "off · by you",
            now + 1,
        );
        let events_after_action = ActivityLog::load(&path).events().len();
        assert!(events_after_action >= 1);
        let mut b = a.clone();
        if let Some(c) = b.docker.containers.iter_mut().find(|c| c.name == "n8n") {
            c.state = "exited".into();
        }
        let health_b = logic::evaluate(&b, &cfg, now + 2);
        let mut log = ActivityLog::load(&path);
        let before = log.events().len();
        log.observe(&b, &health_b, now + 2);
        assert_eq!(
            log.events().len(),
            before,
            "reconciliation must not duplicate the action event: {:?}",
            log.events()
        );
        let _ = std::fs::remove_file(&path);
    }
}
