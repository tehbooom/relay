use std::collections::HashSet;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::thread;
use std::time::Duration;

use anyhow::{bail, Context};
use chrono::Utc;
use clap::Parser;
use relay::config::{
    default_config_path, from_cli_targets, load_config, write_starter_config, Config, SortOrder,
};
use relay::gh;
use relay::model::{ItemKind, Snapshot, TurnOwner, WorkItem};
use relay::rules::{
    format_reasons, format_status, is_created_only_issue, is_queued_or_merging, is_within_days,
};
use relay::theme;
use relay::tui;
use relay::web::{self, WebSharedState};
use tokio::sync::{Notify, RwLock};

#[derive(Debug, Parser)]
#[command(name = "relay", about = "Cross-org GitHub PR/issue aggregator")]
struct Cli {
    /// Path to TOML config file.
    #[arg(short = 'c', long, env = "RELAY_CONFIG")]
    config: Option<PathBuf>,

    /// GitHub organization slug (repeatable; overrides orgs in config file).
    #[arg(long = "org")]
    orgs: Vec<String>,

    /// Specific repository in `owner/repo` format (repeatable; scopes to those repos).
    #[arg(long = "repo")]
    repos: Vec<String>,

    /// GitHub hostname when using `--org` (default: github.com).
    #[arg(long, default_value = "github.com")]
    host: String,

    /// Write a starter config at `--config` or the default config path, then exit.
    #[arg(long)]
    init: bool,

    /// Overwrite an existing config when used with `--init`.
    #[arg(long)]
    force: bool,

    /// Run one collection cycle and print results to stdout instead of the TUI.
    #[arg(long)]
    once: bool,

    /// Print snapshot as pretty JSON (`--once` mode; implies a single collect).
    #[arg(long)]
    json: bool,

    /// Override `refresh_interval_secs` from config (TUI refresh loop).
    #[arg(long)]
    refresh_secs: Option<u64>,

    /// Start with the bottom detail pane hidden.
    #[arg(long)]
    no_details: bool,

    /// Print the default config file path and exit.
    #[arg(long)]
    print_config_path: bool,

    /// Probe the terminal for OSC colors and print a suggested `[theme]` TOML snippet.
    #[arg(long)]
    import_terminal_colors: bool,

    /// Hide merge-queue and auto-merge items (same as `hide_merge_queue` in config).
    #[arg(long)]
    hide_queued: bool,

    /// Hide issues whose only reason is `created` (no assignment, mentions, or comments).
    #[arg(long = "hide-created-only-issues", visible_alias = "hide-created")]
    hide_created_only_issues: bool,

    /// Only include items updated within the last N days (`0` disables any configured `max_age_days`).
    #[arg(long = "days")]
    days: Option<u64>,

    /// Disable reading from and writing to the local disk snapshot cache.
    #[arg(long = "no-cache")]
    no_cache: bool,

    /// Delete the local disk snapshot cache file and exit.
    #[arg(long = "clear-cache")]
    clear_cache: bool,

    /// Run the local pure HTML/CSS web dashboard without launching the TUI.
    #[arg(long)]
    web: bool,

    /// Port for the local web dashboard (enables the local web server).
    #[arg(long = "web-port")]
    web_port: Option<u16>,

    /// Open the local web dashboard in the default browser on startup.
    #[arg(long)]
    open: bool,
}

fn resolved_config_path(cli: &Cli) -> anyhow::Result<PathBuf> {
    if let Some(ref p) = cli.config {
        Ok(p.clone())
    } else if let Ok(env_path) = std::env::var("RELAY_CONFIG") {
        Ok(PathBuf::from(env_path))
    } else {
        default_config_path()
    }
}

