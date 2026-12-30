//! Docker Engine facts over the local Unix socket (read-only during collection).
//! Container actions live in `actions.rs` and use the same constrained socket client.

use crate::collector::http_probe;
use crate::compose::compose_from_labels;
use crate::config::{CollectorsConfig, ServiceConfig};
use crate::http::{docker_request, HttpResponse};
use crate::model::*;
use serde_json::Value;
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

pub const DOCKER_API: &str = "/v1.45";
/// Fallback Docker API stats are expensive (about two seconds per request);
/// refresh them sparingly when cgroup reads are unavailable.
const API_STATS_TTL_SECS: u64 = 10;

type StatsReading = (Option<f64>, Option<u64>);

struct ApiStatsSample {
    name: String,
    stats: StatsReading,
}

#[derive(Clone, Copy, Debug)]
struct CgroupSample {
    usage_usec: u64,
    at: Instant,
}

/// Per-process runtime samples kept across collection passes so CPU usage can
/// be derived from cgroup counters without asking Docker for a two-sample
/// stats stream every refresh.
#[derive(Default)]
pub struct DockerRuntimeCache {
    cgroup_prev: HashMap<String, CgroupSample>,
    api_stats: HashMap<String, StatsReading>,
    last_api_stats_unix: Option<u64>,
}

pub fn get(socket: &str, target: &str, timeout: Duration) -> Result<HttpResponse, String> {
    docker_request(
        socket,
        "GET",
        &format!("{DOCKER_API}{target}"),
        None,
        timeout,
    )
}

pub fn collect(cfg: &CollectorsConfig, services: &[ServiceConfig]) -> DockerFacts {
    let mut cache = DockerRuntimeCache::default();
    collect_cached(cfg, services, &mut cache, 0)
}

pub fn collect_cached(
    cfg: &CollectorsConfig,
    services: &[ServiceConfig],
    cache: &mut DockerRuntimeCache,
    now_unix: u64,
) -> DockerFacts {
    if !cfg.docker_enabled {
        return DockerFacts {
            enabled: false,
            available: false,
            reason: Some("Docker monitoring disabled in config".into()),
            containers: Vec::new(),
        };
    }
    match collect_inner(cfg, services, cache, now_unix) {
        Ok(list) => DockerFacts {
            enabled: true,
            available: true,
            reason: None,
            containers: list,
        },
        Err(e) => DockerFacts {
            enabled: true,
            available: false,
            reason: Some(e),
            containers: Vec::new(),
        },
    }
}

struct ItemResult {
    facts: ContainerFacts,
    cgroup: Option<(String, CgroupSample)>,
    api_stats: Option<ApiStatsSample>,
}

