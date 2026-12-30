//! End-to-end CLI checks against the compiled `watchtower` binary.
//! Every test runs in its own temporary XDG config/state sandbox and never
//! touches the real host config, baseline, audit log, Docker or systemd.

use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::PathBuf;
use std::process::{Command, Output, Stdio};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};

static COUNTER: AtomicUsize = AtomicUsize::new(0);

const BIN: &str = env!("CARGO_BIN_EXE_watchtower");

struct Sandbox {
    root: PathBuf,
}

impl Sandbox {
    fn new(tag: &str) -> Self {
        let n = COUNTER.fetch_add(1, Ordering::Relaxed);
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or(0);
        let root = std::env::temp_dir().join(format!(
            "watchtower-it-{tag}-{}-{n}-{nanos}",
            std::process::id()
        ));
        fs::create_dir_all(&root).expect("create sandbox");
        Self { root }
    }

    fn config_home(&self) -> PathBuf {
        self.root.join("config")
    }

    fn state_home(&self) -> PathBuf {
        self.root.join("state")
    }

    fn config_file(&self) -> PathBuf {
        self.config_home().join("watchtower/watchtower.toml")
    }

    fn cmd(&self, args: &[&str]) -> Command {
        let mut c = Command::new(BIN);
        c.args(args)
            .env("XDG_CONFIG_HOME", self.config_home())
            .env("XDG_STATE_HOME", self.state_home())
            .env("NO_COLOR", "1")
            .env_remove("WATCHTOWER_CONFIG")
            .stdin(Stdio::null());
        c
    }

    fn run(&self, args: &[&str]) -> Output {
        self.cmd(args).output().expect("run watchtower")
    }
}

impl Drop for Sandbox {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.root);
    }
}

fn stdout(out: &Output) -> String {
    String::from_utf8_lossy(&out.stdout).to_string()
}

fn stderr(out: &Output) -> String {
    String::from_utf8_lossy(&out.stderr).to_string()
}

#[test]
fn version_and_help_describe_the_cli() {
    let sb = Sandbox::new("help");
    let v = sb.run(&["--version"]);
    assert!(v.status.success());
    assert_eq!(
        stdout(&v).trim(),
        format!("watchtower {}", env!("CARGO_PKG_VERSION"))
    );

    let h = sb.run(&["--help"]);
    assert!(h.status.success());
    let text = stdout(&h);
    for needle in [
        "USAGE",
        "watchtower snapshot",
        "watchtower serve",
        "watchtower config init",
        "watchtower baseline",
        "--no-splash",
        "--reduced-motion",
        "Service actions are disabled by default",
    ] {
        assert!(text.contains(needle), "help missing {needle}:\n{text}");
    }
}

#[test]
fn snapshot_json_has_documented_shape_and_roundtrips() {
    let sb = Sandbox::new("json");
    let out = sb.run(&["snapshot", "--json"]);
    assert!(out.status.success(), "stderr: {}", stderr(&out));
    let value: serde_json::Value = serde_json::from_slice(&out.stdout).expect("valid JSON");
    for key in ["schema", "generated_at_unix", "snapshot", "health"] {
        assert!(value.get(key).is_some(), "missing top-level key {key}");
    }
    assert_eq!(value["schema"], 2);
    let report: watchtower::report::Report = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!(report.snapshot.hostname, watchtower::collector::hostname());
    assert!(value["snapshot"]["docker"]["containers"].is_array());
}

#[test]
fn config_init_and_path_work_in_temp_xdg() {
    let sb = Sandbox::new("config");
    let path_out = sb.run(&["config", "path"]);
    assert!(path_out.status.success());
    let expected = sb.config_file();
    assert_eq!(stdout(&path_out).trim(), expected.display().to_string());

    let init = sb.run(&["config", "init"]);
    assert!(init.status.success(), "stderr: {}", stderr(&init));
    assert!(stdout(&init).contains("wrote"));
    assert!(expected.exists());
    let mode = fs::metadata(&expected).unwrap().permissions().mode() & 0o777;
    assert_eq!(mode, 0o600, "config should be private to the operator");
    let text = fs::read_to_string(&expected).unwrap();
    assert!(text.contains("[actions]"));
    assert!(text.contains("enabled = false"));
    assert!(text.contains("[thresholds]"));
    assert!(text.contains("services = []"));

    // Refuses to clobber without --force.
    let again = sb.run(&["config", "init"]);
    assert!(!again.status.success());
    assert!(stderr(&again).contains("already exists"));
    let forced = sb.run(&["config", "init", "--force"]);
    assert!(forced.status.success(), "stderr: {}", stderr(&forced));

    // --config overrides the XDG path for both init and path.
    let custom = sb.root.join("custom.toml");
    let custom_str = custom.to_str().unwrap();
    let custom_path = sb.run(&["--config", custom_str, "config", "path"]);
    assert_eq!(stdout(&custom_path).trim(), custom_str);
    let custom_init = sb.run(&["--config", custom_str, "config", "init"]);
    assert!(
        custom_init.status.success(),
        "stderr: {}",
        stderr(&custom_init)
    );
    assert!(custom.exists());
}