fn load_effective_config(cli: &Cli) -> anyhow::Result<Config> {
    let path = resolved_config_path(cli)?;

    let mut config = if !cli.orgs.is_empty() || !cli.repos.is_empty() {
        let target = from_cli_targets(cli.orgs.clone(), cli.repos.clone(), Some(cli.host.clone()))?;
        if path.exists() {
            let mut cfg = load_config(cli.config.as_deref())?;
            cfg.orgs = target.orgs;
            cfg.validate()?;
            cfg
        } else {
            target.validate()?;
            target
        }
    } else if path.exists() {
        load_config(cli.config.as_deref())?
    } else {
        bail!(missing_config_message(&path));
    };

    if let Some(secs) = cli.refresh_secs {
        config.refresh_interval_secs = secs;
    }
    if cli.no_details {
        config.show_detail_pane = false;
    }
    if cli.hide_queued {
        config.hide_merge_queue = true;
    }
    if cli.hide_created_only_issues {
        config.hide_created_only_issues = true;
    }
    if let Some(days) = cli.days {
        config.max_age_days = if days == 0 { None } else { Some(days) };
    }
    if cli.no_cache {
        config.cache_enabled = false;
    }
    if cli.web {
        config.web.enabled = true;
    }
    if let Some(port) = cli.web_port {
        config.web.port = port;
        config.web.enabled = true;
    }
    if cli.open {
        config.web.open_browser = true;
    }

    config.validate()?;

    Ok(config)
}

fn missing_config_message(expected_path: &std::path::Path) -> String {
    format!(
        "no configuration found.\n\
         Expected config file: {}\n\
         Create one with: relay --init\n\
         Or pass organizations: relay --org <org1> --org <org2>\n\
         Or scope to repos: relay --repo <owner/repo>",
        expected_path.display()
    )
}

fn turn_sort_priority(owner: TurnOwner) -> u8 {
    match owner {
        TurnOwner::Me => 0,
        TurnOwner::Unknown => 1,
        TurnOwner::Others => 2,
        TurnOwner::None => 3,
    }
}

fn compact_relative(updated: chrono::DateTime<Utc>) -> String {
    let secs = (Utc::now() - updated).num_seconds().max(0);
    if secs < 60 {
        format!("{secs}s")
    } else if secs < 3600 {
        format!("{}m", secs / 60)
    } else if secs < 86400 {
        format!("{}h", secs / 3600)
    } else {
        format!("{}d", secs / 86400)
    }
}

fn prepare_snapshot_for_display(snapshot: &mut Snapshot, config: &Config) {
    if config.hide_merge_queue {
        snapshot.items.retain(|item| !is_queued_or_merging(item));
    }
    if config.hide_created_only_issues {
        snapshot.items.retain(|item| !is_created_only_issue(item));
    }
    if let Some(days) = config.max_age_days {
        let now = chrono::Utc::now();
        snapshot
            .items
            .retain(|item| is_within_days(item, days, now));
    }
    sort_snapshot_items(&mut snapshot.items, config.default_sort);
}

fn sort_snapshot_items(items: &mut [WorkItem], order: SortOrder) {
    match order {
        SortOrder::Turn => {
            items.sort_by(|a, b| {
                let pa = turn_sort_priority(a.assessment.turn.owner);
                let pb = turn_sort_priority(b.assessment.turn.owner);
                pa.cmp(&pb).then_with(|| b.updated_at.cmp(&a.updated_at))
            });
        }
        SortOrder::Updated => {
            items.sort_by_key(|b| std::cmp::Reverse(b.updated_at));
        }
        SortOrder::Org => {
            items.sort_by(|a, b| {
                (a.org.as_str(), a.repo_short.as_str(), a.number).cmp(&(
                    b.org.as_str(),
                    b.repo_short.as_str(),
                    b.number,
                ))
            });
        }
        SortOrder::Repo => {
            items.sort_by(|a, b| {
                (a.repo_short.as_str(), a.org.as_str(), a.number).cmp(&(
                    b.repo_short.as_str(),
                    b.org.as_str(),
                    b.number,
                ))
            });
        }
    }
}

fn print_snapshot_table(snapshot: &Snapshot) {
    let my_turn = snapshot
        .items
        .iter()
        .filter(|i| i.assessment.turn.owner == TurnOwner::Me)
        .count();

    println!(
        "Collected at {} · items: {} · my turn: {} · warnings: {}",
        snapshot.collected_at.to_rfc3339(),
        snapshot.items.len(),
        my_turn,
        snapshot.warnings.len()
    );

    if !snapshot.warnings.is_empty() {
        println!("\nWarnings:");
        for w in &snapshot.warnings {
            println!("  - {w}");
        }
        println!();
    }

    if snapshot.items.is_empty() {
        println!("No open PRs or issues.");
        return;
    }

    let show_org = snapshot
        .orgs
        .iter()
        .map(|o| o.org.as_str())
        .collect::<std::collections::HashSet<_>>()
        .len()
        > 1
        || snapshot
            .items
            .iter()
            .map(|i| i.org.as_str())
            .collect::<std::collections::HashSet<_>>()
            .len()
            > 1;

    if show_org {
        println!(
            "{:<6} {:<14} {:<24} {:<36} {:<7} {:<20} Reason",
            "Type", "Org", "Repo", "Title", "Updated", "Status"
        );
    } else {
        println!(
            "{:<6} {:<24} {:<36} {:<7} {:<20} Reason",
            "Type", "Repo", "Title", "Updated", "Status"
        );
    }
    println!("{}", "-".repeat(100));

    for item in &snapshot.items {
        print_item_row(item, show_org);
    }
}

