<p align="center">
  <img src="assets/relay_horizontal.png" alt="Relay" width="420">
</p>

<p align="center">
  <strong>Local, read-only GitHub open-work dashboard across multiple organizations.</strong><br>
</p>

## Features

- **Read-only via your existing `gh` login** (`gh auth login`), supporting `github.com` and GitHub Enterprise Server hosts.
- **Multi-organization & repo-scoped tracking**: monitor multiple orgs, or narrow large orgs down to specific `include_repos` / `exclude_repos`.
- **Actionable PR & Issue triage**:
  - **PRs**: authored, assigned, direct & team review requests (clearly distinguished from past reviews), draft state, CI check counts, merge conflicts, merge readiness, auto-merge, and merge queue position.
  - **Issues**: created, assigned, commented, mentioned, labels, assignees, and recorded `blockedBy` dependencies where exposed.
  - **Explainable rules**: separates *"Is it my turn?"* from *"What's blocking progress?"* with explicit `unknown` states when GitHub hides ruleset details or hasn't computed mergeability.
  - Closed issues and merged/closed PRs drop out automatically on refresh.
- **Cross-platform TUI** (macOS, Linux, Windows) with terminal palette inheritance, built-in color presets, custom `[theme]` overrides, and `Enter`/`o` to open items in your browser.
- **Optional local web viewer**: 100% pure HTML + CSS (zero JavaScript)

## Prerequisites

