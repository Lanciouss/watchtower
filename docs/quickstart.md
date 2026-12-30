# Watchtower quickstart

This guide installs Watchtower on a Linux host from source, writes a config, starts the read-only API as a systemd user service, sets the security baseline, and opts in to allowlisted Docker actions only if you want them.

Use a current stable Rust toolchain and a linker for your target. The application runs as one executable. Individual collectors can use additional Linux utilities.

## 1. Build

```bash
git clone https://github.com/Lanciouss/watchtower.git
cd watchtower

# preferred: static musl binary
rustup target add x86_64-unknown-linux-musl
cargo build --locked --release --target x86_64-unknown-linux-musl
```

If your host has a working native toolchain, `cargo build --locked --release` also works; the binary path is then `target/release/watchtower`.

## 2. Install

The installer copies the binary to `$PREFIX/bin/watchtower` and offers to write a config. It preserves existing settings.

```bash
# user install, default prefix ~/.local
scripts/install.sh

# system install
sudo PREFIX=/usr/local scripts/install.sh
```

Set `WATCHTOWER_BIN=/path/to/watchtower` if the binary was built for a different target directory, and `WATCHTOWER_SKIP_CONFIG=1` to skip the config prompt.

Make sure the install directory is on `PATH` (`~/.local/bin` is on the default `PATH` on most desktop and Debian installations; otherwise add it to your shell profile). Verify from a real terminal:

```bash
command -v watchtower
watchtower --version
```
An interactive terminal opens the dashboard after a two-second splash. Press any key to skip. Piping stdout prints a plain report.
Typing `watchtower` in a terminal shows the supplied lighthouse logo in half-block cells above the exact 5-line, 65-column `WATCHTOWER` ASCII wordmark on a pitch-black screen. The lighthouse logo starts as scrambled terminal glyphs and locks into the sharp half-block tower over 1 second, while the wordmark flashes as terminal glyphs and locks into place across the whole grid over 1.5 seconds. The completed splash holds until the 2-second mark (any key skips it), and then opens the live dashboard. Piping output or running without a TTY prints a plain report instead.

## 3. Configure

```bash
watchtower config init
watchtower config path
```

The file is written with mode `0600`, normally at `~/.config/watchtower/watchtower.toml`. Use `--config PATH` or `WATCHTOWER_CONFIG` to point at a different file. `examples/watchtower.toml` is a copy of the generated default.

Docker inventory and systemd discovery work without manually entered names. Network, Ollama, ngrok and n8n probes are off by default. Enable only the integrations you use.

| Setting | Meaning |
| --- | --- |
| `[collectors].n8n_api_key_env` | Name of the environment variable holding your n8n API key. The key itself is never stored in the config file |
| `[collectors].backup_path` | File whose modification time is reported as the last backup |
| `[collectors].ollama_vram_total_gb` | Override VRAM total if the host cannot report it |
| `[thresholds]` | Warning and fire limits, including `stale_after_secs` (default 30) |
| `[[services]]` | Container names, display names, critical/optional flags, health URLs and per-service `allow_actions` |

For n8n, enable `n8n_enabled` and supply the key through the environment variable named by `n8n_api_key_env`. Keep credentials out of the repository.

Check what a live pass sees:

```bash
watchtower snapshot
watchtower snapshot --json | less
```

Unavailable panels are expected when the host has no Docker socket, Ollama, ngrok, `nvidia-smi`, `smartctl`, `ufw` or `journalctl`. Watchtower reports the reason instead of inventing zeros.

## 4. Run the read-only API as a systemd user service (optional)

`watchtower serve` exposes only read-only `GET` routes and refuses to bind any non-loopback address.

```bash
mkdir -p ~/.config/systemd/user
cp packaging/watchtower.service ~/.config/systemd/user/watchtower.service
systemctl --user daemon-reload
systemctl --user enable --now watchtower.service
systemctl --user status watchtower.service
curl -s http://127.0.0.1:8787/healthz
```

The unit runs `watchtower serve --bind 127.0.0.1:8787` through `/usr/bin/env`, with `~/.local/bin` first on its `PATH`. If you installed to `/usr/local/bin`, either keep that on the unit's `PATH` or edit `ExecStart` to the absolute binary path. To keep the service alive after logout, run `loginctl enable-linger "$USER"` on hosts where that is permitted.

Routes: `/` (index), `/healthz`, `/api/snapshot`, `/api/health`, `/api/report`, `/api/audit?limit=N`. Non-GET requests get `405` with `Allow: GET`.

