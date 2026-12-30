//! Read-only systemd service inventory collection and filtering.
//!
//! Merges `systemctl list-unit-files --type=service` (enabled state) with
//! `systemctl list-units --type=service --all` (runtime state and description).
//! No privileged or mutating service operations are exposed.

use crate::collector::command::run;
use crate::config::Config;
use crate::model::{SystemdFacts, SystemdUnit};
use std::collections::BTreeMap;
use std::time::Duration;

const SYSTEMD_TIMEOUT: Duration = Duration::from_millis(3000);

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum SystemdFilter {
    #[default]
    All,
    Active,
    Inactive,
    Failed,
}

impl SystemdFilter {
    pub fn label(self) -> &'static str {
        match self {
            SystemdFilter::All => "All",
            SystemdFilter::Active => "Active",
            SystemdFilter::Inactive => "Inactive",
            SystemdFilter::Failed => "Failed",
        }
    }

    pub fn next(self) -> Self {
        match self {
            SystemdFilter::All => SystemdFilter::Active,
            SystemdFilter::Active => SystemdFilter::Inactive,
            SystemdFilter::Inactive => SystemdFilter::Failed,
            SystemdFilter::Failed => SystemdFilter::All,
        }
    }

    pub fn matches(self, state: &str) -> bool {
        let s = state.to_ascii_lowercase();
        match self {
            SystemdFilter::All => true,
            SystemdFilter::Active => matches!(s.as_str(), "active" | "activating" | "reloading"),
            SystemdFilter::Inactive => matches!(
                s.as_str(),
                "inactive" | "deactivating" | "dead" | "unknown" | ""
            ),
            SystemdFilter::Failed => s == "failed",
        }
    }
}

pub fn filter_units<'a>(
    facts: &'a SystemdFacts,
    query: &str,
    filter: SystemdFilter,
) -> Vec<&'a SystemdUnit> {
    let q = query.trim().to_ascii_lowercase();
    facts
        .units
        .iter()
        .filter(|u| filter.matches(&u.state))
        .filter(|u| {
            q.is_empty()
                || u.unit.to_ascii_lowercase().contains(&q)
                || u.description.to_ascii_lowercase().contains(&q)
        })
        .collect()
}

pub fn collect_systemd(_cfg: &Config) -> SystemdFacts {
    let files = run(
        "systemctl",
        &[
            "list-unit-files",
            "--type=service",
            "--no-legend",
            "--no-pager",
        ],
        SYSTEMD_TIMEOUT,
    );
    let units = run(
        "systemctl",
        &[
            "list-units",
            "--type=service",
            "--all",
            "--no-legend",
            "--no-pager",
            "--plain",
        ],
        SYSTEMD_TIMEOUT,
    );

    let (file_map, file_err) = match &files {
        Ok(out) if out.success => (parse_unit_files(&out.stdout), None),
        Ok(out) => (BTreeMap::new(), Some(out.first_error())),
        Err(e) => (BTreeMap::new(), Some(e.clone())),
    };
    let (runtime, unit_err) = match &units {
        Ok(out) if out.success => (parse_units(&out.stdout), None),
        Ok(out) => (Vec::new(), Some(out.first_error())),
        Err(e) => (Vec::new(), Some(e.clone())),
    };

    if file_err.is_some() && unit_err.is_some() {
        return SystemdFacts {
            available: false,
            reason: Some(
                unit_err
                    .or(file_err)
                    .unwrap_or_else(|| "systemctl unavailable".into()),
            ),
            units: Vec::new(),
        };
    }

    let merged = merge_units(&file_map, runtime);
    SystemdFacts {
        available: true,
        reason: None,
        units: merged,
    }
}

pub fn parse_unit_files(text: &str) -> BTreeMap<String, String> {
    let mut map = BTreeMap::new();
    for line in text.lines() {
        let line = line.trim();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        let mut cols = line.split_whitespace();
        let Some(unit) = cols.next() else { continue };
        if !is_service_unit(unit) {
            continue;
        }
        let state = cols.next().unwrap_or("unknown").to_string();
        map.insert(unit.to_string(), state);
    }
    map
}

pub fn parse_units(text: &str) -> Vec<SystemdUnit> {
    let mut out = Vec::new();
    for line in text.lines() {
        let line = line.trim();
        if line.is_empty() || line == "0 loaded units listed." || line.starts_with("To show all") {
            continue;
        }
        let tokens: Vec<&str> = line.split_whitespace().collect();
        let Some(unit_idx) = tokens.iter().position(|t| is_service_unit(t)) else {
            continue;
        };
        let unit = tokens[unit_idx];
        if unit == "UNIT" {
            continue;
        }
        // UNIT LOAD ACTIVE SUB DESCRIPTION
        if tokens.len() <= unit_idx + 3 {
            continue;
        }
        let active = tokens[unit_idx + 2];
        let sub = tokens[unit_idx + 3];
        let state = if sub == "failed" || active == "failed" {
            "failed".to_string()
        } else {
            active.to_string()
        };
        let description = if tokens.len() > unit_idx + 4 {
            tokens[unit_idx + 4..].join(" ")
        } else {
            String::new()
        };
        out.push(SystemdUnit {
            unit: unit.to_string(),
            state,
            enabled: String::new(),
            description,
        });
    }
    out
}