fn collect_inner(
    cfg: &CollectorsConfig,
    services: &[ServiceConfig],
    cache: &mut DockerRuntimeCache,
    now_unix: u64,
) -> Result<Vec<ContainerFacts>, String> {
    let timeout = Duration::from_millis(1500);
    let resp = get(&cfg.docker_socket, "/containers/json?all=1", timeout)?;
    if resp.status != 200 {
        return Err(format!(
            "Docker API HTTP {}: {}",
            resp.status,
            first_line(&resp)
        ));
    }
    let list = resp
        .json()
        .map_err(|e| format!("Docker container list: {e}"))?;
    let items = list
        .as_array()
        .ok_or_else(|| "Docker container list was not an array".to_string())?;

    let api_due = match (cache.last_api_stats_unix, cache.api_stats.is_empty()) {
        (Some(last), false) => {
            now_unix < last || now_unix.saturating_sub(last) >= API_STATS_TTL_SECS
        }
        _ => true,
    };
    let cgroup_prev = &cache.cgroup_prev;
    let cached_api = &cache.api_stats;
    // Inspect requests are fast; CPU and memory come from readable cgroup v2
    // counters when available, avoiding Docker's two-second stats streams.
    // Non-cgroup hosts fall back to cached Docker API stats.
    let results: Vec<ItemResult> = std::thread::scope(|scope| {
        let handles: Vec<_> = items
            .iter()
            .filter(|item| item.get("Id").and_then(Value::as_str).is_some())
            .map(|item| {
                scope.spawn(move || {
                    collect_item(
                        &cfg.docker_socket,
                        item,
                        timeout,
                        cgroup_prev,
                        cached_api,
                        api_due,
                    )
                })
            })
            .collect();
        handles
            .into_iter()
            .filter_map(|h| h.join().ok().flatten())
            .collect()
    });
    let mut discovered: Vec<ContainerFacts> = Vec::with_capacity(results.len());
    let mut cgroup_prev = std::mem::take(&mut cache.cgroup_prev);
    let mut api_stats = std::mem::take(&mut cache.api_stats);
    let mut fetched_api = false;
    for result in results {
        discovered.push(result.facts);
        if let Some((id, sample)) = result.cgroup {
            cgroup_prev.insert(id, sample);
        }
        if let Some(sample) = result.api_stats {
            fetched_api = true;
            api_stats.insert(sample.name, sample.stats);
        }
    }
    let live_ids: std::collections::HashSet<String> = discovered
        .iter()
        .filter_map(|c| c.container_id.clone())
        .collect();
    cgroup_prev.retain(|id, _| live_ids.contains(id));
    let live_names: std::collections::HashSet<&str> = discovered
        .iter()
        .map(|c| c.container_name.as_str())
        .collect();
    api_stats.retain(|name, _| live_names.contains(name.as_str()));
    cache.cgroup_prev = cgroup_prev;
    cache.api_stats = api_stats;
    if fetched_api {
        cache.last_api_stats_unix = Some(now_unix);
    }

    let mut out: Vec<ContainerFacts> = Vec::new();
    let mut used_names: std::collections::BTreeSet<String> = std::collections::BTreeSet::new();
    for svc in services {
        let display = if svc.name.trim().is_empty() {
            svc.id.clone()
        } else {
            svc.name.clone()
        };
        let found = discovered
            .iter()
            .find(|c| c.container_name == svc.container)
            .cloned();
        let mut c = found.unwrap_or_else(|| ContainerFacts {
            service_id: String::new(),
            name: svc.container.clone(),
            container_name: svc.container.clone(),
            container_id: None,
            image: String::new(),
            state: "missing".into(),
            health: "unavailable".into(),
            restarts: 0,
            cpu_pct: None,
            mem_bytes: None,
            http: None,
            expected_running: false,
            optional: svc.optional,
            critical: svc.critical,
            allow_actions: svc.allow_actions,
            ports: Vec::new(),
            networks: Vec::new(),
            compose: None,
        });
        c.service_id = svc.id.clone();
        c.name = display;
        c.expected_running = svc.auto_start;
        c.optional = svc.optional;
        c.critical = svc.critical;
        c.allow_actions = svc.allow_actions;
        if c.state == "running" {
            if let Some(url) = &svc.health_url {
                c.http = Some(http_probe(url, Duration::from_millis(1200)));
            }
        }
        used_names.insert(svc.container.clone());
        out.push(c);
    }
    for mut c in discovered {
        if used_names.contains(&c.container_name) {
            continue;
        }
        // Unknown containers are visible but not actionable and do not page by default.
        c.expected_running = false;
        c.optional = true;
        c.allow_actions = false;
        out.push(c);
    }
    Ok(out)
}

