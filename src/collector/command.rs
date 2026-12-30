//! Bounded, read-only subprocess helper. No shell is ever invoked.

use std::io::Read;
use std::process::{Command, Stdio};
use std::thread;
use std::time::{Duration, Instant};

#[derive(Clone, Debug)]
pub struct CommandOutput {
    pub success: bool,
    pub code: Option<i32>,
    pub stdout: String,
    pub stderr: String,
}

impl CommandOutput {
    pub fn first_error(&self) -> String {
        let text = if !self.stderr.trim().is_empty() {
            &self.stderr
        } else {
            &self.stdout
        };
        let line = text
            .lines()
            .map(str::trim)
            .find(|l| !l.is_empty())
            .unwrap_or("command failed");
        let mut s = line.chars().take(160).collect::<String>();
        if let Some(code) = self.code {
            s.push_str(&format!(" (exit {code})"));
        }
        s
    }
}

/// Run a fixed local command with a hard timeout. Arguments are fixed vectors,
/// never operator-supplied shell fragments.
pub fn run(program: &str, args: &[&str], timeout: Duration) -> Result<CommandOutput, String> {
    let mut child = Command::new(program)
        .args(args)
        .env("LC_ALL", "C")
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|e| match e.kind() {
            std::io::ErrorKind::NotFound => format!("{program} not installed"),
            std::io::ErrorKind::PermissionDenied => format!("{program} permission denied"),
            _ => format!("{program} failed to start: {e}"),
        })?;
    let mut stdout_pipe = child.stdout.take();
    let mut stderr_pipe = child.stderr.take();
    let out_thread = thread::spawn(move || {
        let mut buf = Vec::new();
        if let Some(p) = stdout_pipe.as_mut() {
            let _ = p.read_to_end(&mut buf);
        }
        buf
    });
    let err_thread = thread::spawn(move || {
        let mut buf = Vec::new();
        if let Some(p) = stderr_pipe.as_mut() {
            let _ = p.read_to_end(&mut buf);
        }
        buf
    });
    let started = Instant::now();
    let mut timed_out = false;
    let status = loop {
        match child.try_wait() {
            Ok(Some(status)) => break Some(status),
            Ok(None) => {
                if started.elapsed() >= timeout {
                    let _ = child.kill();
                    timed_out = true;
                    break child.wait().ok();
                }
                thread::sleep(Duration::from_millis(8));
            }
            Err(_) => break None,
        }
    };
    let out = out_thread.join().unwrap_or_default();
    let err = err_thread.join().unwrap_or_default();
    if timed_out {
        return Err(format!(
            "{program} timed out after {} ms",
            timeout.as_millis()
        ));
    }
    let code = status.and_then(|s| s.code());
    Ok(CommandOutput {
        success: status.map(|s| s.success()).unwrap_or(false),
        code,
        stdout: String::from_utf8_lossy(&out).into_owned(),
        stderr: String::from_utf8_lossy(&err).into_owned(),
    })
}

pub fn require_success(output: CommandOutput) -> Result<String, String> {
    if output.success {
        Ok(output.stdout)
    } else {
        Err(output.first_error())
    }
}
