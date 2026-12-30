//! Docker Compose metadata, explicit-path authorization, backup, validation,
//! diffing, and safe commit. Saving a Compose file never restarts containers.

use crate::baseline::write_private;
use crate::collector::command::run;
use crate::config::{expand_tilde, Config};
use crate::model::ComposeInfo;
use std::collections::HashMap;
use std::fs;
use std::os::unix::fs::{OpenOptionsExt, PermissionsExt};
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

pub fn compose_from_labels(labels: &HashMap<String, String>) -> Option<ComposeInfo> {
    let project = labels
        .get("com.docker.compose.project")
        .cloned()
        .unwrap_or_default();
    let service = labels
        .get("com.docker.compose.service")
        .cloned()
        .unwrap_or_default();
    if project.trim().is_empty() && service.trim().is_empty() {
        return None;
    }
    let working_dir = labels
        .get("com.docker.compose.project.working_dir")
        .filter(|s| !s.trim().is_empty())
        .cloned();
    let config_files = labels
        .get("com.docker.compose.project.config_files")
        .map(|raw| {
            raw.split(',')
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(str::to_string)
                .collect::<Vec<_>>()
        })
        .unwrap_or_default();
    Some(ComposeInfo {
        project,
        service,
        working_dir,
        config_files,
    })
}

fn authorized_roots(cfg: &Config) -> Result<Vec<PathBuf>, String> {
    let roots = cfg
        .compose_edit_roots
        .iter()
        .map(|r| r.trim())
        .filter(|r| !r.is_empty())
        .map(expand_tilde)
        .collect::<Vec<_>>();
    if roots.is_empty() {
        return Err(
            "read-only: no Compose edit roots authorized ([compose_edit_roots] is empty)".into(),
        );
    }
    Ok(roots)
}

pub fn authorize_file(cfg: &Config, raw_path: &Path) -> Result<PathBuf, String> {
    let roots = authorized_roots(cfg)?;
    let resolved = fs::canonicalize(raw_path)
        .map_err(|e| format!("cannot resolve {}: {e}", raw_path.display()))?;
    if !resolved.is_file() {
        return Err(format!("{} is not a regular file", resolved.display()));
    }
    let mut last_err = None;
    for root in roots {
        match fs::canonicalize(&root) {
            Ok(root_canon) => {
                if resolved.starts_with(&root_canon) {
                    return Ok(resolved);
                }
            }
            Err(e) => last_err = Some(format!("root {}: {e}", root.display())),
        }
    }
    let detail = last_err.map(|e| format!(" ({e})")).unwrap_or_default();
    Err(format!(
        "path {} is outside the authorized compose_edit_roots{detail}",
        resolved.display()
    ))
}

/// Resolve the Compose project's configuration file from real Docker labels,
/// then validate the effective (symlink-resolved) path is inside an explicitly
/// authorized directory. No name guessing is performed.
pub fn resolve_compose_file(cfg: &Config, info: &ComposeInfo) -> Result<PathBuf, String> {
    let first = info
        .config_files
        .iter()
        .map(|s| s.trim())
        .find(|s| !s.is_empty())
        .ok_or_else(|| {
            "no Compose configuration file path is recorded in container labels".to_string()
        })?;
    let raw = if first.starts_with('~') {
        expand_tilde(first)
    } else {
        PathBuf::from(first)
    };
    let path = if raw.is_absolute() {
        raw
    } else {
        let dir = info
            .working_dir
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .ok_or_else(|| {
                "Compose config path is relative and working_dir is missing".to_string()
            })?;
        expand_tilde(dir).join(raw)
    };
    authorize_file(cfg, &path)
}

pub fn prepare_candidate(file: &Path) -> Result<PathBuf, String> {
    let bytes = fs::read(file).map_err(|e| format!("read {}: {e}", file.display()))?;
    let dir = crate::config::default_state_dir().join("compose-edit");
    fs::create_dir_all(&dir).map_err(|e| format!("create {}: {e}", dir.display()))?;
    let _ = fs::set_permissions(&dir, fs::Permissions::from_mode(0o700));
    let name = file
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or("compose.yaml")
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | '-') {
                c
            } else {
                '_'
            }
        })
        .collect::<String>();
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or(0);
    let candidate = dir.join(format!("{}-{}-{}", std::process::id(), nanos, name));
    write_private(&candidate, &bytes)?;
    Ok(candidate)
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct DiffSummary {
    pub added: usize,
    pub removed: usize,
    pub preview: Vec<String>,
}

impl DiffSummary {
    pub fn changed(&self) -> bool {
        self.added > 0 || self.removed > 0
    }
}