- [GitHub CLI (`gh`)](https://cli.github.com/) authenticated with read access to your orgs
- [Rust](https://rustup.rs/) (Cargo) — only if you build from source (Quick Start option 2)

```bash
gh auth login
gh auth status
```

> **Private repos & SAML SSO**: Ensure your `gh` token has `repo` and `read:org` scopes and is SSO-authorized for your organization(s). You can configure `verify_repo` on any `[[orgs]]` entry to verify private repo access and surface SAML SSO warnings automatically.

## Quick Start

### Option 1: Download a prebuilt binary

Prebuilt binaries for macOS, Linux, and Windows are on [GitHub Releases](https://github.com/tehbooom/relay/releases/latest). Each release includes `SHA256SUMS.txt` for checksum verification.

**With `gh` (recommended):**

```bash
# macOS Apple Silicon
gh release download -R tehbooom/relay -p '*aarch64-apple-darwin.tar.gz' && tar xzf relay-*-aarch64-apple-darwin.tar.gz

# macOS Intel
gh release download -R tehbooom/relay -p '*x86_64-apple-darwin.tar.gz' && tar xzf relay-*-x86_64-apple-darwin.tar.gz

# Linux x86_64
gh release download -R tehbooom/relay -p '*x86_64-unknown-linux-gnu.tar.gz' && tar xzf relay-*-x86_64-unknown-linux-gnu.tar.gz

# Linux arm64
gh release download -R tehbooom/relay -p '*aarch64-unknown-linux-gnu.tar.gz' && tar xzf relay-*-aarch64-unknown-linux-gnu.tar.gz

# Windows x86_64
gh release download -R tehbooom/relay -p '*x86_64-pc-windows-msvc.zip'
```

**curl / tar (macOS & Linux):**

```bash
# Set your target archive name, then download from the latest release page
BASE=https://github.com/tehbooom/relay/releases/latest/download

# Example: macOS Apple Silicon
curl -fsSL "$BASE/relay-aarch64-apple-darwin.tar.gz" -o relay.tar.gz && tar xzf relay.tar.gz

# Example: Linux x86_64
curl -fsSL "$BASE/relay-x86_64-unknown-linux-gnu.tar.gz" -o relay.tar.gz && tar xzf relay.tar.gz
```

Replace the filename with `relay-x86_64-apple-darwin.tar.gz`, `relay-aarch64-unknown-linux-gnu.tar.gz`, or the matching asset from the release.

**Windows (PowerShell):**

```powershell
Invoke-WebRequest -Uri "https://github.com/tehbooom/relay/releases/latest/download/relay-x86_64-pc-windows-msvc.zip" -OutFile relay.zip
Expand-Archive relay.zip -DestinationPath .
```

**Verify checksums:**

```bash
curl -fsSL https://github.com/tehbooom/relay/releases/latest/download/SHA256SUMS.txt -o SHA256SUMS.txt
shasum -a 256 -c SHA256SUMS.txt    # macOS
sha256sum -c SHA256SUMS.txt        # Linux
```

### Option 2: Build from source

Requires [Rust](https://rustup.rs/) and Cargo.

```bash
# Install directly from GitHub
cargo install --git https://github.com/tehbooom/relay

# Or from a local clone
cargo install --path .
# cargo build --release   # binary at target/release/relay
```

### First run

```bash
# Generate the full starter config (all defaults commented) at your OS config path
relay --init

# Print where your config file lives on macOS / Linux / Windows
relay --print-config-path

# Launch the TUI using your config.toml
relay
```

Ad-hoc without editing `config.toml`:

```bash
# Track two organizations
relay --org acme-corp --org other-org

# Scope to specific repos (combinable with --org)
relay --repo acme-corp/api --repo acme-corp/web --org other-org

# Single refresh to stdout (plain table or structured JSON)
relay --once
relay --json

# Standalone local pure HTML/CSS web dashboard
relay --web --open
relay --web --web-port 8080 --open
```

## Configuration

`relay --init` creates a complete `config.toml` with every default commented out at the OS-standard location:

- **macOS**: `~/Library/Application Support/relay/config.toml`
- **Linux**: `~/.config/relay/config.toml` (`$XDG_CONFIG_HOME/relay/config.toml`)
- **Windows**: `%APPDATA%\relay\config.toml`

Override the path with `-c / --config <path>` or `RELAY_CONFIG`.

```toml
# Global defaults
# refresh_interval_secs = 120
# show_detail_pane = true
# default_sort = "updated"           # updated | turn | org | repo
# hide_merge_queue = false
# hide_created_only_issues = false
# max_age_days = 30                  # unset or 0 = no limit
# cache_enabled = true
# cache_path = "/path/to/snapshot.json"

# TUI theme (defaults to inheriting your terminal's ANSI palette)
# [theme]
# preset = "terminal"                # terminal | catppuccin | tokyo-night | gruvbox | nord | dracula
# border = "dark_gray"               # ANSI names, #RRGGBB hex, or ansi:<0-255>

# Optional local pure HTML/CSS web dashboard
# [web]
# enabled = false
# bind = "127.0.0.1"
# port = 7878
# open_browser = false

[[orgs]]
name = "acme-corp"
# host = "github.com"
# verify_repo = "acme-corp/private-smoke-test"
# include_repos = ["api", "web"]
# exclude_repos = ["acme-corp/archived-repo"]

[[orgs]]
name = "other-org"
```

### Importing Terminal Colors

`preset = "terminal"` inherits your terminal's palette automatically. To probe your current terminal's RGB palette (via OSC 4/10/11) and generate a customizable `[theme]` block:

```bash
relay --import-terminal-colors
```

## TUI Keybindings

| Key | Action |
|---|---|
| `j` / `k`, `↑` / `↓` | Move selection |
| `Home` / `End` / `G`, `PgUp` / `PgDn` | Jump / page through rows |
| `Enter` / `o` | Open selected PR or issue in default browser |
| `r` | Trigger immediate background refresh |
| `m` | Toggle **My Turn** only |
| `c` | Toggle hiding **created-only** issues |
| `x` | Toggle hiding **merge-queue / auto-merge** PRs |
| `a` | Cycle **max age** (`All`, `7d`, `14d`, `30d`, `90d`, or configured `max_age_days`) |
| `g` | Cycle **organization** filter |
| `t` | Cycle **type** filter (`All`, `PRs`, `Issues`) |
| `/` | Live filter (`!term` excludes, `days:<N>` / `age:<N>d` filters by age; `Esc` clears) |
| `s` | Cycle **sort** (`updated`, `turn`, `org`, `repo`) |
| `d` | Toggle bottom detail pane |
| `w` | Show collection warnings (e.g., SAML SSO notices) |
| `?` | Show full help overlay |
| `q` / `Ctrl+C` | Quit |

## CLI Reference

| Flag | Description |
|---|---|
| `-c, --config <PATH>` | Path to `config.toml` (or set `RELAY_CONFIG`) |
| `--org <ORG>` | Organization slug (repeatable) |
| `--repo <OWNER/REPO>` | Specific repository to track (repeatable) |
| `--host <HOST>` | GitHub hostname for `--org`/`--repo` (default `github.com`) |
| `--init` / `--force` | Write starter `config.toml` with commented defaults |
| `--print-config-path` | Print the resolved default config path |
| `--once` / `--json` | Run one collection cycle and output table or pretty JSON |
| `--refresh-secs <N>` | Override auto-refresh interval (`0` = manual only) |
| `--no-details` | Start TUI with the bottom detail pane hidden |
| `--hide-queued` | Hide PRs in the merge queue or with auto-merge enabled |
| `--hide-created` | Hide issues whose only reason is `created` (`--hide-created-only-issues`) |
| `--days <N>` | Only show items updated within the last `N` days (`0` = no limit) |
| `--no-cache` | Disable reading/writing the local disk snapshot cache |
| `--clear-cache` | Delete the cached `snapshot.json` and exit |
| `--import-terminal-colors` | Probe terminal colors and print a `[theme]` TOML snippet |
| `--web` | Run the local pure HTML/CSS web dashboard without launching the TUI |
| `--web-port <PORT>` | Enable and set the port for the local web dashboard |
| `--open` | Open the local web dashboard in your default browser on startup |

## Development

```bash
cargo fmt --check
cargo clippy --all-targets -- -D warnings
cargo test
```

### Releasing

1. Bump `version` in `Cargo.toml` (and commit the updated `Cargo.lock` if it changed).
2. Commit, push, and tag the release:

```bash
git tag v0.1.0
git push origin v0.1.0
```

Pushing a version tag triggers [`.github/workflows/release.yml`](.github/workflows/release.yml), which builds binaries for macOS (arm64 / x64), Linux (x64 / arm64), and Windows (x64), generates `SHA256SUMS.txt`, and publishes the GitHub Release.

[`.github/workflows/ci.yml`](.github/workflows/ci.yml) runs `rustfmt`, `clippy`, and `cargo test` on Linux, macOS, and Windows on every pull request and push to `main`.