fn print_item_row(item: &WorkItem, show_org: bool) {
    let kind = match item.kind {
        ItemKind::PullRequest => {
            if item.pr.as_ref().is_some_and(|p| p.is_draft) {
                "PR*"
            } else {
                "PR"
            }
        }
        ItemKind::Issue => "Issue",
    };
    let org_col = if show_org {
        truncate_field(&item.org, 14)
    } else {
        String::new()
    };
    let repo = truncate_field(&format!("{}#{}", item.repo_short, item.number), 24);
    let title = truncate_field(&item.title, 36);
    let updated = compact_relative(item.updated_at);
    let status = truncate_field(&format_status(item).text, 20);
    let reason = truncate_field(&format_reasons(&item.reasons), 24);
    let turn = if item.assessment.turn.owner == TurnOwner::Me {
        " *"
    } else {
        ""
    };

    if show_org {
        println!(
            "{:<6} {:<14} {:<24} {:<36} {:<7} {:<20} {}{}",
            kind, org_col, repo, title, updated, status, reason, turn
        );
    } else {
        println!(
            "{:<6} {:<24} {:<36} {:<7} {:<20} {}{}",
            kind, repo, title, updated, status, reason, turn
        );
    }
}

fn truncate_field(s: &str, max: usize) -> String {
    if s.chars().count() <= max {
        return s.to_string();
    }
    let end = max.saturating_sub(1);
    format!("{}…", s.chars().take(end).collect::<String>())
}

#[tokio::main]
async fn main() -> anyhow::Result<()> {
    let cli = Cli::parse();

    if cli.print_config_path {
        let path = default_config_path()?;
        println!("{}", path.display());
        return Ok(());
    }

    if cli.import_terminal_colors {
        print!("{}", theme::query_terminal_colors_toml()?);
        return Ok(());
    }

    if cli.init {
        let path = write_starter_config(cli.config.as_deref(), cli.force)?;
        println!("Wrote starter config to {}", path.display());
        return Ok(());
    }

    if cli.clear_cache {
        let path = match load_effective_config(&cli) {
            Ok(config) => relay::cache::resolve_cache_path(&config)?,
            Err(_) => relay::cache::default_cache_path()?,
        };
        let removed = relay::cache::clear_cache(&path)?;
        if removed {
            println!("Removed cache at {}", path.display());
        } else {
            println!("No cache file at {}", path.display());
        }
        return Ok(());
    }

    let config = load_effective_config(&cli)?;
    let run_once = cli.once || cli.json;

    if run_once {
        let mut session = gh::collector::CollectorSession::new();
        let previous_items = if config.cache_enabled {
            relay::cache::resolve_cache_path(&config)
                .ok()
                .and_then(|path| {
                    relay::cache::load_cached_snapshot(&path, &config).map(|snap| snap.items)
                })
        } else {
            None
        };
        let mut snapshot =
            gh::collect_snapshot_with_session(&config, &mut session, previous_items.as_deref())
                .await
                .context("collection failed")?;
        if config.cache_enabled && !snapshot.orgs.is_empty() {
            if let Ok(path) = relay::cache::resolve_cache_path(&config) {
                let _ = relay::cache::save_snapshot_atomic(&path, &snapshot);
            }
        }
        prepare_snapshot_for_display(&mut snapshot, &config);
        if cli.json {
            println!(
                "{}",
                serde_json::to_string_pretty(&snapshot).context("serialize snapshot")?
            );
        } else {
            print_snapshot_table(&snapshot);
        }
        return Ok(());
    }

    if cli.web {
        return run_web_only(config).await;
    }

    tui::run(config).await
}

