<p align="center"><img src="docs/images/logo.png" width="104" alt=""></p>
<h1 align="center">Watchtower</h1>
<p align="center">A terminal dashboard for Linux hosts, Docker containers and systemd services.</p>
<p align="center"><a href="#install">Install</a> &nbsp; / &nbsp; <a href="docs/quickstart.md">Operator guide</a> &nbsp; / &nbsp; <a href="#keyboard">Keyboard</a> &nbsp; / &nbsp; <a href="LICENSE">MIT license</a></p>

![Watchtower Home showing a disk warning, the host name, lighthouse and resource usage](docs/screenshots/live-home.png)

Watchtower shows the current health verdict, the machine’s hostname and the reason for the verdict together. The lighthouse changes with the state. Stale readings take priority over every other alert and pause service controls.

| Services | Security | Startup |
| :---: | :---: | :---: |
| [![System units and Docker inventory](docs/screenshots/live-services.png)](docs/screenshots/live-services.png) | [![Access and maintenance checks](docs/screenshots/live-security.png)](docs/screenshots/live-security.png) | [![Startup lighthouse](docs/screenshots/live-splash.png)](docs/screenshots/live-splash.png) |

[How we protected host information in these captures](docs/screenshots/README.md)

## Install

Use Linux with a current stable Rust toolchain and a native linker. From the unpacked source directory, run

```sh
cargo install --locked --path .
watchtower
```

Cargo normally installs into `~/.cargo/bin`. The [operator guide](docs/quickstart.md) covers a standalone binary, a user service and upgrades.

## Keyboard

| View | Keys | What you can do |
| --- | --- | --- |
| Home | `1` | Inspect load, memory, storage, traffic and recent events |
| Services | `2`, `←` / `→`, `↑` / `↓` | Switch between system units and containers, then select a row |
| Details | `Enter`, `Esc` | Inspect a selection and return to the inventory |
| Security | `3`, `T` | Review access, ports and maintenance, or toggle the startup splash |
| Global | `R`, `P`, `?`, `Q` | Refresh, pause motion, open help or quit |

## Configure your host

Watchtower reads the hostname from Linux. It discovers services locally and starts with service actions disabled. Missing tools or permissions appear as unavailable readings. Network probes and application integrations require opt-in.

```sh
watchtower config init
watchtower config path
watchtower snapshot
watchtower snapshot --json
```

See [default settings](examples/watchtower.toml) and [service controls](docs/quickstart.md#6-enable-service-actions-optional-off-by-default) before enabling changes. The optional HTTP API listens on loopback only. Reports, logs and screenshots can reveal private host details. Review them before sharing.

**JSON compatibility**  The report envelope now uses schema 2 with `schema`, `generated_at_unix`, `snapshot` and `health`. Consumers should read the hostname from `snapshot.hostname`. The nested snapshot and audit response retain their own schema versions.

## Development

```sh
cargo fmt --all -- --check
cargo test --locked
cargo clippy --locked --all-targets -- -D warnings
```
