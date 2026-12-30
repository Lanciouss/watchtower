//! Test-only snapshots for deterministic health and layout assertions.

use crate::model::*;

pub fn fixture(state: &str, now: u64) -> Snapshot {
    match state {
        "warn" => warn(now),
        "fire" => fire(now),
        "stale" => stale(now),
        _ => good(now),
    }
}

#[allow(clippy::too_many_arguments)]
fn svc(
    id: &str,
    state: &str,
    health: &str,
    restarts: u32,
    cpu: f64,
    mem_mib: u64,
    http_code: Option<u16>,
    http_ms: Option<u64>,
    expected_running: bool,
    optional: bool,
    critical: bool,
    allow_actions: bool,
) -> ContainerFacts {
    let ports = match id {
        "n8n" => vec!["127.0.0.1:5678->5678/tcp".to_string()],
        "ollama" => vec!["127.0.0.1:11434->11434/tcp".to_string()],
        "chromadb" => vec!["127.0.0.1:8000->8000/tcp".to_string()],
        "searxng" => vec!["127.0.0.1:8080->8080/tcp".to_string()],
        "portainer" => vec!["127.0.0.1:9000->9000/tcp".to_string()],
        "paperless" => vec!["127.0.0.1:8001->8000/tcp".to_string()],
        _ => Vec::new(),
    };
    let compose = if id == "portainer" {
        None
    } else {
        Some(ComposeInfo {
            project: "watchtower".into(),
            service: id.into(),
            working_dir: Some("/srv/watchtower".into()),
            config_files: vec!["/srv/watchtower/docker-compose.yml".into()],
        })
    };
    ContainerFacts {
        service_id: id.into(),
        name: id.into(),
        container_name: id.into(),
        container_id: Some(format!("fixture-{id}")),
        image: format!("ghcr.io/example/{id}:latest"),
        state: state.into(),
        health: health.into(),
        restarts,
        cpu_pct: if state == "running" { Some(cpu) } else { None },
        mem_bytes: if state == "running" {
            Some(mem_mib * 1_048_576)
        } else {
            None
        },
        http: http_code.map(|c| HttpProbe {
            status_code: Some(c),
            latency_ms: http_ms,
            error: None,
        }),
        expected_running,
        optional,
        critical,
        allow_actions,
        ports,
        networks: vec!["watchtower".into()],
        compose,
    }
}

fn base_containers() -> Vec<ContainerFacts> {
    vec![
        svc(
            "n8n",
            "running",
            "healthy",
            0,
            1.2,
            380,
            Some(200),
            Some(42),
            true,
            false,
            true,
            true,
        ),
        svc(
            "ollama",
            "running",
            "healthy",
            0,
            0.4,
            1126,
            Some(200),
            Some(18),
            true,
            false,
            true,
            true,
        ),
        svc(
            "chromadb",
            "running",
            "healthy",
            0,
            0.8,
            260,
            Some(200),
            Some(11),
            true,
            false,
            false,
            true,
        ),
        svc(
            "searxng",
            "running",
            "healthy",
            0,
            0.2,
            180,
            Some(200),
            Some(24),
            true,
            false,
            false,
            true,
        ),
        svc(
            "portainer",
            "running",
            "healthy",
            0,
            0.1,
            74,
            Some(200),
            Some(9),
            true,
            false,
            false,
            false,
        ),
        svc(
            "odysseus",
            "running",
            "healthy",
            0,
            0.6,
            210,
            Some(200),
            Some(31),
            true,
            false,
            false,
            true,
        ),
        svc(
            "paperless",
            "exited",
            "none",
            0,
            0.0,
            0,
            None,
            None,
            false,
            true,
            false,
            true,
        ),
    ]
}

fn base_ports() -> Vec<PortFacts> {
    vec![
        port(22, "tcp", "0.0.0.0", Some("sshd"), false),
        port(80, "tcp", "0.0.0.0", Some("caddy"), false),
        port(443, "tcp", "0.0.0.0", Some("caddy"), false),
        port(5678, "tcp", "127.0.0.1", Some("n8n"), false),
        port(8000, "tcp", "127.0.0.1", Some("chromadb"), false),
        port(8080, "tcp", "127.0.0.1", Some("searxng"), false),
        port(9000, "tcp", "127.0.0.1", Some("portainer"), false),
        port(11434, "tcp", "127.0.0.1", Some("ollama"), false),
    ]
}