pub fn diff_summary(original: &str, edited: &str, max_preview: usize) -> DiffSummary {
    if original == edited {
        return DiffSummary::default();
    }
    let a: Vec<&str> = original.lines().collect();
    let b: Vec<&str> = edited.lines().collect();
    if a.len() > 800 || b.len() > 800 {
        // Bound memory for very large files; still report a truthful change summary.
        let mut preview = Vec::new();
        let removed = a.len().saturating_sub(b.len()) + 1;
        let added = b.len().saturating_sub(a.len()) + 1;
        for line in a.iter().take(3) {
            preview.push(format!("- {line}"));
        }
        for line in b.iter().take(3) {
            preview.push(format!("+ {line}"));
        }
        preview.truncate(max_preview);
        return DiffSummary {
            added,
            removed,
            preview,
        };
    }
    let n = a.len();
    let m = b.len();
    let mut dp = vec![vec![0u32; m + 1]; n + 1];
    for i in (0..n).rev() {
        for j in (0..m).rev() {
            dp[i][j] = if a[i] == b[j] {
                dp[i + 1][j + 1] + 1
            } else {
                dp[i + 1][j].max(dp[i][j + 1])
            };
        }
    }
    let mut ops: Vec<(char, &str)> = Vec::new();
    let (mut i, mut j) = (0usize, 0usize);
    while i < n && j < m {
        if a[i] == b[j] {
            ops.push((' ', a[i]));
            i += 1;
            j += 1;
        } else if dp[i + 1][j] >= dp[i][j + 1] {
            ops.push(('-', a[i]));
            i += 1;
        } else {
            ops.push(('+', b[j]));
            j += 1;
        }
    }
    while i < n {
        ops.push(('-', a[i]));
        i += 1;
    }
    while j < m {
        ops.push(('+', b[j]));
        j += 1;
    }
    let mut added = 0usize;
    let mut removed = 0usize;
    let mut preview: Vec<String> = Vec::new();
    for (tag, line) in ops {
        if tag == '+' {
            added += 1;
        } else if tag == '-' {
            removed += 1;
        }
        if tag != ' ' && preview.len() < max_preview {
            let clipped: String = line.chars().take(160).collect();
            preview.push(format!("{tag} {}", redact_compose_preview(&clipped)));
        }
    }
    DiffSummary {
        added,
        removed,
        preview,
    }
}

/// Keep sensitive Compose values out of the shown diff preview and logs while
/// retaining the line key/tag so the operator can still see what changed.
fn redact_compose_preview(line: &str) -> String {
    let lower = line.to_ascii_lowercase();
    let sensitive = [
        "password",
        "passwd",
        "secret",
        "token",
        "api_key",
        "apikey",
        "private_key",
        "access_key",
        "environment",
    ];
    if !sensitive.iter().any(|k| lower.contains(k)) {
        return line.to_string();
    }
    if let Some(eq) = line.find('=') {
        return format!("{}=***", &line[..eq]);
    }
    if let Some(colon) = line.find(':') {
        let key = line[..colon].trim();
        let value = line[colon + 1..].trim();
        if !value.is_empty() {
            return format!("{key}: ***");
        }
    }
    if lower.contains("environment") {
        return "environment: ***".into();
    }
    format!("{line} [redacted]")
}

pub fn validate_candidate(
    candidate: &Path,
    working_dir: &Path,
    timeout: Duration,
) -> Result<(), String> {
    let dir = working_dir.to_string_lossy().to_string();
    let file = candidate.to_string_lossy().to_string();
    let out = run(
        "docker",
        &[
            "compose",
            "--project-directory",
            &dir,
            "-f",
            &file,
            "config",
            "--quiet",
        ],
        timeout,
    )?;
    if out.success {
        Ok(())
    } else {
        Err(out.first_error())
    }
}

pub fn backup_file(cfg: &Config, file: &Path, now: u64) -> Result<PathBuf, String> {
    backup_file_to(&cfg.compose_backup_dir(), file, now)
}

pub fn backup_file_to(dir: &Path, file: &Path, now: u64) -> Result<PathBuf, String> {
    fs::create_dir_all(dir).map_err(|e| format!("create backup dir {}: {e}", dir.display()))?;
    let _ = fs::set_permissions(dir, fs::Permissions::from_mode(0o700));
    let name = file
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or("compose.yaml");
    let mut backup = dir.join(format!("{name}.{now}.bak"));
    let mut n = 1u32;
    while backup.exists() {
        backup = dir.join(format!("{name}.{now}.{n}.bak"));
        n += 1;
    }
    let bytes = fs::read(file).map_err(|e| format!("read {} for backup: {e}", file.display()))?;
    write_private(&backup, &bytes)?;
    Ok(backup)
}