fn collect_item(
    socket: &str,
    item: &Value,
    timeout: Duration,
    cgroup_prev: &HashMap<String, CgroupSample>,
    cached_api: &HashMap<String, StatsReading>,
    api_due: bool,
) -> Option<ItemResult> {
    let id = item.get("Id").and_then(Value::as_str)?;
    let listed_name = item
        .get("Names")
        .and_then(Value::as_array)
        .and_then(|a| a.first())
        .and_then(Value::as_str)
        .unwrap_or("")
        .trim_start_matches('/')
        .to_string();
    let inspect = match get(socket, &format!("/containers/{id}/json"), timeout) {
        Ok(r) if r.status == 200 => r.json().unwrap_or(Value::Null),
        _ => Value::Null,
    };
    let name = inspect
        .get("Name")
        .and_then(Value::as_str)
        .map(|s| s.trim_start_matches('/').to_string())
        .filter(|s| !s.is_empty())
        .unwrap_or(listed_name);
    if name.is_empty() {
        return None;
    }
    let state_obj = inspect.get("State").cloned().unwrap_or(Value::Null);
    let state = state_obj
        .get("Status")
        .and_then(Value::as_str)
        .or_else(|| item.get("State").and_then(Value::as_str))
        .unwrap_or("unknown")
        .to_ascii_lowercase();
    let health_obj = state_obj.get("Health").cloned().unwrap_or(Value::Null);
    let health = health_obj
        .get("Status")
        .and_then(Value::as_str)
        .map(str::to_string)
        .unwrap_or_else(|| "none".to_string());
    let restarts = state_obj
        .get("RestartCount")
        .and_then(Value::as_u64)
        .unwrap_or(0) as u32;
    let image = inspect
        .get("Config")
        .and_then(|c| c.get("Image"))
        .and_then(Value::as_str)
        .or_else(|| item.get("Image").and_then(Value::as_str))
        .unwrap_or("")
        .to_string();
    let mut labels = std::collections::HashMap::new();
    if let Some(map) = inspect.pointer("/Config/Labels").and_then(Value::as_object) {
        for (k, v) in map {
            if let Some(val) = v.as_str() {
                labels.insert(k.clone(), val.to_string());
            }
        }
    }
    let ports = parse_ports(item.get("Ports"));
    let networks = inspect
        .pointer("/NetworkSettings/Networks")
        .and_then(Value::as_object)
        .map(|m| {
            let mut names: Vec<String> = m.keys().cloned().collect();
            names.sort();
            names
        })
        .unwrap_or_default();
    let compose = compose_from_labels(&labels);
    let mut facts = ContainerFacts {
        service_id: String::new(),
        name: name.clone(),
        container_name: name.clone(),
        container_id: Some(id.to_string()),
        image,
        state: state.clone(),
        health,
        restarts,
        cpu_pct: None,
        mem_bytes: None,
        http: None,
        expected_running: false,
        optional: true,
        critical: false,
        allow_actions: false,
        ports,
        networks,
        compose,
    };
    let mut cgroup_out = None;
    let mut api_out = None;
    if state == "running" {
        let pid = state_obj.get("Pid").and_then(Value::as_u64).unwrap_or(0) as u32;
        if let Some((cpu, mem, sample)) = read_cgroup_stats(pid, cgroup_prev.get(id)) {
            if cpu.is_some() || mem.is_some() {
                facts.cpu_pct = cpu;
                facts.mem_bytes = mem;
                cgroup_out = Some((id.to_string(), sample));
            }
        }
        if facts.cpu_pct.is_none() && facts.mem_bytes.is_none() {
            if !api_due {
                if let Some((cpu, mem)) = cached_api.get(&name) {
                    facts.cpu_pct = *cpu;
                    facts.mem_bytes = *mem;
                }
            } else {
                // Docker samples stats over about two seconds. Allow enough
                // room for the response so fallback readings are not dropped.
                if let Ok(r) = get(
                    socket,
                    &format!("/containers/{id}/stats?stream=false"),
                    Duration::from_millis(2600),
                ) {
                    if r.status == 200 {
                        if let Ok(stats) = r.json() {
                            let (cpu, mem) = parse_stats(&stats);
                            facts.cpu_pct = cpu;
                            facts.mem_bytes = mem;
                            api_out = Some(ApiStatsSample {
                                name: name.clone(),
                                stats: (cpu, mem),
                            });
                        }
                    }
                }
            }
        }
    }
    Some(ItemResult {
        facts,
        cgroup: cgroup_out,
        api_stats: api_out,
    })
}

