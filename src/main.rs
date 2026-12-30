//! `watchtower` command line entry point.

use std::fs;
use std::path::PathBuf;
use std::process::exit;
use watchtower::baseline::{self, Baseline};
use watchtower::collector::{self, Collector};
use watchtower::config::{self, Config};
use watchtower::report;
use watchtower::server;
use watchtower::tui::{self, TuiOptions};
use watchtower::util::now_unix;
use watchtower::VERSION;

#[derive(Debug)]
struct Cli {
    command: Option<String>,
    rest: Vec<String>,
    config: Option<PathBuf>,
    no_splash: bool,
    no_art: bool,
    no_color: bool,
    reduced_motion: bool,
    json: bool,
    force: bool,
    tail: usize,
    bind: Option<String>,
    help: bool,
    version: bool,
}

impl Default for Cli {
    fn default() -> Self {
        Self {
            command: None,
            rest: Vec::new(),
            config: None,
            no_splash: false,
            no_art: false,
            no_color: false,
            reduced_motion: false,
            json: false,
            force: false,
            tail: 50,
            bind: None,
            help: false,
            version: false,
        }
    }
}

fn usage_error(msg: &str) -> ! {
    eprintln!("watchtower: {msg}");
    eprintln!("Try 'watchtower --help' for usage.");
    exit(2);
}

fn fail(msg: &str) -> ! {
    eprintln!("watchtower: {msg}");
    exit(1);
}

fn parse_args<I: IntoIterator<Item = String>>(iter: I) -> Cli {
    let mut cli = Cli::default();
    let mut tokens = iter.into_iter();
    while let Some(arg) = tokens.next() {
        match arg.as_str() {
            "-h" | "--help" => cli.help = true,
            "-V" | "--version" => cli.version = true,
            "--no-splash" => cli.no_splash = true,
            "--no-art" => cli.no_art = true,
            "--no-color" => cli.no_color = true,
            "--reduced-motion" => cli.reduced_motion = true,
            "--json" => cli.json = true,
            "--force" => cli.force = true,
            "--config" => {
                let value = tokens
                    .next()
                    .unwrap_or_else(|| usage_error("--config requires a path"));
                cli.config = Some(PathBuf::from(value));
            }
            "--bind" => {
                let value = tokens
                    .next()
                    .unwrap_or_else(|| usage_error("--bind requires ADDRESS:PORT"));
                cli.bind = Some(value);
            }
            "--tail" => {
                let value = tokens
                    .next()
                    .unwrap_or_else(|| usage_error("--tail requires a number"));
                cli.tail = value
                    .parse::<usize>()
                    .unwrap_or_else(|_| usage_error("--tail expects a positive integer"));
                if cli.tail == 0 {
                    cli.tail = 1;
                }
            }
            other if other.starts_with("--config=") => {
                cli.config = Some(PathBuf::from(&other["--config=".len()..]));
            }
            other if other.starts_with("--bind=") => {
                cli.bind = Some(other["--bind=".len()..].to_string());
            }
            other if other.starts_with("--tail=") => {
                cli.tail = other["--tail=".len()..]
                    .parse::<usize>()
                    .unwrap_or_else(|_| usage_error("--tail expects a positive integer"))
                    .max(1);
            }
            "--" => {
                for rest in tokens.by_ref() {
                    if cli.command.is_none() {
                        cli.command = Some(rest);
                    } else {
                        cli.rest.push(rest);
                    }
                }
            }
            other if other.starts_with('-') && other != "-" => {
                usage_error(&format!("unknown option '{other}'"));
            }
            positional => {
                if cli.command.is_none() {
                    cli.command = Some(positional.to_string());
                } else {
                    cli.rest.push(positional.to_string());
                }
            }
        }
    }
    cli
}

