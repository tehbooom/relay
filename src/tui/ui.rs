use chrono::Utc;
use ratatui::crossterm::event::KeyCode;
use ratatui::layout::{Alignment, Constraint, Direction, Layout, Rect};
use ratatui::style::{Color, Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::{Block, Borders, Cell, Clear, Padding, Paragraph, Row, Table, Wrap};
use ratatui::Frame;

use crate::config::SortOrder;
use crate::model::{BlockersCompleteness, ItemKind, TurnOwner};
use crate::rules::{format_reasons, format_status, StatusTone};
use crate::theme::ResolvedTheme;

use super::state::{AppState, TypeFilter};

const SPINNER_FRAMES: &[&str] = &["⠋", "⠙", "⠹", "⠸", "⠼", "⠴", "⠦", "⠧", "⠇", "⠏"];

pub fn render(frame: &mut Frame, state: &mut AppState) {
    let area = frame.area();
    let show_detail = state.show_detail_pane;
    let detail_height = if show_detail { 6 } else { 0 };
    let search_height = if state.search_active { 1u16 } else { 0 };
    let footer_height = 1u16;

    let chunks = Layout::default()
        .direction(Direction::Vertical)
        .constraints([
            Constraint::Min(3),
            Constraint::Length(detail_height),
            Constraint::Length(search_height),
            Constraint::Length(footer_height),
        ])
        .split(area);

    render_table(frame, state, chunks[0]);

    if show_detail {
        render_detail_pane(frame, state, chunks[1]);
    }

    if state.search_active {
        render_search_bar(frame, state, chunks[2]);
    }

    render_footer(frame, state, chunks[3]);

    if state.show_warnings_popup {
        render_warnings_popup(frame, state);
    }
    if state.show_help_popup {
        render_help_popup(frame, state);
    }
}

fn table_title_lines(state: &AppState) -> (Line<'static>, Line<'static>) {
    let visible_count = state.visible_items().len();
    let my_turn = state.my_turn_count();
    let theme = &state.theme;

    let org_pill = if state.configured_orgs.len() <= 1 {
        if let Some(org) = state.configured_orgs.first() {
            format!("[{org}]")
        } else {
            "[All Orgs]".to_string()
        }
    } else {
        match &state.org_filter {
            None => format!("[All Orgs ({})]", state.configured_orgs.len()),
            Some(org) => format!("[org: {org}]"),
        }
    };

    let mut badges: Vec<String> = Vec::new();
    if state.my_turn_only {
        badges.push("[My Turn]".into());
    }
    match state.type_filter {
        TypeFilter::PrsOnly => badges.push("[PRs]".into()),
        TypeFilter::IssuesOnly => badges.push("[Issues]".into()),
        TypeFilter::All => {}
    }
    if state.hide_merge_queue {
        badges.push("[No Queued]".into());
    }
    if state.hide_created_only_issues {
        badges.push("[No Created]".into());
    }
    if let Some(days) = state.max_age_days {
        badges.push(format!("[≤{days}d]"));
    }
    if !state.search_query.is_empty() {
        badges.push(format!("[/{}]", state.search_query));
    }
    if let Some(ref url) = state.web_url {
        badges.push(format!("[web: {url}]"));
    }

    let badges_str = if badges.is_empty() {
        String::new()
    } else {
        format!(" {}", badges.join(" "))
    };

    let left =
        format!(" relay · {org_pill} · My Turn: {my_turn} / Total: {visible_count}{badges_str} ");

    let sort_hint = sort_label(state.sort_order);
    let right = if state.is_loading {
        let spin = SPINNER_FRAMES[state.spinner_tick % SPINNER_FRAMES.len()];
        if state.from_cache {
            if let Some(updated) = state.last_updated {
                let rel = compact_relative(updated);
                format!(" {spin} Refreshing (cached {rel} ago)... ")
            } else {
                format!(" {spin} Refreshing... ")
            }
        } else {
            format!(" {spin} Refreshing... ")
        }
    } else if let Some(updated) = state.last_updated {
        let secs = (Utc::now() - updated).num_seconds().max(0);
        format!(" Updated {secs}s ago · sort:{sort_hint} ")
    } else {
        format!(" Waiting · sort:{sort_hint} ")
    };

    let left_line = Line::from(Span::styled(left, Style::default().fg(theme.title)));
    let right_style = Style::default().fg(if state.is_loading {
        theme.warning
    } else {
        theme.muted
    });
    let mut right_spans = vec![Span::styled(right, right_style)];
    if !state.warnings.is_empty() {
        right_spans.push(Span::styled(
            format!(" [! {} warn (w)] ", state.warnings.len()),
            Style::default().fg(theme.warning),
        ));
    }

    (left_line, Line::from(right_spans))
}

fn sort_label(order: SortOrder) -> &'static str {
    match order {
        SortOrder::Turn => "turn",
        SortOrder::Updated => "updated",
        SortOrder::Org => "org",
        SortOrder::Repo => "repo",
    }
}