async fn run_web_only(config: Config) -> anyhow::Result<()> {
    let listener = web::bind_listener(&config.web.bind, config.web.port).await?;
    let actual_port = listener.local_addr()?.port();
    let url = format!("http://{}:{actual_port}", config.web.bind);

    let cached = if config.cache_enabled {
        relay::cache::resolve_cache_path(&config)
            .ok()
            .and_then(|path| relay::cache::load_cached_snapshot(&path, &config))
    } else {
        None
    };

    let from_cache = cached.is_some();
    let initial_items = cached.as_ref().map(|s| s.items.clone()).unwrap_or_default();
    let last_updated = cached.as_ref().map(|s| s.collected_at);

    let shared = Arc::new(RwLock::new(WebSharedState {
        snapshot: cached,
        is_loading: true,
        from_cache,
        last_error: None,
        last_updated,
    }));

    let refresh_notify = Arc::new(Notify::new());
    let in_flight = Arc::new(AtomicBool::new(false));

    let collector_config = config.clone();
    let notify = refresh_notify.clone();
    let in_flight_bg = in_flight.clone();
    let shared_bg = Arc::clone(&shared);
    let cache_path = if config.cache_enabled {
        relay::cache::resolve_cache_path(&config).ok()
    } else {
        None
    };
    let interval_secs = config.refresh_interval_secs;

    thread::spawn(move || {
        let rt = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .expect("refresh background runtime");
        rt.block_on(async move {
            let mut session = gh::collector::CollectorSession::new();
            let mut previous_items: Vec<WorkItem> = initial_items;

            loop {
                if in_flight_bg
                    .compare_exchange(false, true, Ordering::SeqCst, Ordering::SeqCst)
                    .is_err()
                {
                    while in_flight_bg.load(Ordering::SeqCst) {
                        tokio::time::sleep(Duration::from_millis(50)).await;
                    }
                    continue;
                }

                {
                    let mut state = shared_bg.write().await;
                    state.is_loading = true;
                }

                let prev_slice = if previous_items.is_empty() {
                    None
                } else {
                    Some(previous_items.as_slice())
                };
                let result = match gh::collect_snapshot_with_session(
                    &collector_config,
                    &mut session,
                    prev_slice,
                )
                .await
                {
                    Ok(snapshot) => {
                        if !snapshot.orgs.is_empty() {
                            let succeeded_orgs: HashSet<(String, String)> = snapshot
                                .orgs
                                .iter()
                                .map(|meta| (meta.host.to_lowercase(), meta.org.to_lowercase()))
                                .collect();
                            let preserved: Vec<WorkItem> = previous_items
                                .iter()
                                .filter(|item| {
                                    !succeeded_orgs.contains(&(
                                        item.host.to_lowercase(),
                                        item.org.to_lowercase(),
                                    ))
                                })
                                .cloned()
                                .collect();
                            let mut combined = preserved;
                            combined.extend(snapshot.items.clone());
                            previous_items = combined;

                            if let Some(ref path) = cache_path {
                                let _ = relay::cache::save_snapshot_atomic(path, &snapshot);
                            }
                        }
                        Ok(snapshot)
                    }
                    Err(e) => Err(e),
                };

                in_flight_bg.store(false, Ordering::SeqCst);

                {
                    let mut state = shared_bg.write().await;
                    match result {
                        Ok(snapshot) => {
                            state.snapshot = Some(snapshot.clone());
                            state.is_loading = false;
                            state.from_cache = false;
                            state.last_error = None;
                            state.last_updated = Some(snapshot.collected_at);
                        }
                        Err(e) => {
                            state.is_loading = false;
                            state.last_error = Some(e.to_string());
                        }
                    }
                }

                if interval_secs == 0 {
                    notify.notified().await;
                } else {
                    tokio::select! {
                        _ = tokio::time::sleep(Duration::from_secs(interval_secs)) => {},
                        _ = notify.notified() => {},
                    }
                }
            }
        });
    });

    println!("Relay local web viewer listening on {url}");
    println!("Press Ctrl+C to stop.");

    if config.web.open_browser {
        let _ = open::that_detached(&url);
    }

    tokio::select! {
        res = web::serve_listener(listener, config, shared, refresh_notify) => res?,
        _ = tokio::signal::ctrl_c() => {},
    }

    Ok(())
}