fn help_text() -> String {
    format!(
        "watchtower {VERSION} · local-first terminal watchtower for Linux hosts

USAGE
  watchtower [OPTIONS]                 full-screen TUI on a terminal, plain report otherwise
  watchtower snapshot [--json]         one-shot collection report (never animates)
  watchtower serve                     read-only loopback JSON API (default 127.0.0.1:8787)
  watchtower config init [--force]     write the default TOML config
  watchtower config path               print the config file path in use
  watchtower baseline init|accept|show manage the listening-port and login-session baseline
  watchtower audit [--tail N] [--json] read the service-action audit log

OPTIONS
  --config PATH          config file (default: $WATCHTOWER_CONFIG or $XDG_CONFIG_HOME/watchtower/watchtower.toml)
  --no-splash            skip the startup splash
  --no-art               omit the splash logo/wordmark art and scene; show compact text
  --no-color             disable SGR color (also honored from NO_COLOR)
  --reduced-motion       hold scene animation still (also WATCHTOWER_REDUCED_MOTION, NO_MOTION)
  --json                 with snapshot/audit, emit JSON
  --tail N               audit records to show (default 50)
  --bind ADDR            with serve, loopback address only (e.g. 127.0.0.1:8787)
  --force                with config init, overwrite an existing file
  -h, --help             show this help
  -V, --version          print version

TUI KEYS
  1 / 2 / 3   home, services, security      Tab / Shift-Tab   cycle views
  Up/Down j/k scroll (Services: select row) PgUp/PgDn Home/End  page or jump
  R refresh now     O audit log     ? help     P pause motion     Q quit
  A action menu (Services)     Enter choose     Y confirm     any other key cancels

SAFETY
  Service actions are disabled by default. They require [actions].enabled = true and
  allow_actions = true on a Docker entry or systemd_enabled = true under [actions]
  for interactive sudo. Operations are confirmed with Y, verified, and written to a
  JSONL audit log. Stale heartbeats pause actions.
"
    )
}

fn config_path(cli: &Cli) -> PathBuf {
    cli.config
        .clone()
        .unwrap_or_else(config::default_config_path)
}

fn load_config(cli: &Cli) -> Config {
    let path = config_path(cli);
    Config::load(&path).unwrap_or_else(|e| fail(&e))
}

fn stdout_is_tty() -> bool {
    unsafe { libc::isatty(1) == 1 }
}

fn stdin_is_tty() -> bool {
    unsafe { libc::isatty(0) == 1 }
}

fn env_flag(names: &[&str]) -> bool {
    for name in names {
        if let Ok(value) = std::env::var(name) {
            let v = value.trim().to_ascii_lowercase();
            if !v.is_empty() && v != "0" && v != "false" && v != "no" {
                return true;
            }
        }
    }
    false
}

fn cmd_config_init(cli: &Cli) -> ! {
    let path = config_path(cli);
    if path.exists() && !cli.force {
        fail(&format!(
            "{} already exists; use --force to overwrite it",
            path.display()
        ));
    }
    if let Some(parent) = path.parent() {
        if let Err(e) = fs::create_dir_all(parent) {
            fail(&format!("cannot create {}: {e}", parent.display()));
        }
    }
    let text = Config::default().sample_toml();
    if let Err(e) = baseline::write_private(&path, text.as_bytes()) {
        fail(&format!("cannot write {}: {e}", path.display()));
    }
    // Prove the generated file parses before reporting success.
    if let Err(e) = Config::load(&path) {
        fail(&format!("generated config failed validation: {e}"));
    }
    println!("wrote {}", path.display());
    println!("service actions are disabled by default; edit [actions] and [[services]] to opt in");
    exit(0);
}

fn cmd_baseline(cli: &Cli, cfg: &Config, sub: Option<&str>) {
    let path = cfg.baseline_path();
    let now = now_unix();
    match sub {
        Some("show") => match Baseline::load(&path) {
            Ok(None) => println!("no baseline recorded yet at {}", path.display()),
            Ok(Some(base)) => {
                println!("baseline: {}", path.display());
                match serde_json::to_string_pretty(&base) {
                    Ok(json) => println!("{json}"),
                    Err(e) => fail(&e.to_string()),
                }
            }
            Err(e) => fail(&e),
        },
        Some("init") => {
            if path.exists() && !cli.force {
                fail(&format!(
                    "baseline already exists at {}; use `watchtower baseline accept` to accept current ports and sessions",
                    path.display()
                ));
            }
            match collector::accept_baseline_now(cfg, now) {
                Ok(base) => {
                    println!(
                        "initialized baseline: {} ports, {} sessions recorded in {}",
                        base.ports.len(),
                        base.sessions.len(),
                        path.display()
                    );
                }
                Err(e) => fail(&e),
            }
        }
        Some("accept") => match collector::accept_baseline_now(cfg, now) {
            Ok(base) => {
                println!(
                    "accepted baseline: {} ports, {} sessions recorded in {}",
                    base.ports.len(),
                    base.sessions.len(),
                    path.display()
                );
            }
            Err(e) => fail(&e),
        },
        _ => usage_error("baseline expects one of: init, accept, show"),
    }
}