## 5. Set the security baseline

On the first live collection, the listening ports and login sessions already present are recorded as the baseline, so a fresh install does not flag everything that was already running.

```bash
watchtower baseline show       # prints the persisted baseline, or says none exists yet
watchtower baseline accept     # re-collect and accept the current ports and sessions as the new baseline
watchtower baseline init --force
```

After you intentionally open a new port or log in remotely, run `watchtower baseline accept` so it stops showing as new. The baseline file lives at `~/.local/state/watchtower/baseline.json` unless `XDG_STATE_HOME` or `baseline_path` says otherwise.

## 6. Enable service actions (optional, off by default)

Actions are disabled twice over: `[actions].enabled = false` and only containers with `allow_actions = true` are eligible. Leave both alone if you only want to watch.

If you want restart, stop and start controls for specific local containers:

1. In the config, set `[actions].enabled = true`.
2. Remove the top-level `services = []` line and append one `[[services]]` table per approved container. Set `id` and `container` to its exact name, then set `allow_actions = true` in that table.
3. Make sure the user running Watchtower can access the configured Docker socket read-write.
4. Start the TUI, go to Services (`2`), select a container, press `A`, choose an action, press `Enter`, then confirm with `Y`. Any other key cancels.

How it stays safe:

| Guard | Behavior |
| --- | --- |
| Allowlist | Only services listed in `[[services]]` with `allow_actions = true` can be acted on |
| Local-only | Uses the Docker Engine API over the configured Unix socket; never a shell or remote host |
| Fresh data | A stale heartbeat pauses all actions and shows the lock reason |
| Confirmation | The exact container and action are shown in a panel; only `Y` proceeds |
| Audit | An intent record is appended before the call and a result record afterwards. If the audit log cannot be written, the action is refused |
| Verification | The container is polled after the call; the row shows a receipt such as `restarted · healthy` |

For systemd, enable both `enabled` and `systemd_enabled` under `[actions]`. The system pane uses interactive sudo for confirmed operations. Leave this disabled on hosts where the operator should only monitor services. Compose editing also requires an explicit `compose_edit_roots` directory.

Read the audit log any time with `watchtower audit`, `watchtower audit --tail 20`, or `watchtower audit --json`; press `O` inside the TUI for the same view.

## 7. Presentation flags

| Flag or environment | Effect |
| --- | --- |
| `--no-splash` | Skip the startup splash |
| `--no-art` | Omit the splash logo/wordmark art and lighthouse scene; use the compact `WATCHTOWER` text label and dashboard text |
| `--no-color`, `NO_COLOR` | No SGR color at all; text labels still carry every state |
| `--reduced-motion`, `WATCHTOWER_REDUCED_MOTION`, `NO_MOTION`, `PREFERS_REDUCED_MOTION` | Hold animation still |

## 8. Upgrade and uninstall

Upgrade: `git pull`, rebuild with `cargo build --locked --release --target x86_64-unknown-linux-musl`, then rerun `scripts/install.sh` (or copy the new binary over the installed one), and `systemctl --user restart watchtower.service` if you use the unit.

Uninstall:

```bash
systemctl --user disable --now watchtower.service 2>/dev/null || true
rm -f ~/.config/systemd/user/watchtower.service
systemctl --user daemon-reload 2>/dev/null || true
rm -f ~/.local/bin/watchtower             # or /usr/local/bin/watchtower
rm -f ~/.config/watchtower/watchtower.toml
rm -rf ~/.local/state/watchtower          # baseline and audit log
```

## Troubleshooting

| Symptom | Cause and fix |
| --- | --- |
| `Docker metrics unavailable: connect /var/run/docker.sock` | No Docker socket for this user or Docker is not running. Check the socket path and permissions with the host administrator |
| `Ollama API unavailable` | Ollama is not listening on `ollama_url`. Set `ollama_enabled = false` if the host does not run it |
| n8n reports the API key is unavailable | Export the variable named by `n8n_api_key_env`, usually `WATCHTOWER_N8N_API_KEY` |
| Security panels say permission denied | The collector runs `journalctl`, `ufw`, `smartctl` or `apt` as the current user. Grant read access or accept the explicit unavailable state |
| Footer shows `refusing to bind ...` | `serve` only accepts loopback addresses such as `127.0.0.1:8787` |
| `command not found: watchtower` | Add the install prefix's `bin` directory to `PATH` |
| Colors look wrong | Use a truecolor terminal, or pass `--no-color`; text labels always carry the state without color |