/// Commit an edited candidate over the authorized original. Creates a backup
/// first and writes via an atomic rename. Never invokes Docker or restarts a
/// container.
pub fn commit_candidate(
    cfg: &Config,
    file: &Path,
    candidate: &Path,
    now: u64,
) -> Result<PathBuf, String> {
    commit_candidate_to(cfg, file, candidate, now, &cfg.compose_backup_dir())
}

pub fn commit_candidate_to(
    cfg: &Config,
    file: &Path,
    candidate: &Path,
    now: u64,
    backup_dir: &Path,
) -> Result<PathBuf, String> {
    let resolved = authorize_file(cfg, file)?;
    let bytes =
        fs::read(candidate).map_err(|e| format!("read candidate {}: {e}", candidate.display()))?;
    let backup = backup_file_to(backup_dir, &resolved, now)?;
    let metadata =
        fs::metadata(&resolved).map_err(|e| format!("stat {}: {e}", resolved.display()))?;
    let mode = metadata.permissions().mode() & 0o777;
    let parent = resolved
        .parent()
        .ok_or_else(|| "compose file has no parent directory".to_string())?;
    let tmp = parent.join(format!(
        ".{}.watchtower-{}.tmp",
        resolved
            .file_name()
            .and_then(|n| n.to_str())
            .unwrap_or("compose"),
        std::process::id()
    ));
    let write_result = (|| -> Result<(), String> {
        let mut f = fs::OpenOptions::new()
            .create(true)
            .write(true)
            .truncate(true)
            .mode(mode)
            .open(&tmp)
            .map_err(|e| format!("open {}: {e}", tmp.display()))?;
        use std::io::Write;
        f.write_all(&bytes)
            .map_err(|e| format!("write {}: {e}", tmp.display()))?;
        f.sync_all()
            .map_err(|e| format!("sync {}: {e}", tmp.display()))?;
        let _ = fs::set_permissions(&tmp, fs::Permissions::from_mode(mode));
        fs::rename(&tmp, &resolved).map_err(|e| format!("replace {}: {e}", resolved.display()))?;
        Ok(())
    })();
    if let Err(e) = write_result {
        let _ = fs::remove_file(&tmp);
        return Err(format!(
            "save failed, original left unchanged: {e} (backup {})",
            backup.display()
        ));
    }
    Ok(backup)
}