fn render_search_bar(frame: &mut Frame, state: &AppState, area: Rect) {
    let theme = &state.theme;
    let query = &state.search_query;
    let text = format!("/ {query}_  (Enter: apply, Esc: clear)");
    frame.render_widget(
        Paragraph::new(Line::from(Span::styled(
            text,
            Style::default().fg(theme.info),
        ))),
        area,
    );
}

fn render_table(frame: &mut Frame, state: &mut AppState, area: Rect) {
    let theme = &state.theme;
    let show_org = state.configured_orgs.len() > 1;
    let visible_len = state.visible_items().len();
    let empty_loading = state.is_loading && state.items.is_empty();

    let (title_left, title_right) = table_title_lines(state);

    let mut constraints = vec![Constraint::Length(6)];
    if show_org {
        constraints.push(Constraint::Length(14));
    }
    constraints.extend([
        Constraint::Length(24),
        Constraint::Min(20),
        Constraint::Length(7),
        Constraint::Length(20),
        Constraint::Length(18),
    ]);

    let header_style = Style::default()
        .fg(theme.header)
        .add_modifier(Modifier::BOLD);
    let header_cells: Vec<Cell> = {
        let mut cells = vec![Cell::from("Type").style(header_style)];
        if show_org {
            cells.push(Cell::from("Org").style(header_style));
        }
        cells.extend([
            Cell::from("Repo").style(header_style),
            Cell::from("Title").style(header_style),
            Cell::from("Updated").style(header_style),
            Cell::from("Status").style(header_style),
            Cell::from("Reason").style(header_style),
        ]);
        cells
    };
    let header = Row::new(header_cells).height(1).bottom_margin(0);

    let border_style = Style::default().fg(theme.border);
    let block = Block::default()
        .borders(Borders::ALL)
        .padding(Padding::new(0, 1, 0, 0))
        .border_style(border_style)
        .title_top(title_left.left_aligned())
        .title_top(title_right.right_aligned());

    if visible_len == 0 {
        let msg = if empty_loading {
            let spin = SPINNER_FRAMES[state.spinner_tick % SPINNER_FRAMES.len()];
            let orgs = state.configured_orgs.join(", ");
            format!("{spin} Loading open work for {orgs}...")
        } else {
            "No matching open PRs or issues.".to_string()
        };
        frame.render_widget(
            Paragraph::new(msg)
                .block(block)
                .style(Style::default().fg(theme.muted)),
            area,
        );
        return;
    }

    struct RowParts {
        type_cell: Cell<'static>,
        org: Option<String>,
        repo: String,
        title: String,
        updated: String,
        status_cell: Cell<'static>,
        reason_cell: Cell<'static>,
        my_turn: bool,
    }

    let text_style = Style::default().fg(theme.text);

    let row_parts: Vec<RowParts> = state
        .visible_items()
        .into_iter()
        .map(|item| {
            let (type_label, type_style) = match item.kind {
                ItemKind::PullRequest => {
                    let draft = item.pr.as_ref().map(|p| p.is_draft).unwrap_or(false);
                    if draft {
                        ("PR*", Style::default().fg(theme.pr_draft))
                    } else {
                        ("PR", Style::default().fg(theme.pr))
                    }
                }
                ItemKind::Issue => ("Issue", Style::default().fg(theme.issue)),
            };
            let status = format_status(item);
            let status_style = tone_style(theme, status.tone);
            let reason = format_reasons(&item.reasons);
            let my_turn = item.assessment.turn.owner == TurnOwner::Me;
            let reason_style = if my_turn {
                Style::default().fg(theme.my_turn)
            } else {
                Style::default().fg(theme.muted)
            };
            RowParts {
                type_cell: Cell::from(Span::styled(type_label, type_style)),
                org: show_org.then(|| item.org.clone()),
                repo: format!("{}#{}", item.repo_short, item.number),
                title: item.title.clone(),
                updated: compact_relative(item.updated_at),
                status_cell: Cell::from(Span::styled(status.text, status_style)),
                reason_cell: Cell::from(Span::styled(reason, reason_style)),
                my_turn,
            }
        })
        .collect();

    let rows: Vec<Row> = row_parts
        .into_iter()
        .map(|parts| {
            let mut cells = vec![parts.type_cell];
            if let Some(org) = parts.org {
                cells.push(Cell::from(Span::styled(org, text_style)));
            }
            cells.extend([
                Cell::from(Span::styled(parts.repo, text_style)),
                Cell::from(Span::styled(parts.title, text_style)),
                Cell::from(Span::styled(
                    parts.updated,
                    Style::default().fg(theme.muted),
                )),
                parts.status_cell,
                parts.reason_cell,
            ]);
            if parts.my_turn {
                Row::new(cells).style(Style::default().add_modifier(Modifier::BOLD))
            } else {
                Row::new(cells)
            }
        })
        .collect();

    let table = Table::new(rows, constraints)
        .header(header)
        .block(block)
        .row_highlight_style(selection_style(theme))
        .highlight_symbol("▸ ");

    frame.render_stateful_widget(table, area, &mut state.table_state);
}