fn port(port: u16, protocol: &str, bind: &str, process: Option<&str>, is_new: bool) -> PortFacts {
    PortFacts {
        port,
        protocol: protocol.into(),
        bind: bind.into(),
        process: process.map(str::to_string),
        is_new,
    }
}

fn base_security() -> SecurityFacts {
    SecurityFacts {
        ssh_available: true,
        ssh_failed_24h: Some(3),
        ssh_failed_7d: Some(21),
        ssh_last_ip: Some("203.0.113.24".into()),
        sessions_available: true,
        sessions: vec![SessionFacts {
            user: "seaf".into(),
            terminal: "tty1".into(),
            remote: None,
            since: "08:12".into(),
            is_new: false,
        }],
        ufw_available: true,
        ufw_blocks_24h: Some(0),
        ports_available: true,
        ports: base_ports(),
        failed_units_available: true,
        failed_units: vec![],
        error_logs_available: true,
        error_logs_24h: Some(2),
        error_logs_7d_avg: Some(2.0),
        smart_available: true,
        smart_devices: vec![SmartDevice {
            device: "/dev/sda".into(),
            passed: Some(true),
            note: Some("fixture SMART fixture".into()),
        }],
        updates_available: true,
        updates_pending: Some(0),
        reboot_required_available: true,
        reboot_required: false,
        ..Default::default()
    }
}

fn good(now: u64) -> Snapshot {
    Snapshot {
        schema: SCHEMA_VERSION,
        seq: 1,
        hostname: "fixture-watchtower".into(),
        collected_at_unix: now,
        uptime_secs: Some(12 * 86_400 + 4 * 3600 + 37 * 60),
        cpu: CpuFacts {
            pct: Some(14.0),
            cores: Some(4),
            load1: Some(0.42),
            load5: Some(0.38),
            load15: Some(0.31),
            temp_c: Some(41.0),
            error: None,
        },
        memory: MemoryFacts {
            ram_total_bytes: Some(32 * 1_073_741_824),
            ram_used_bytes: Some(9_900_000_000),
            ram_pct: Some(31.0),
            swap_total_bytes: Some(8 * 1_073_741_824),
            swap_used_bytes: Some(0),
            swap_pct: Some(0.0),
            error: None,
        },
        gpu: GpuFacts {
            available: true,
            reason: None,
            utilization_pct: Some(8.0),
            vram_used_bytes: Some(2_150_000_000),
            vram_total_bytes: Some(12 * 1_073_741_824),
            temp_c: Some(38.0),
            power_w: Some(34.0),
            fan_pct: Some(28.0),
        },
        disks: vec![
            disk("/", "fixture-root", 42.0),
            disk("/srv", "fixture-srv", 61.0),
        ],
        network: NetworkFacts {
            available: true,
            reason: None,
            down_bps: 1_888_744,
            up_bps: 419_430,
            down_spark: vec![
                210, 310, 280, 200, 410, 330, 220, 300, 400, 290, 230, 310, 330, 210, 390, 300,
            ],
            up_spark: vec![
                40, 60, 55, 45, 95, 60, 40, 50, 90, 70, 45, 50, 65, 45, 60, 55,
            ],
            probe: ProbeFacts {
                available: true,
                reason: None,
                target: "1.1.1.1".into(),
                sent: 20,
                received: 20,
                failed: 0,
                timed_out: 0,
                loss_pct: Some(0.0),
                latency_ms: Some(18),
                last_sample_unix: Some(now.saturating_sub(2)),
            },
        },
        docker: DockerFacts {
            enabled: true,
            available: true,
            reason: None,
            containers: base_containers(),
        },
        ollama: OllamaFacts {
            enabled: true,
            available: true,
            reason: None,
            vram_used_bytes: Some(5_700_000_000),
            vram_total_bytes: Some(12 * 1_073_741_824),
            response_ms: Some(18),
            models: vec![
                OllamaModel {
                    name: "llama3.1:8b".into(),
                    size_bytes: 5_400_000_000,
                    size_vram_bytes: 5_400_000_000,
                    loaded_since_unix: Some(now.saturating_sub(2 * 3600 + 18 * 60)),
                },
                OllamaModel {
                    name: "nomic-embed-text".into(),
                    size_bytes: 300_000_000,
                    size_vram_bytes: 300_000_000,
                    loaded_since_unix: Some(now.saturating_sub(5 * 3600 + 2 * 60)),
                },
            ],
        },
        n8n: N8nFacts {
            enabled: true,
            available: true,
            reason: None,
            failed: 0,
            stuck: 0,
            last_success_unix: Some(now.saturating_sub(14 * 60)),
            workflow: Some("Daily digest".into()),
            window_hours: 24,
            stuck_after_mins: 30,
        },
        ngrok: NgrokFacts {
            enabled: true,
            available: true,
            reason: None,
            tunnels: 1,
            requests: Some(200),
            errors: Some(0),
            note: Some("no request errors in 24h".into()),
        },
        security: base_security(),
        backup: BackupFacts {
            configured: true,
            available: true,
            path: Some("/srv/backups/daily.tar".into()),
            last_success_unix: Some(now.saturating_sub(3 * 3600)),
            error: None,
        },
        activity: vec![
            ActivityEvent {
                at_unix: now.saturating_sub(2 * 60),
                key: "action:n8n:restart".into(),
                tone: Tone::Good,
                text: "n8n restarted successfully".into(),
            },
            ActivityEvent {
                at_unix: now.saturating_sub(14 * 60),
                key: "container:ollama".into(),
                tone: Tone::Good,
                text: "ollama container stopped intentionally".into(),
            },
            ActivityEvent {
                at_unix: now.saturating_sub(38 * 60),
                key: "network:throughput".into(),
                tone: Tone::Good,
                text: "Network connectivity restored".into(),
            },
            ActivityEvent {
                at_unix: now.saturating_sub(52 * 60),
                key: "backup:state".into(),
                tone: Tone::Good,
                text: "Backup completed successfully".into(),
            },
        ],
        systemd: SystemdFacts {
            available: true,
            reason: None,
            units: base_systemd(),
        },
    }
}