fn is_service_unit(token: &str) -> bool {
    token.ends_with(".service") && token != "UNIT"
}

pub fn merge_units(
    files: &BTreeMap<String, String>,
    runtime: Vec<SystemdUnit>,
) -> Vec<SystemdUnit> {
    let mut by_unit: BTreeMap<String, SystemdUnit> = BTreeMap::new();
    for (unit, enabled) in files {
        by_unit.insert(
            unit.clone(),
            SystemdUnit {
                unit: unit.clone(),
                state: "unknown".into(),
                enabled: enabled.clone(),
                description: String::new(),
            },
        );
    }
    for r in runtime {
        let entry = by_unit
            .entry(r.unit.clone())
            .or_insert_with(|| SystemdUnit {
                unit: r.unit.clone(),
                state: r.state.clone(),
                enabled: "—".into(),
                description: r.description.clone(),
            });
        entry.state = r.state;
        if !r.description.is_empty() {
            entry.description = r.description;
        }
        if entry.enabled.is_empty() {
            entry.enabled = "—".into();
        }
    }
    by_unit.into_values().collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_unit_files_and_runtime_units_and_merges() {
        let files = parse_unit_files(
            "ssh.service enabled enabled\ncron.service static -\nold.service masked masked\n",
        );
        assert_eq!(files.get("ssh.service").unwrap(), "enabled");
        assert_eq!(files.get("cron.service").unwrap(), "static");
        let runtime = parse_units(
            "● ssh.service loaded active running OpenBSD Secure Shell server\n\
             ● cron.service loaded inactive dead Regular background program processing daemon\n\
             failed.service loaded failed failed Broken unit\n\
             runtime-only.service loaded active exited Runtime only service\n",
        );
        assert_eq!(runtime.len(), 4);
        assert_eq!(runtime[2].state, "failed");
        assert_eq!(runtime[0].description, "OpenBSD Secure Shell server");
        let merged = merge_units(&files, runtime);
        let names: Vec<&str> = merged.iter().map(|u| u.unit.as_str()).collect();
        assert!(
            names.contains(&"old.service"),
            "unit-files-only unit included"
        );
        assert!(
            names.contains(&"runtime-only.service"),
            "runtime-only unit included"
        );
        let ssh = merged.iter().find(|u| u.unit == "ssh.service").unwrap();
        assert_eq!(ssh.state, "active");
        assert_eq!(ssh.enabled, "enabled");
        let cron = merged.iter().find(|u| u.unit == "cron.service").unwrap();
        assert_eq!(cron.state, "inactive");
        assert_eq!(cron.enabled, "static");
        let runtime_only = merged
            .iter()
            .find(|u| u.unit == "runtime-only.service")
            .unwrap();
        assert_eq!(runtime_only.enabled, "—");
    }

    #[test]
    fn search_and_filters_cover_whole_inventory() {
        let facts = SystemdFacts {
            available: true,
            reason: None,
            units: vec![
                SystemdUnit {
                    unit: "ssh.service".into(),
                    state: "active".into(),
                    enabled: "enabled".into(),
                    description: "OpenBSD Secure Shell server".into(),
                },
                SystemdUnit {
                    unit: "cron.service".into(),
                    state: "inactive".into(),
                    enabled: "static".into(),
                    description: "Background daemon".into(),
                },
                SystemdUnit {
                    unit: "broken.service".into(),
                    state: "failed".into(),
                    enabled: "enabled".into(),
                    description: "Broken unit".into(),
                },
            ],
        };
        assert_eq!(filter_units(&facts, "", SystemdFilter::All).len(), 3);
        assert_eq!(filter_units(&facts, "", SystemdFilter::Active).len(), 1);
        assert_eq!(filter_units(&facts, "", SystemdFilter::Inactive).len(), 1);
        assert_eq!(filter_units(&facts, "", SystemdFilter::Failed).len(), 1);
        assert_eq!(filter_units(&facts, "daemon", SystemdFilter::All).len(), 1);
        assert_eq!(filter_units(&facts, "SSH", SystemdFilter::All).len(), 1);
        assert_eq!(filter_units(&facts, "zhz", SystemdFilter::All).len(), 0);
        assert_eq!(SystemdFilter::All.next(), SystemdFilter::Active);
        assert_eq!(SystemdFilter::Failed.next(), SystemdFilter::All);
    }

    #[test]
    fn missing_systemd_is_reported_unavailable_not_invented() {
        // A config flag cannot create units; the collector either returns a
        // real inventory or an explicit unavailable state.
        let facts = collect_systemd(&Config::default());
        if !facts.available {
            assert!(facts.reason.is_some());
            assert!(facts.units.is_empty());
        }
    }
}