fn selection_style(theme: &ResolvedTheme) -> Style {
    let mut s = Style::default()
        .fg(theme.selection_fg)
        .add_modifier(Modifier::BOLD);
    if theme.selection_bg != Color::Reset {
        s = s.bg(theme.selection_bg);
    }
    s
}

fn render_detail_pane(frame: &mut Frame, state: &AppState, area: Rect) {
    let theme = &state.theme;
    let item = match state.selected_item() {
        Some(i) => i,
        None => {
            let block = Block::default()
                .borders(Borders::ALL)
                .title("Details")
                .border_style(Style::default().fg(theme.border));
            frame.render_widget(
                Paragraph::new("No item selected.")
                    .block(block)
                    .style(Style::default().fg(theme.muted)),
                area,
            );
            return;
        }
    };

    let rel = compact_relative(item.updated_at);
    let title_str = format!(
        "Selected: {}/{}#{} (updated {rel})",
        item.org, item.repo_short, item.number
    );

    let turn = &item.assessment.turn;
    let owner_label = match turn.owner {
        TurnOwner::Me => "YOU",
        TurnOwner::Others => "OTHERS",
        TurnOwner::None => "NONE",
        TurnOwner::Unknown => "UNKNOWN",
    };
    let turn_style = match turn.owner {
        TurnOwner::Me => Style::default().fg(theme.my_turn),
        TurnOwner::Unknown => Style::default().fg(theme.warning),
        TurnOwner::Others | TurnOwner::None => Style::default().fg(theme.muted),
    };
    let turn_line = Line::from(vec![
        Span::styled("Turn:     ", Style::default().fg(theme.detail_label)),
        Span::styled(
            format!("{owner_label} -> {} ({})", turn.action, turn.explanation),
            turn_style,
        ),
    ]);

    let blockers_line = blockers_text(item, theme);

    let reasons = format_reasons(&item.reasons);
    let mut meta = reasons;
    if let Some(ref pr) = item.pr {
        if !pr.assignees.is_empty() {
            meta.push_str(&format!(" | assignees: {}", pr.assignees.join(", ")));
        }
        if !pr.labels.is_empty() && meta.len() < 80 {
            meta.push_str(&format!(" | labels: {}", pr.labels.join(", ")));
        }
    } else if let Some(ref issue) = item.issue {
        if !issue.assignees.is_empty() {
            meta.push_str(&format!(" | assignees: {}", issue.assignees.join(", ")));
        }
    }

    let link_line = Line::from(vec![
        Span::styled("Link:     ", Style::default().fg(theme.detail_label)),
        Span::styled(item.url.clone(), Style::default().fg(theme.text)),
        Span::styled(
            format!("   [{meta} | Enter/o: open]"),
            Style::default().fg(theme.info),
        ),
    ]);

    let inner = Layout::default()
        .direction(Direction::Vertical)
        .constraints([
            Constraint::Length(1),
            Constraint::Length(1),
            Constraint::Length(1),
            Constraint::Length(1),
        ])
        .margin(1)
        .split(area);

    let block = Block::default()
        .borders(Borders::ALL)
        .title(title_str)
        .border_style(Style::default().fg(theme.border));

    let label = Style::default().fg(theme.detail_label);
    let body = Style::default().fg(theme.text);

    frame.render_widget(block, area);
    frame.render_widget(
        Paragraph::new(Line::from(vec![
            Span::styled("Title:    ", label),
            Span::styled(item.title.clone(), body),
        ]))
        .wrap(Wrap { trim: true }),
        inner[0],
    );
    frame.render_widget(
        Paragraph::new(turn_line).wrap(Wrap { trim: true }),
        inner[1],
    );
    frame.render_widget(
        Paragraph::new(blockers_line).wrap(Wrap { trim: true }),
        inner[2],
    );
    frame.render_widget(
        Paragraph::new(link_line).wrap(Wrap { trim: true }),
        inner[3],
    );
}