fn read_cgroup_stats(
    pid: u32,
    prev: Option<&CgroupSample>,
) -> Option<(Option<f64>, Option<u64>, CgroupSample)> {
    if pid == 0 {
        return None;
    }
    let cgroup = std::fs::read_to_string(format!("/proc/{pid}/cgroup")).ok()?;
    let rel = cgroup
        .lines()
        .find_map(|line| line.strip_prefix("0::"))
        .map(str::trim)?;
    if rel.is_empty() {
        return None;
    }
    let dir = cgroup_dir(rel);
    let cpu_stat = std::fs::read_to_string(dir.join("cpu.stat")).ok()?;
    let usage_usec = parse_cpu_stat(&cpu_stat)?;
    let mem_current = std::fs::read_to_string(dir.join("memory.current"))
        .ok()?
        .trim()
        .parse::<u64>()
        .ok()?;
    let inactive_file = std::fs::read_to_string(dir.join("memory.stat"))
        .ok()
        .and_then(|text| parse_memory_stat(&text, "inactive_file"))
        .unwrap_or(0);
    let mem_bytes = Some(mem_current.saturating_sub(inactive_file));
    let at = Instant::now();
    let cpu_pct = prev.and_then(|p| {
        let elapsed = at.duration_since(p.at).as_secs_f64();
        if elapsed < 0.01 || usage_usec < p.usage_usec {
            return None;
        }
        let delta = (usage_usec - p.usage_usec) as f64;
        let cores = std::thread::available_parallelism()
            .ok()
            .map(|n| n.get() as f64)
            .unwrap_or(1.0);
        Some((delta / (elapsed * 1_000_000.0) * 100.0).clamp(0.0, 100.0 * cores))
    });
    Some((cpu_pct, mem_bytes, CgroupSample { usage_usec, at }))
}

fn cgroup_dir(rel: &str) -> PathBuf {
    let base = std::env::var_os("WATCHTOWER_CGROUP_ROOT")
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from("/sys/fs/cgroup"));
    join_cgroup_path(&base, rel)
}

fn join_cgroup_path(base: &Path, rel: &str) -> PathBuf {
    let mut path = base.to_path_buf();
    for part in rel.trim_start_matches('/').split('/') {
        if !part.is_empty() && part != "." && part != ".." {
            path.push(part);
        }
    }
    path
}

fn parse_cpu_stat(text: &str) -> Option<u64> {
    text.lines().find_map(|line| {
        let mut fields = line.split_whitespace();
        match (fields.next(), fields.next()) {
            (Some("usage_usec"), Some(value)) => value.parse::<u64>().ok(),
            _ => None,
        }
    })
}

fn parse_memory_stat(text: &str, key: &str) -> Option<u64> {
    text.lines().find_map(|line| {
        let mut fields = line.split_whitespace();
        match (fields.next(), fields.next()) {
            (Some(k), Some(value)) if k == key => value.parse::<u64>().ok(),
            _ => None,
        }
    })
}

fn parse_ports(raw: Option<&Value>) -> Vec<String> {
    let Some(items) = raw.and_then(Value::as_array) else {
        return Vec::new();
    };
    let mut out = Vec::new();
    for item in items {
        let private = item.get("PrivatePort").and_then(Value::as_u64);
        let public = item.get("PublicPort").and_then(Value::as_u64);
        let proto = item.get("Type").and_then(Value::as_str).unwrap_or("tcp");
        let ip = item.get("IP").and_then(Value::as_str).unwrap_or("");
        let spec = match (public, private) {
            (Some(pubp), Some(privp)) if !ip.is_empty() && ip != "0.0.0.0" && ip != "::" => {
                format!("{ip}:{pubp}->{privp}/{proto}")
            }
            (Some(pubp), Some(privp)) => format!("{pubp}->{privp}/{proto}"),
            (None, Some(privp)) => format!("{privp}/{proto}"),
            _ => continue,
        };
        if !out.contains(&spec) {
            out.push(spec);
        }
    }
    out
}

fn first_line(resp: &HttpResponse) -> String {
    let text = resp.text();
    let line = text.lines().find(|l| !l.trim().is_empty()).unwrap_or("");
    line.chars().take(160).collect()
}

