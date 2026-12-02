mod state;
mod ui;

use std::collections::HashSet;
use std::io::{self, stdout};
use std::panic;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::thread;
use std::time::Duration;

use anyhow::Context;
use crossterm::event::{self, Event, KeyCode, KeyEventKind, KeyModifiers};
use crossterm::terminal::{
    disable_raw_mode, enable_raw_mode, EnterAlternateScreen, LeaveAlternateScreen,
};
use crossterm::ExecutableCommand;
use ratatui::backend::CrosstermBackend;
use ratatui::Terminal;
use tokio::sync::{mpsc, Notify, RwLock};
use tokio::task::JoinHandle;

use crate::config::Config;
use crate::gh;
use crate::model::{Snapshot, WorkItem};
use crate::web::WebSharedState;

use state::AppState;

enum RefreshEvent {
    Started,
    Finished(Result<Snapshot, String>),
}

struct TerminalGuard {
    alternate: bool,
}

impl TerminalGuard {
    fn enter() -> anyhow::Result<Self> {
        enable_raw_mode().context("enable raw mode")?;
        let mut out = stdout();
        out.execute(EnterAlternateScreen)
            .context("enter alternate screen")?;
        Ok(Self { alternate: true })
    }
}

impl Drop for TerminalGuard {
    fn drop(&mut self) {
        let _ = disable_raw_mode();
        if self.alternate {
            let _ = stdout().execute(LeaveAlternateScreen);
        }
    }
}

struct WebServerGuard(Option<JoinHandle<anyhow::Result<()>>>);

impl Drop for WebServerGuard {
    fn drop(&mut self) {
        if let Some(handle) = self.0.take() {
            handle.abort();
        }
    }
}

async fn set_web_loading(shared: &Arc<RwLock<WebSharedState>>, loading: bool) {
    let mut state = shared.write().await;
    state.is_loading = loading;
}

async fn update_web_on_success(shared: &Arc<RwLock<WebSharedState>>, snapshot: Snapshot) {
    let mut state = shared.write().await;
    let prev_items: Vec<WorkItem> = state
        .snapshot
        .as_ref()
        .map(|s| s.items.clone())
        .unwrap_or_default();

    let succeeded_orgs: HashSet<(String, String)> = snapshot
        .orgs
        .iter()
        .map(|meta| (meta.host.to_lowercase(), meta.org.to_lowercase()))
        .collect();

    if succeeded_orgs.is_empty() && !prev_items.is_empty() && !snapshot.warnings.is_empty() {
        if let Some(ref mut snap) = state.snapshot {
            snap.warnings = snapshot.warnings.clone();
        }
        state.is_loading = false;
        state.last_error = None;
        return;
    }

    if succeeded_orgs.is_empty() && snapshot.warnings.is_empty() {
        state.last_updated = Some(snapshot.collected_at);
        state.snapshot = Some(snapshot);
        state.from_cache = false;
        state.is_loading = false;
        state.last_error = None;
        return;
    }

    if !succeeded_orgs.is_empty() {
        state.from_cache = false;
    }

    let preserved: Vec<WorkItem> = prev_items
        .iter()
        .filter(|item| {
            !succeeded_orgs.contains(&(item.host.to_lowercase(), item.org.to_lowercase()))
        })
        .cloned()
        .collect();
    let mut combined = preserved;
    combined.extend(snapshot.items.clone());

    let mut merged = snapshot;
    merged.items = combined;
    state.snapshot = Some(merged);
    state.last_updated = state.snapshot.as_ref().map(|s| s.collected_at);
    state.is_loading = false;
    state.last_error = None;
}

async fn update_web_on_error(shared: &Arc<RwLock<WebSharedState>>, msg: String) {
    let mut state = shared.write().await;
    state.is_loading = false;
    state.last_error = Some(msg);
}

fn install_panic_hook() {
    let default_hook = panic::take_hook();
    panic::set_hook(Box::new(move |info| {
        let _ = disable_raw_mode();
        let _ = stdout().execute(LeaveAlternateScreen);
        default_hook(info);
    }));
}