fn blockers_text(item: &crate::model::WorkItem, theme: &ResolvedTheme) -> Line<'static> {
    let label = Style::default().fg(theme.detail_label);
    let body = Style::default().fg(theme.text);
    let completeness = item.assessment.blockers_completeness;
    if item.assessment.blockers.is_empty() {
        let suffix = match completeness {
            BlockersCompleteness::Unknown | BlockersCompleteness::Partial => " (incomplete data)",
            BlockersCompleteness::Complete => "",
        };
        return Line::from(vec![
            Span::styled("Blockers: ", label),
            Span::styled(format!("None{suffix}"), body),
        ]);
    }
    let joined: String = item
        .assessment
        .blockers
        .iter()
        .map(|b| format!("{}: {}", b.code, b.detail))
        .collect::<Vec<_>>()
        .join("; ");
    let note = match completeness {
        BlockersCompleteness::Unknown | BlockersCompleteness::Partial => " [incomplete]",
        BlockersCompleteness::Complete => "",
    };
    Line::from(vec![
        Span::styled("Blockers: ", label),
        Span::styled(format!("{joined}{note}"), body),
    ])
}

fn render_footer(frame: &mut Frame, state: &AppState, area: Rect) {
    let theme = &state.theme;
    let key = Style::default().fg(theme.help_key);
    let hint = Style::default().fg(theme.help_text);

    let shortcuts: &[(&str, &str)] = &[
        ("j/k", ":move  "),
        ("Enter/o", ":open  "),
        ("r", ":refresh  "),
        ("m", ":my-turn  "),
        ("c", ":no-created  "),
        ("x", ":no-queued  "),
        ("a", ":age  "),
        ("t", ":type  "),
        ("g", ":org  "),
        ("/", ":filter  "),
        ("s", ":sort  "),
        ("d", ":details  "),
        ("?", ":help  "),
        ("q", ":quit"),
    ];

    let paragraph = if let Some(ref msg) = state.status_message {
        Paragraph::new(Line::from(vec![
            Span::styled(
                msg.clone(),
                Style::default().fg(theme.good).add_modifier(Modifier::BOLD),
            ),
            Span::raw("   "),
            Span::styled("?", key),
            Span::styled(":help", hint),
        ]))
    } else {
        let mut spans: Vec<Span> = Vec::new();
        for (k, label) in shortcuts {
            spans.push(Span::styled(*k, key));
            spans.push(Span::styled(*label, hint));
        }
        Paragraph::new(Line::from(spans))
    };

    frame.render_widget(paragraph.alignment(Alignment::Center), area);
}