fn base_systemd() -> Vec<SystemdUnit> {
    let unit = |u: &str, state: &str, enabled: &str, description: &str| SystemdUnit {
        unit: u.into(),
        state: state.into(),
        enabled: enabled.into(),
        description: description.into(),
    };
    vec![
        unit(
            "ssh.service",
            "active",
            "enabled",
            "OpenBSD Secure Shell server",
        ),
        unit(
            "cron.service",
            "active",
            "enabled",
            "Regular background program processing daemon",
        ),
        unit(
            "docker.service",
            "active",
            "enabled",
            "Docker Application Container Engine",
        ),
        unit(
            "systemd-journald.service",
            "active",
            "static",
            "Journal Service",
        ),
        unit(
            "ollama.service",
            "active",
            "enabled",
            "Ollama local model server",
        ),
        unit(
            "nginx.service",
            "active",
            "enabled",
            "A high performance web server",
        ),
        unit(
            "systemd-networkd.service",
            "inactive",
            "disabled",
            "Network Configuration",
        ),
        unit(
            "apt-daily.service",
            "inactive",
            "static",
            "Daily apt download activities",
        ),
        unit(
            "old-printer.service",
            "inactive",
            "masked",
            "Legacy printer spooler",
        ),
        unit(
            "backup-verify.service",
            "inactive",
            "disabled",
            "Verify nightly backups",
        ),
    ]
}

fn disk(mount: &str, device: &str, pct: f64) -> DiskFacts {
    let total = if mount == "/" {
        45 * 1_073_741_824
    } else {
        184 * 1_073_741_824
    };
    DiskFacts {
        mount: mount.into(),
        device: device.into(),
        total_bytes: total,
        used_bytes: (total as f64 * pct / 100.0) as u64,
        pct,
    }
}