fn cmd_audit(cli: &Cli, cfg: &Config) {
    if cli.json {
        match report::audit_response(cfg, cli.tail) {
            Ok(resp) => match serde_json::to_string_pretty(&resp) {
                Ok(json) => println!("{json}"),
                Err(e) => fail(&e.to_string()),
            },
            Err(e) => fail(&e),
        }
    } else {
        match report::audit_plain(cfg, cli.tail) {
            Ok(text) => print!("{text}"),
            Err(e) => fail(&e),
        }
    }
}

fn cmd_snapshot(cli: &Cli, cfg: Config) {
    let now = now_unix();
    let mut collector = Collector::new(cfg.clone());
    let snap = collector.collect(now);
    if cli.json {
        let report = report::build_report(&snap, &cfg, now);
        match serde_json::to_string_pretty(&report) {
            Ok(json) => println!("{json}"),
            Err(e) => fail(&e.to_string()),
        }
    } else {
        print!("{}", report::plain_report(&snap, &cfg, now,));
    }
}

fn cmd_serve(cli: &Cli, cfg: Config) {
    let collector = Collector::new(cfg.clone());
    if let Err(e) = server::serve(collector, cfg, cli.bind.as_deref()) {
        fail(&e);
    }
}

fn cmd_tui_or_report(cli: &Cli, cfg: Config) {
    let interactive = !cli.json && stdout_is_tty() && stdin_is_tty();
    if !interactive {
        cmd_snapshot(cli, cfg);
        return;
    }
    let opts = TuiOptions {
        config_path: config_path(cli),
        no_splash: cli.no_splash,
        no_art: cli.no_art,
        no_color: cli.no_color,
        reduced_motion: cli.reduced_motion
            || env_flag(&[
                "WATCHTOWER_REDUCED_MOTION",
                "NO_MOTION",
                "PREFERS_REDUCED_MOTION",
            ]),
    };
    let collector = Collector::new(cfg);
    if let Err(e) = tui::run(collector, opts) {
        fail(&e);
    }
}

fn main() {
    let cli = parse_args(std::env::args().skip(1));
    if cli.version {
        println!("watchtower {VERSION}");
        return;
    }
    if cli.help || matches!(cli.command.as_deref(), Some("help")) {
        print!("{}", help_text());
        return;
    }
    match cli.command.as_deref() {
        None => {
            let cfg = load_config(&cli);
            cmd_tui_or_report(&cli, cfg);
        }
        Some("snapshot") => {
            if !cli.rest.is_empty() {
                usage_error("snapshot takes no positional arguments");
            }
            let cfg = load_config(&cli);
            cmd_snapshot(&cli, cfg);
        }
        Some("serve") => {
            if !cli.rest.is_empty() {
                usage_error("serve takes no positional arguments");
            }
            let cfg = load_config(&cli);
            cmd_serve(&cli, cfg);
        }
        Some("config") => match cli.rest.first().map(String::as_str) {
            Some("path") => println!("{}", config_path(&cli).display()),
            Some("init") => cmd_config_init(&cli),
            Some(other) => usage_error(&format!(
                "unknown config subcommand '{other}' (expected init or path)"
            )),
            None => usage_error("config expects a subcommand: init or path"),
        },
        Some("baseline") => {
            if cli.rest.len() > 1 {
                usage_error("baseline takes one subcommand: init, accept or show");
            }
            let cfg = load_config(&cli);
            cmd_baseline(&cli, &cfg, cli.rest.first().map(String::as_str));
        }
        Some("audit") => {
            if !cli.rest.is_empty() {
                usage_error("audit takes no positional arguments");
            }
            let cfg = load_config(&cli);
            cmd_audit(&cli, &cfg);
        }
        Some(other) => usage_error(&format!("unknown command '{other}'")),
    }
}