#[test]
fn serve_refuses_non_loopback_bind_addresses() {
    let sb = Sandbox::new("serve");
    for bind in ["0.0.0.0:8787", "192.168.1.10:8787", "[::]:8787"] {
        let out = sb.run(&["serve", "--bind", bind]);
        assert!(!out.status.success(), "bind {bind} must be refused");
        assert!(
            stderr(&out).contains("loopback-only"),
            "stderr for {bind}: {}",
            stderr(&out)
        );
    }
}

#[test]
fn audit_and_baseline_use_the_temp_state_dir() {
    let sb = Sandbox::new("state");
    let audit = sb.run(&["audit"]);
    assert!(audit.status.success(), "stderr: {}", stderr(&audit));
    let text = stdout(&audit);
    assert!(text.contains("No service actions recorded"));
    assert!(text.contains("audit.log"));

    let audit_json = sb.run(&["audit", "--json", "--tail", "5"]);
    assert!(audit_json.status.success());
    let value: serde_json::Value = serde_json::from_slice(&audit_json.stdout).expect("audit JSON");
    assert_eq!(value["schema"], 1);
    assert!(value["records"].as_array().unwrap().is_empty());

    let show_missing = sb.run(&["baseline", "show"]);
    assert!(show_missing.status.success());
    assert!(stdout(&show_missing).contains("no baseline recorded yet"));

    let accept = sb.run(&["baseline", "accept"]);
    assert!(accept.status.success(), "stderr: {}", stderr(&accept));
    let accept_text = stdout(&accept);
    assert!(accept_text.contains("accepted baseline"));
    assert!(accept_text.contains("ports"));
    let baseline_path = sb.state_home().join("watchtower/baseline.json");
    assert!(baseline_path.exists());
    let baseline: watchtower::baseline::Baseline =
        serde_json::from_str(&fs::read_to_string(&baseline_path).unwrap()).unwrap();
    assert!(
        !baseline.ports.is_empty(),
        "the container has listening sockets"
    );
    // A second init without --force must not silently overwrite the baseline.
    let init_again = sb.run(&["baseline", "init"]);
    assert!(!init_again.status.success());
    assert!(stderr(&init_again).contains("already exists"));
}

#[test]
fn live_non_tty_invocation_is_a_plain_live_report() {
    let sb = Sandbox::new("live");
    let out = sb.run(&[]);
    assert!(out.status.success(), "stderr: {}", stderr(&out));
    let text = stdout(&out);
    assert!(
        !text.contains('\u{1b}'),
        "live plain report must not emit ANSI"
    );
    assert!(
        text.contains("MODE: LIVE - collected from this host"),
        "{text}"
    );
    assert!(text.contains("STATUS: "), "{text}");
    assert!(text.contains("HOME"));
    assert!(text.contains("SERVICES"));
    assert!(text.contains("SECURITY & MAINTENANCE"));
}

#[test]
fn usage_errors_exit_with_code_two() {
    let sb = Sandbox::new("usage");
    let bad_opt = sb.run(&["--definitely-not-a-flag"]);
    assert_eq!(bad_opt.status.code(), Some(2));
    assert!(stderr(&bad_opt).contains("unknown option"));
    let bad_cmd = sb.run(&["explode"]);
    assert_eq!(bad_cmd.status.code(), Some(2));
    assert!(stderr(&bad_cmd).contains("unknown command"));
}

#[test]
fn example_config_matches_the_generated_default_and_keeps_actions_off() {
    let example = fs::read_to_string(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/examples/watchtower.toml"
    ))
    .expect("examples/watchtower.toml");
    let generated = watchtower::config::Config::default().sample_toml();
    assert_eq!(
        example, generated,
        "examples/watchtower.toml drifted from `watchtower config init` output"
    );
    let parsed: watchtower::config::Config = toml::from_str(&example).expect("valid example TOML");
    assert!(
        !parsed.actions.enabled,
        "example config must keep actions off"
    );
    assert_eq!(parsed.refresh_secs, 2);
    assert_eq!(parsed.thresholds.stale_after_secs, 30);
    assert!(parsed.services.is_empty());
}