fn warn(now: u64) -> Snapshot {
    let mut s = good(now);
    s.seq = 2;
    s.cpu.pct = Some(74.0);
    s.cpu.load1 = Some(3.42);
    s.memory.ram_pct = Some(77.0);
    s.memory.ram_used_bytes = Some(26_000_000_000);
    s.memory.swap_pct = Some(64.0);
    s.memory.swap_used_bytes = Some(5_500_000_000);
    s.gpu.utilization_pct = Some(86.0);
    s.disks[0].pct = 84.0;
    s.disks[1].pct = 81.0;
    s.ollama.vram_used_bytes = Some(10_440_000_000);
    s.ollama.vram_total_bytes = Some(12 * 1_073_741_824);
    s.ollama.response_ms = Some(420);
    s.ngrok.errors = Some(4);
    s.ngrok.requests = Some(200);
    s.ngrok.note = Some("request errors elevated".into());
    s.backup.last_success_unix = Some(now.saturating_sub(26 * 3600));
    if let Some(c) = s
        .docker
        .containers
        .iter_mut()
        .find(|c| c.service_id == "searxng")
    {
        c.restarts = 1;
    }
    s.security.ssh_failed_24h = Some(15);
    s.security.failed_units = vec!["backup-verify.service".into()];
    if let Some(u) = s
        .systemd
        .units
        .iter_mut()
        .find(|u| u.unit == "backup-verify.service")
    {
        u.state = "failed".into();
    }
    s.security.ports[0].is_new = false;
    s
}

fn fire(now: u64) -> Snapshot {
    let mut s = warn(now);
    s.seq = 3;
    s.cpu.pct = Some(94.0);
    s.cpu.load1 = Some(11.8);
    s.gpu.utilization_pct = Some(96.0);
    s.memory.ram_pct = Some(89.0);
    s.memory.ram_used_bytes = Some(30_000_000_000);
    s.memory.swap_pct = Some(88.0);
    s.disks[0].pct = 97.0;
    s.ollama.vram_used_bytes = Some(11_400_000_000);
    s.ollama.vram_total_bytes = Some(12 * 1_073_741_824);
    s.ngrok.errors = Some(30);
    s.ngrok.requests = Some(200);
    s.ngrok.note = Some("30 request errors in the last 200 requests".into());
    s.n8n.last_success_unix = Some(now.saturating_sub(4 * 3600));
    s.backup.last_success_unix = Some(now.saturating_sub(51 * 3600));
    for c in &mut s.docker.containers {
        match c.service_id.as_str() {
            "n8n" => {
                c.health = "unhealthy".into();
                c.restarts = 2;
                c.http = Some(HttpProbe {
                    status_code: Some(502),
                    latency_ms: Some(3000),
                    error: None,
                });
            }
            "odysseus" => {
                c.state = "exited".into();
                c.health = "unavailable".into();
                c.restarts = 1;
                c.cpu_pct = None;
                c.mem_bytes = None;
                c.http = Some(HttpProbe {
                    status_code: None,
                    latency_ms: None,
                    error: Some("connection refused".into()),
                });
            }
            "searxng" => c.restarts = 1,
            _ => {}
        }
    }
    s.security.sessions = vec![
        SessionFacts {
            user: "seaf".into(),
            terminal: "tty1".into(),
            remote: None,
            since: "08:12".into(),
            is_new: false,
        },
        SessionFacts {
            user: "root".into(),
            terminal: "pts/2".into(),
            remote: Some("198.51.100.77".into()),
            since: "12:04".into(),
            is_new: true,
        },
        SessionFacts {
            user: "deploy".into(),
            terminal: "pts/4".into(),
            remote: Some("203.0.113.24".into()),
            since: "11:47".into(),
            is_new: true,
        },
    ];
    s.security
        .ports
        .push(port(3000, "tcp", "0.0.0.0", Some("node"), true));
    s.security.failed_units = vec!["docker.service".into()];
    if let Some(u) = s
        .systemd
        .units
        .iter_mut()
        .find(|u| u.unit == "docker.service")
    {
        u.state = "failed".into();
    }
    s.security.reboot_required = true;
    s.security.smart_devices[0].passed = Some(false);
    s.security.updates_pending = Some(4);
    s
}

fn stale(now: u64) -> Snapshot {
    let mut s = good(now.saturating_sub(94));
    s.seq = 4;
    s
}