pub async fn run(config: Config) -> anyhow::Result<()> {
    install_panic_hook();

    let cache_path = if config.cache_enabled {
        crate::cache::resolve_cache_path(&config).ok()
    } else {
        None
    };
    let cached_snapshot = cache_path
        .as_ref()
        .and_then(|path| crate::cache::load_cached_snapshot(path, &config));

    let mut state = AppState::new(&config);
    if let Some(ref cached) = cached_snapshot {
        state.apply_cached_snapshot(cached.clone());
    }
    let initial_items = state.items.clone();

    let shared_web = Arc::new(RwLock::new(WebSharedState {
        snapshot: cached_snapshot.clone(),
        is_loading: true,
        from_cache: cached_snapshot.is_some(),
        last_error: None,
        last_updated: cached_snapshot.as_ref().map(|s| s.collected_at),
    }));

    let refresh_notify = Arc::new(Notify::new());
    let mut _web_guard = WebServerGuard(None);

    if config.web.enabled {
        let listener = crate::web::bind_listener(&config.web.bind, config.web.port).await?;
        let web_url = format!(
            "http://{}:{}",
            config.web.bind,
            listener.local_addr()?.port()
        );
        state.web_url = Some(web_url.clone());
        if config.web.open_browser {
            let _ = open::that_detached(&web_url);
        }
        let serve_config = config.clone();
        let serve_shared = shared_web.clone();
        let serve_notify = refresh_notify.clone();
        _web_guard.0 = Some(tokio::spawn(crate::web::serve_listener(
            listener,
            serve_config,
            serve_shared,
            serve_notify,
        )));
    }

    let _guard = TerminalGuard::enter()?;

    let stdout = io::stdout();
    let backend = CrosstermBackend::new(stdout);
    let mut terminal = Terminal::new(backend).context("create terminal")?;
    terminal.clear().context("clear terminal")?;

    let interval_secs = state.refresh_interval_secs;

    let (result_tx, mut result_rx) = mpsc::channel::<RefreshEvent>(8);
    let in_flight = Arc::new(AtomicBool::new(false));

    let collector_config = config.clone();
    let notify = refresh_notify.clone();
    let in_flight_bg = in_flight.clone();
    let cache_path = cache_path.clone();
    let shared_web_bg = shared_web.clone();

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

                set_web_loading(&shared_web_bg, true).await;
                let _ = result_tx.send(RefreshEvent::Started).await;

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
                                let _ = crate::cache::save_snapshot_atomic(path, &snapshot);
                            }
                        }
                        Ok(snapshot)
                    }
                    Err(e) => Err(e),
                };
                let result = result.map_err(|e| e.to_string());
                match &result {
                    Ok(snapshot) => {
                        update_web_on_success(&shared_web_bg, snapshot.clone()).await;
                    }
                    Err(msg) => {
                        update_web_on_error(&shared_web_bg, msg.clone()).await;
                    }
                }
                in_flight_bg.store(false, Ordering::SeqCst);
                let _ = result_tx.send(RefreshEvent::Finished(result)).await;

                if interval_secs == 0 {
                    notify.notified().await;
                } else {
                    tokio::select! {
                        _ = tokio::time::sleep(Duration::from_secs(interval_secs)) => {},
                        _ = notify.notified() => {},
                    }
                }
            }
        })
    });

    let tick = Duration::from_millis(100);
    loop {
        while let Ok(event) = result_rx.try_recv() {
            match event {
                RefreshEvent::Started => {
                    state.is_loading = true;
                }
                RefreshEvent::Finished(Ok(snapshot)) => {
                    state.apply_snapshot(snapshot);
                }
                RefreshEvent::Finished(Err(msg)) => {
                    state.is_loading = false;
                    state.status_message = Some(format!("Refresh failed: {msg}"));
                }
            }
        }

        if state.is_loading {
            state.spinner_tick = state.spinner_tick.wrapping_add(1);
        }

        terminal.draw(|f| ui::render(f, &mut state))?;

        if event::poll(tick)? {
            if let Event::Key(key) = event::read()? {
                if key.kind != KeyEventKind::Press {
                    continue;
                }

                if state.show_help_popup {
                    match key.code {
                        KeyCode::Esc | KeyCode::Char('?') | KeyCode::Char('q') => {
                            state.show_help_popup = false;
                        }
                        _ => {}
                    }
                    continue;
                }

                if state.show_warnings_popup {
                    match key.code {
                        KeyCode::Esc | KeyCode::Char('w') | KeyCode::Char('q') => {
                            state.show_warnings_popup = false;
                        }
                        _ => {}
                    }
                    continue;
                }

                if state.search_active {
                    match key.code {
                        KeyCode::Enter => {
                            state.search_active = false;
                            state.status_message = None;
                            state.recompute_selection();
                        }
                        KeyCode::Esc => {
                            state.search_query.clear();
                            state.search_active = false;
                            state.status_message = None;
                            state.recompute_selection();
                        }
                        KeyCode::Backspace => {
                            state.search_query.pop();
                            state.recompute_selection();
                        }
                        KeyCode::Char(c) => {
                            state.search_query.push(c);
                            state.recompute_selection();
                        }
                        _ => {}
                    }
                    continue;
                }

                if key.code == KeyCode::Char('c') && key.modifiers.contains(KeyModifiers::CONTROL) {
                    break;
                }
                match key.code {
                    KeyCode::Char('q') => break,
                    KeyCode::Char('j') | KeyCode::Down => {
                        state.status_message = None;
                        state.select_next();
                    }
                    KeyCode::Char('k') | KeyCode::Up => {
                        state.status_message = None;
                        state.select_prev();
                    }
                    KeyCode::Home => {
                        state.status_message = None;
                        state.select_first();
                    }
                    KeyCode::End => {
                        state.status_message = None;
                        state.select_last();
                    }
                    KeyCode::Char('G') => {
                        state.status_message = None;
                        state.select_last();
                    }
                    KeyCode::PageDown => {
                        state.status_message = None;
                        state.page_down(10);
                    }
                    KeyCode::PageUp => {
                        state.status_message = None;
                        state.page_up(10);
                    }
                    KeyCode::Enter | KeyCode::Char('o') => {
                        if let Some(item) = state.selected_item() {
                            let url = item.url.clone();
                            match open::that_detached(&url) {
                                Ok(()) => {
                                    state.status_message = Some("Opened in browser".into());
                                }
                                Err(e) => {
                                    state.status_message = Some(format!("Failed to open URL: {e}"));
                                }
                            }
                        }
                    }
                    KeyCode::Char('r') => {
                        state.is_loading = true;
                        refresh_notify.notify_one();
                    }
                    KeyCode::Char('m') => state.toggle_my_turn(),
                    KeyCode::Char('c') => state.toggle_hide_created_only_issues(),
                    KeyCode::Char('x') => state.toggle_hide_merge_queue(),
                    KeyCode::Char('a') => state.cycle_max_age_days(),
                    KeyCode::Char('g') => state.cycle_org_filter(),
                    KeyCode::Char('t') => state.cycle_type_filter(),
                    KeyCode::Char('s') => state.cycle_sort_order(),
                    KeyCode::Char('/') => {
                        state.search_active = true;
                        state.status_message = None;
                    }
                    KeyCode::Esc => {
                        state.status_message = None;
                        if !state.search_query.is_empty() {
                            state.search_query.clear();
                            state.recompute_selection();
                        }
                    }
                    KeyCode::Char('d') => state.toggle_detail_pane(),
                    KeyCode::Char('w') => state.toggle_warnings_popup(),
                    KeyCode::Char('?') => state.toggle_help_popup(),
                    _ => {}
                }
            }
        }
    }

    Ok(())
}