fn render_warnings_popup(frame: &mut Frame, state: &AppState) {
    let theme = &state.theme;
    let area = centered_rect(60, 60, frame.area());
    frame.render_widget(Clear, area);

    let body = if state.warnings.is_empty() {
        "No warnings.".to_string()
    } else {
        state.warnings.join("\n")
    };

    let block = Block::default()
        .borders(Borders::ALL)
        .title("Warnings (w/Esc to close)")
        .border_style(Style::default().fg(theme.warning));
    let paragraph = Paragraph::new(body)
        .block(block)
        .wrap(Wrap { trim: true })
        .style(Style::default().fg(theme.text));
    frame.render_widget(paragraph, area);
}

fn render_help_popup(frame: &mut Frame, state: &AppState) {
    let theme = &state.theme;
    let area = centered_rect(70, 70, frame.area());
    frame.render_widget(Clear, area);

    let body = "\
Navigation
  j / k, ↑ / ↓       Move selection
  Home / End / G     Jump to first / last row
  PgUp / PgDn        Page up / down
  Enter / o          Open selected item in browser

Filters
  m                  My turn only
  c                  Hide created-only issues (you filed, no other activity)
  x                  Hide merge-queue / auto-merge PRs
  a                  Cycle max age: All, 7d, 14d, 30d, 90d, or configured max_age_days
  g                  Cycle organization filter
  t                  Cycle PR / Issue / All
  /                  Live filter (type in search bar)
                     Use !term to exclude, e.g. /!queued or auth !docs
                     Inline age: days:<N> or age:<N>d (e.g. /days:10 !queued)
  Esc                Clear filter / dismiss overlays

Display & refresh
  s                  Cycle sort: updated → org → repo → turn
  d                  Toggle detail pane
  r                  Refresh now
  w                  Warnings popup
  ?                  This help
  q / Ctrl+C         Quit

Theme
  Set [theme] in config.toml or run: relay --import-terminal-colors

Dismiss: ?, Esc, or q";

    let body = if let Some(ref url) = state.web_url {
        format!("{body}\n\nLocal web UI: {url}")
    } else {
        body.to_string()
    };

    let block = Block::default()
        .borders(Borders::ALL)
        .title("Help (? / Esc / q to close)")
        .border_style(Style::default().fg(theme.border));
    let paragraph = Paragraph::new(body.as_str())
        .block(block)
        .wrap(Wrap { trim: true })
        .style(Style::default().fg(theme.text));
    frame.render_widget(paragraph, area);
}

fn centered_rect(percent_x: u16, percent_y: u16, r: Rect) -> Rect {
    let popup_layout = Layout::default()
        .direction(Direction::Vertical)
        .constraints([
            Constraint::Percentage((100 - percent_y) / 2),
            Constraint::Percentage(percent_y),
            Constraint::Percentage((100 - percent_y) / 2),
        ])
        .split(r);

    Layout::default()
        .direction(Direction::Horizontal)
        .constraints([
            Constraint::Percentage((100 - percent_x) / 2),
            Constraint::Percentage(percent_x),
            Constraint::Percentage((100 - percent_x) / 2),
        ])
        .split(popup_layout[1])[1]
}