pub fn editor_argv() -> Vec<String> {
    for key in ["VISUAL", "EDITOR"] {
        if let Ok(value) = std::env::var(key) {
            let parts: Vec<String> = value.split_whitespace().map(str::to_string).collect();
            if !parts.is_empty() {
                return parts;
            }
        }
    }
    vec!["vi".to_string()]
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp_root(tag: &str) -> PathBuf {
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or(0);
        let root = std::env::temp_dir().join(format!(
            "watchtower-compose-{tag}-{}-{nanos}",
            std::process::id()
        ));
        fs::create_dir_all(&root).unwrap();
        root
    }

    #[test]
    fn compose_metadata_uses_only_real_labels() {
        let mut labels = HashMap::new();
        assert_eq!(compose_from_labels(&labels), None);
        labels.insert("com.docker.compose.project".into(), "stack".into());
        labels.insert("com.docker.compose.service".into(), "web".into());
        labels.insert(
            "com.docker.compose.project.working_dir".into(),
            "/srv/stack".into(),
        );
        labels.insert(
            "com.docker.compose.project.config_files".into(),
            "/srv/stack/docker-compose.yml,/srv/stack/override.yml".into(),
        );
        let info = compose_from_labels(&labels).unwrap();
        assert_eq!(info.project, "stack");
        assert_eq!(info.service, "web");
        assert_eq!(info.config_files.len(), 2);
        assert_eq!(info.working_dir.as_deref(), Some("/srv/stack"));
    }

    #[test]
    fn unauthorized_and_symlink_escape_paths_are_rejected() {
        let root = temp_root("auth");
        let allowed = root.join("allowed");
        let outside = root.join("outside");
        fs::create_dir_all(&allowed).unwrap();
        fs::create_dir_all(&outside).unwrap();
        let file = allowed.join("compose.yml");
        fs::write(&file, "services: {}\n").unwrap();
        let outside_file = outside.join("secret.yml");
        fs::write(&outside_file, "services: {}\n").unwrap();
        let link = allowed.join("escape.yml");
        std::os::unix::fs::symlink(&outside_file, &link).unwrap();

        let mut cfg = Config::default();
        assert!(
            resolve_compose_file(&cfg, &compose(&file)).is_err(),
            "empty roots deny editing"
        );
        cfg.compose_edit_roots = vec![allowed.display().to_string()];
        assert_eq!(
            resolve_compose_file(&cfg, &compose(&file)).unwrap(),
            fs::canonicalize(&file).unwrap()
        );
        let err = resolve_compose_file(&cfg, &compose(&link)).unwrap_err();
        assert!(err.contains("outside"), "{err}");
        let err = resolve_compose_file(&cfg, &compose(&outside_file)).unwrap_err();
        assert!(err.contains("outside"), "{err}");

        let no_files = ComposeInfo {
            project: "stack".into(),
            ..Default::default()
        };
        assert!(resolve_compose_file(&cfg, &no_files).is_err());
        let _ = fs::remove_dir_all(&root);
    }

    fn compose(path: &Path) -> ComposeInfo {
        ComposeInfo {
            project: "stack".into(),
            service: "web".into(),
            working_dir: path.parent().map(|p| p.display().to_string()),
            config_files: vec![path.display().to_string()],
        }
    }

    #[test]
    fn diff_reports_added_removed_and_preview() {
        let d = diff_summary("a\nb\nc\n", "a\nB\nc\nd\n", 20);
        assert!(d.changed());
        assert!(d.added >= 2, "{d:?}");
        assert!(d.removed >= 1, "{d:?}");
        assert!(d.preview.iter().any(|l| l.starts_with("- b")));
        assert!(d.preview.iter().any(|l| l.starts_with("+ B")));
        assert!(!diff_summary("same\n", "same\n", 5).changed());
    }

    #[test]
    fn commit_backs_up_and_never_touches_original_when_candidate_missing() {
        let root = temp_root("commit");
        let allowed = root.join("allowed");
        fs::create_dir_all(&allowed).unwrap();
        let file = allowed.join("compose.yml");
        fs::write(&file, "services:\n  web:\n    image: old\n").unwrap();
        let cfg = Config {
            compose_edit_roots: vec![allowed.display().to_string()],
            ..Default::default()
        };
        let backups = root.join("backups");
        let missing = root.join("missing.yml");
        assert!(commit_candidate_to(&cfg, &file, &missing, 100, &backups).is_err());
        assert_eq!(
            fs::read_to_string(&file).unwrap(),
            "services:\n  web:\n    image: old\n"
        );

        // A backup destination that cannot be created fails closed.
        let blocker = root.join("not-a-dir");
        fs::write(&blocker, "file").unwrap();
        let candidate = root.join("candidate.yml");
        fs::write(&candidate, "services:\n  web:\n    image: new\n").unwrap();
        assert!(commit_candidate_to(&cfg, &file, &candidate, 200, &blocker).is_err());
        assert_eq!(
            fs::read_to_string(&file).unwrap(),
            "services:\n  web:\n    image: old\n"
        );

        // A valid authorized commit creates a backup and atomically updates the file.
        let backup = commit_candidate_to(&cfg, &file, &candidate, 300, &backups).unwrap();
        assert_eq!(
            fs::read_to_string(&file).unwrap(),
            "services:\n  web:\n    image: new\n"
        );
        assert!(backup.exists());
        assert_eq!(
            fs::read_to_string(&backup).unwrap(),
            "services:\n  web:\n    image: old\n"
        );
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn diff_preview_redacts_sensitive_values() {
        let d = diff_summary(
            "services:\n  web:\n    environment:\n      API_KEY: old-secret\n      PASSWORD=old-pass\n",
            "services:\n  web:\n    environment:\n      API_KEY: new-secret\n      PASSWORD=new-pass\n",
            20,
        );
        let joined = d.preview.join("\n");
        assert!(
            !joined.contains("old-secret") && !joined.contains("new-secret"),
            "{joined}"
        );
        assert!(
            !joined.contains("old-pass") && !joined.contains("new-pass"),
            "{joined}"
        );
        assert!(joined.contains("***"), "{joined}");
    }

    #[test]
    fn validation_failure_is_reported() {
        let root = temp_root("validate");
        let candidate = root.join("docker-compose.yml");
        fs::write(&candidate, "services: [unterminated\n").unwrap();
        let out = validate_candidate(&candidate, &root, Duration::from_millis(1500));
        assert!(
            out.is_err(),
            "invalid compose or missing docker must fail validation: {out:?}"
        );
        let _ = fs::remove_dir_all(&root);
    }
}