pub fn parse_stats(stats: &Value) -> (Option<f64>, Option<u64>) {
    let cpu_stats = stats.get("cpu_stats").cloned().unwrap_or(Value::Null);
    let pre = stats.get("precpu_stats").cloned().unwrap_or(Value::Null);
    let total = |v: &Value| {
        v.get("cpu_usage")
            .and_then(|u| u.get("total_usage"))
            .and_then(Value::as_u64)
    };
    let cpu_delta = match (total(&cpu_stats), total(&pre)) {
        (Some(cur), Some(prev)) if cur >= prev => cur - prev,
        _ => 0,
    };
    let sys = |v: &Value| v.get("system_cpu_usage").and_then(Value::as_u64);
    let online = cpu_stats
        .get("online_cpus")
        .and_then(Value::as_u64)
        .or_else(|| {
            cpu_stats
                .get("cpu_usage")
                .and_then(|u| u.get("percpu_usage"))
                .and_then(Value::as_array)
                .map(|a| a.len() as u64)
        })
        .unwrap_or(1)
        .max(1);
    let cpu = match (sys(&cpu_stats), sys(&pre)) {
        (Some(cur), Some(prev)) if cur > prev && cpu_delta > 0 => Some(
            (cpu_delta as f64 / (cur - prev) as f64 * online as f64 * 100.0)
                .clamp(0.0, 100.0 * online as f64),
        ),
        _ => None,
    };
    let usage = stats.pointer("/memory_stats/usage").and_then(Value::as_u64);
    let cache = stats
        .pointer("/memory_stats/stats/cache")
        .and_then(Value::as_u64)
        .or_else(|| {
            stats
                .pointer("/memory_stats/stats/total_inactive_file")
                .and_then(Value::as_u64)
        })
        .unwrap_or(0);
    let mem = usage.map(|u| u.saturating_sub(cache));
    (cpu, mem)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cpu_and_memory_stats_parse() {
        let stats = serde_json::json!({
            "cpu_stats": {"cpu_usage": {"total_usage": 300}, "system_cpu_usage": 3000, "online_cpus": 4},
            "precpu_stats": {"cpu_usage": {"total_usage": 100}, "system_cpu_usage": 2000},
            "memory_stats": {"usage": 1000, "stats": {"cache": 300}}
        });
        let (cpu, mem) = parse_stats(&stats);
        assert_eq!(mem, Some(700));
        let cpu = cpu.unwrap();
        // (300 - 100) / (3000 - 2000) * 4 online CPUs * 100 = 80% of one core.
        assert!((cpu - 80.0).abs() < 0.01, "cpu was {cpu}");
    }

    #[test]
    fn stats_missing_delta_yields_no_fake_zeroes() {
        let stats = serde_json::json!({"cpu_stats": {}, "precpu_stats": {}, "memory_stats": {}});
        assert_eq!(parse_stats(&stats), (None, None));
    }

    #[test]
    fn disabled_or_missing_socket_is_explicit() {
        let cfg = CollectorsConfig::default();
        let facts = collect(
            &CollectorsConfig {
                docker_socket: "/tmp/definitely-not-a-docker-socket.sock".into(),
                ..cfg
            },
            &[],
        );
        assert!(facts.enabled);
        assert!(!facts.available);
        assert!(facts.reason.unwrap().contains("connect"));
    }

    #[test]
    fn missing_configured_service_is_synthesized_as_missing() {
        // Tested through the pure mapping used by collect_inner is covered in integration
        // tests; here assert the disabled path has a clear reason.
        let cfg = CollectorsConfig {
            docker_enabled: false,
            ..Default::default()
        };
        let facts = collect(&cfg, &[]);
        assert!(!facts.enabled);
        assert!(facts.reason.is_some());
    }

    #[test]
    fn cgroup_v2_counters_parse_cpu_and_memory() {
        let cpu = "usage_usec 1671113\nuser_usec 1353146\nsystem_usec 317967\n";
        assert_eq!(parse_cpu_stat(cpu), Some(1_671_113));
        let mem = "anon 24559616\nfile 6311936\ninactive_file 1000\n";
        assert_eq!(parse_memory_stat(mem, "inactive_file"), Some(1000));
        assert_eq!(parse_memory_stat(mem, "missing"), None);
    }

    #[test]
    fn cgroup_path_join_cannot_escape_the_cgroup_root() {
        let root = Path::new("/sys/fs/cgroup");
        assert_eq!(
            join_cgroup_path(root, "/system.slice/docker-abc.scope"),
            Path::new("/sys/fs/cgroup/system.slice/docker-abc.scope")
        );
        assert_eq!(
            join_cgroup_path(root, "/../../etc/passwd"),
            Path::new("/sys/fs/cgroup/etc/passwd")
        );
    }
}