fn tone_style(theme: &ResolvedTheme, tone: StatusTone) -> Style {
    let color = match tone {
        StatusTone::Good => theme.good,
        StatusTone::Warning => theme.warning,
        StatusTone::Danger => theme.danger,
        StatusTone::Info => theme.info,
        StatusTone::Muted => theme.muted,
    };
    Style::default().fg(color)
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

#[allow(dead_code)]
pub fn is_printable_char(code: KeyCode) -> bool {
    matches!(code, KeyCode::Char(c) if !c.is_control())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::{Config, OrgConfig, SortOrder, ThemeConfig, WebConfig};
    use crate::model::{
        Assessment, BlockersCompleteness, ItemKind, Snapshot, Turn, TurnConfidence, TurnOwner,
        WorkItem,
    };
    use crate::tui::state::AppState;
    use chrono::Utc;
    use ratatui::backend::TestBackend;
    use ratatui::Terminal;

    fn buffer_as_string(terminal: &Terminal<TestBackend>) -> String {
        let buf = terminal.backend().buffer();
        (0..buf.area.height)
            .map(|y| {
                (0..buf.area.width)
                    .map(|x| buf[(x, y)].symbol())
                    .collect::<String>()
            })
            .collect::<Vec<_>>()
            .join("\n")
    }

    fn render_to_string(width: u16, height: u16, state: &mut AppState) -> String {
        let backend = TestBackend::new(width, height);
        let mut terminal = Terminal::new(backend).expect("terminal");
        terminal.draw(|frame| render(frame, state)).expect("draw");
        buffer_as_string(&terminal)
    }

    fn base_config(orgs: Vec<(&str, &str)>) -> Config {
        Config {
            refresh_interval_secs: 60,
            show_detail_pane: true,
            default_sort: SortOrder::Updated,
            hide_merge_queue: false,
            hide_created_only_issues: false,
            max_age_days: None,
            theme: ThemeConfig::default(),
            cache_enabled: true,
            cache_path: None,
            web: WebConfig::default(),
            orgs: orgs
                .into_iter()
                .map(|(name, host)| OrgConfig {
                    name: name.into(),
                    host: host.into(),
                    verify_repo: None,
                    include_repos: vec![],
                    exclude_repos: vec![],
                })
                .collect(),
        }
    }

    fn sample_item(
        node_id: &str,
        org: &str,
        repo_short: &str,
        number: u64,
        title: &str,
        kind: ItemKind,
        owner: TurnOwner,
    ) -> WorkItem {
        let now = Utc::now();
        WorkItem {
            node_id: node_id.into(),
            kind,
            host: "github.com".into(),
            org: org.into(),
            repo: format!("{org}/{repo_short}"),
            repo_short: repo_short.into(),
            is_private: false,
            number,
            title: title.into(),
            url: format!("https://github.com/{org}/{repo_short}/issues/{number}"),
            author: None,
            created_at: now,
            updated_at: now,
            reasons: vec!["needs-review".into()],
            issue: None,
            pr: None,
            assessment: Assessment {
                turn: Turn {
                    owner,
                    action: "review".into(),
                    confidence: TurnConfidence::High,
                    rule_ids: vec![],
                    explanation: "test".into(),
                },
                blockers: vec![],
                blockers_completeness: BlockersCompleteness::Complete,
            },
        }
    }

    #[test]
    fn render_empty_loading_shows_orgs_and_centered_footer() {
        let mut state = AppState::new(&base_config(vec![("acme", "github.com")]));
        state.items.clear();
        state.is_loading = true;

        let buf = render_to_string(120, 30, &mut state);
        assert!(buf.contains("Loading open work"));
        // Shortcut strip is wider than 120 cols; help hint still appears when the footer fits.
        let wide = render_to_string(150, 30, &mut state);
        assert!(wide.contains("?:help"));
        let footer = wide.lines().last().unwrap_or("");
        assert!(
            footer.starts_with(' '),
            "footer should be centered when it fits: {footer:?}"
        );
    }

    #[test]
    fn render_populated_multi_org_shows_separated_columns() {
        let config = base_config(vec![
            ("org-alpha", "github.com"),
            ("org-beta", "github.com"),
        ]);
        let mut state = AppState::new(&config);
        let pr = sample_item(
            "pr1",
            "org-alpha",
            "api",
            42,
            "Ship the widgets API",
            ItemKind::PullRequest,
            TurnOwner::Me,
        );
        let issue = sample_item(
            "iss1",
            "org-beta",
            "web",
            7,
            "Fix login redirect loop",
            ItemKind::Issue,
            TurnOwner::Others,
        );
        state.items = vec![pr, issue];
        state.is_loading = false;
        state.last_updated = Some(Utc::now());

        let buf = render_to_string(130, 30, &mut state);
        for col in [
            "Type", "Org", "Repo", "Title", "Updated", "Status", "Reason",
        ] {
            assert!(buf.contains(col), "missing column header {col}");
        }
        assert!(buf.contains("api#42"));
        assert!(buf.contains("Ship the widgets API"));
        assert!(buf.contains("Fix login redirect loop"));
    }

    #[test]
    fn render_single_org_hides_org_column() {
        let mut state = AppState::new(&base_config(vec![("solo-org", "github.com")]));
        state.items = vec![sample_item(
            "one",
            "solo-org",
            "svc",
            1,
            "Only org row",
            ItemKind::Issue,
            TurnOwner::Others,
        )];
        state.is_loading = false;
        state.last_updated = Some(Utc::now());

        let buf = render_to_string(120, 30, &mut state);
        assert!(buf.contains("Repo"));
        assert!(buf.contains("Title"));
        let header_row = buf.lines().nth(2).unwrap_or("");
        assert!(!header_row.contains("Org"));
    }

    #[test]
    fn render_cached_refresh_indicator() {
        let mut state = AppState::new(&base_config(vec![("acme", "github.com")]));
        let item = sample_item(
            "cached",
            "acme",
            "api",
            1,
            "Cached item",
            ItemKind::PullRequest,
            TurnOwner::Me,
        );
        let snapshot = Snapshot {
            schema_version: crate::model::SCHEMA_VERSION.into(),
            collected_at: Utc::now() - chrono::Duration::minutes(5),
            orgs: vec![],
            warnings: vec![],
            items: vec![item],
        };
        state.apply_cached_snapshot(snapshot);

        let buf = render_to_string(120, 30, &mut state);
        assert!(buf.contains("Refreshing (cached"));
    }

    #[test]
    fn render_narrow_terminal_and_overlays_do_not_panic() {
        let config = base_config(vec![("acme", "github.com")]);
        let mut item = sample_item(
            "n",
            "acme",
            "api",
            3,
            "Narrow layout",
            ItemKind::PullRequest,
            TurnOwner::Me,
        );
        item.updated_at = Utc::now();
        let mut state = AppState::new(&config);
        state.items = vec![item];
        state.is_loading = false;
        state.last_updated = Some(Utc::now());

        let _ = render_to_string(60, 18, &mut state);

        state.show_detail_pane = false;
        state.search_active = true;
        state.search_query = "auth".into();
        let buf = render_to_string(60, 18, &mut state);
        assert!(buf.contains('/'), "search bar should show /");

        state.search_active = false;
        state.show_help_popup = true;
        let buf = render_to_string(60, 18, &mut state);
        assert!(buf.contains("Help"));

        state.show_help_popup = false;
        state.show_warnings_popup = true;
        let buf = render_to_string(60, 18, &mut state);
        assert!(buf.contains("Warnings"));
    }
}
