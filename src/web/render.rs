use chrono::Utc;

use crate::config::{Config, SortOrder};
use crate::model::{ItemKind, TurnOwner, WorkItem};
use crate::rules::{format_reasons, format_status, StatusTone};
use crate::web::{parse_query_pairs, WebSharedState};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WebTypeFilter {
    All,
    PrsOnly,
    IssuesOnly,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WebFilterParams {
    pub my_turn_only: bool,
    pub hide_merge_queue: bool,
    pub hide_created_only_issues: bool,
    pub max_age_days: Option<u64>,
    pub configured_max_age_days: Option<u64>,
    pub org_filter: Option<String>,
    pub type_filter: WebTypeFilter,
    pub sort_order: SortOrder,
    pub search_query: String,
}

impl WebFilterParams {
    pub fn from_query(query: &str, config: &Config) -> Self {
        let params = parse_query_pairs(query);
        let submitted = params.contains_key("submitted");

        let my_turn_only = if submitted {
            params.contains_key("my_turn")
        } else {
            false
        };

        let hide_merge_queue = if submitted {
            params.contains_key("hide_queued")
        } else {
            config.hide_merge_queue
        };

        let hide_created_only_issues = if submitted {
            params.contains_key("hide_created")
        } else {
            config.hide_created_only_issues
        };

        let org_filter = params.get("org").filter(|s| !s.is_empty()).cloned();

        let type_filter = match params.get("type").map(|s| s.as_str()) {
            Some("pr") | Some("prs") => WebTypeFilter::PrsOnly,
            Some("issue") | Some("issues") => WebTypeFilter::IssuesOnly,
            _ => WebTypeFilter::All,
        };

        let sort_order = match params.get("sort").map(|s| s.as_str()) {
            Some("turn") => SortOrder::Turn,
            Some("org") => SortOrder::Org,
            Some("repo") => SortOrder::Repo,
            _ => {
                if submitted {
                    SortOrder::Updated
                } else {
                    config.default_sort
                }
            }
        };

        let max_age_days = if submitted {
            params.get("days").and_then(|s| {
                if s.is_empty() {
                    None
                } else {
                    s.parse().ok().and_then(|n: u64| (n > 0).then_some(n))
                }
            })
        } else {
            config.max_age_days
        };

        let search_query = params.get("q").cloned().unwrap_or_default();

        Self {
            my_turn_only,
            hide_merge_queue,
            hide_created_only_issues,
            max_age_days,
            configured_max_age_days: config.max_age_days,
            org_filter,
            type_filter,
            sort_order,
            search_query,
        }
    }

    pub fn filter_and_sort<'a>(&self, items: &'a [WorkItem]) -> Vec<&'a WorkItem> {
        let mut out: Vec<&WorkItem> = items.iter().filter(|i| self.matches(i)).collect();
        self.sort_items(&mut out);
        out
    }

    fn matches(&self, item: &WorkItem) -> bool {
        if self.my_turn_only && item.assessment.turn.owner != TurnOwner::Me {
            return false;
        }
        if self.hide_merge_queue
            && item.pr.as_ref().is_some_and(|p| {
                p.merge.queue_status.in_queue == Some(true) || p.merge.auto_merge_enabled
            })
        {
            return false;
        }
        if self.hide_created_only_issues && crate::rules::is_created_only_issue(item) {
            return false;
        }
        if let Some(days) = self.max_age_days {
            if !crate::rules::is_within_days(item, days, Utc::now()) {
                return false;
            }
        }
        if let Some(ref org) = self.org_filter {
            if &item.org != org {
                return false;
            }
        }
        match self.type_filter {
            WebTypeFilter::All => {}
            WebTypeFilter::PrsOnly if item.kind != ItemKind::PullRequest => return false,
            WebTypeFilter::IssuesOnly if item.kind != ItemKind::Issue => return false,
            _ => {}
        }
        if !self.search_query.is_empty() {
            let blob = item_search_blob(item);
            let now = Utc::now();
            for token in self.search_query.split_whitespace() {
                if let Some(days) = parse_search_age_days(token) {
                    if !crate::rules::is_within_days(item, days, now) {
                        return false;
                    }
                    continue;
                }
                if token.len() > 1 && token.starts_with('!') {
                    let exclude = &token[1..];
                    if token_matches_blob(exclude, &blob) {
                        return false;
                    }
                } else if !token_matches_blob(token, &blob) {
                    return false;
                }
            }
        }
        true
    }

    fn sort_items(&self, items: &mut Vec<&WorkItem>) {
        match self.sort_order {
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

    pub fn age_day_presets(&self) -> Vec<u64> {
        const BASE: [u64; 4] = [7, 14, 30, 90];
        let mut presets: Vec<u64> = BASE.to_vec();
        if let Some(d) = self.configured_max_age_days {
            if d > 0 && !presets.contains(&d) {
                presets.push(d);
            }
        }
        presets.sort_unstable();
        presets.dedup();
        presets
    }
}

fn turn_sort_priority(owner: TurnOwner) -> u8 {
    match owner {
        TurnOwner::Me => 0,
        TurnOwner::Unknown => 1,
        TurnOwner::Others => 2,
        TurnOwner::None => 3,
    }
}

fn item_search_blob(item: &WorkItem) -> String {
    let status_text = format_status(item).text;
    let reasons_text = format_reasons(&item.reasons);
    let number = item.number.to_string();
    [
        item.org.as_str(),
        item.repo.as_str(),
        item.repo_short.as_str(),
        item.title.as_str(),
        number.as_str(),
        status_text.as_str(),
        reasons_text.as_str(),
    ]
    .join(" ")
    .to_lowercase()
}

fn token_matches_blob(token: &str, blob: &str) -> bool {
    blob.contains(&token.to_lowercase())
}

fn parse_search_age_days(token: &str) -> Option<u64> {
    let lower = token.to_ascii_lowercase();
    let rest = if let Some(s) = lower.strip_prefix("days:") {
        s
    } else if let Some(s) = lower.strip_prefix("age:") {
        s.strip_suffix('d').unwrap_or(s)
    } else {
        return None;
    };
    let n = rest.parse::<u64>().ok()?;
    (n > 0).then_some(n)
}

pub fn escape_html(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for c in s.chars() {
        match c {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            '\'' => out.push_str("&#39;"),
            _ => out.push(c),
        }
    }
    out
}

pub const STYLESHEET: &str = r#"body {
  background-color: #0c0a1d;
  background-image: radial-gradient(#261e4a 1px, transparent 1px);
  background-size: 16px 16px;
  font-family: Verdana, Tahoma, Geneva, Arial, sans-serif;
  font-size: 13px;
  color: #e8f1ff;
  margin: 0;
  padding: 14px;
}
#container {
  max-width: 1220px;
  margin: 0 auto;
  border: 3px outset #6a53a6;
  outline: 2px solid #00e5ff;
  padding: 18px 20px;
  background-color: #14102b;
  box-shadow: 8px 8px 0px #060410;
}
h1, h2, h3 {
  font-family: "Trebuchet MS", Verdana, Arial, sans-serif;
  color: #4ce8ff;
  margin-top: 0;
}
.header-banner {
  border: 2px inset #564196;
  padding: 14px 18px 12px 18px;
  text-align: center;
  background: linear-gradient(180deg, #251852 0%, #161033 100%);
  margin-bottom: 12px;
}
.header-logo {
  display: block;
  margin: 0 auto 8px auto;
  max-width: 360px;
  width: 65%;
  height: auto;
}
.header-subtitle {
  margin: 0;
  font-family: "Courier New", Courier, monospace;
  font-size: 12px;
  color: #e0a8ff;
  letter-spacing: 1.5px;
  text-transform: uppercase;
}
.btn-icon {
  height: 18px;
  width: auto;
  vertical-align: middle;
  margin-right: 6px;
}
.refresh-btn {
  padding: 5px 14px;
  font-size: 13px;
  margin-top: 6px;
}
hr.divider {
  border: 0;
  height: 2px;
  background: linear-gradient(90deg, #00e5ff 0%, #e040fb 50%, #00e5ff 100%);
  margin: 12px 0;
}
a:link { color: #4ce8ff; text-decoration: none; }
a:hover { color: #ff62e5; text-decoration: underline; }
a:visited { color: #b892ff; text-decoration: none; }
button, .btn {
  display: inline-block;
  background: linear-gradient(180deg, #3b2878 0%, #241752 100%);
  color: #e8f1ff;
  border: 2px outset #8d74d6;
  padding: 4px 12px;
  font-family: Verdana, Tahoma, sans-serif;
  font-size: 12px;
  font-weight: bold;
  cursor: pointer;
  text-decoration: none;
}
button:hover, .btn:hover {
  background: linear-gradient(180deg, #00d0eb 0%, #0097b2 100%);
  color: #0b081b;
  border-color: #70f3ff;
  text-decoration: none;
}
button:active, .btn:active {
  border-style: inset;
}
.status-pill {
  text-align: center;
  padding: 10px 12px;
  margin: 10px 0;
  border: 2px inset #4e3b8a;
  background-color: #1a1438;
  line-height: 1.7;
}
.status-pill strong { color: #4ce8ff; }
.warn-box {
  border: 2px outset #e040fb;
  background-color: #2e1233;
  color: #ffd6f5;
  padding: 10px 14px;
  margin: 10px 0;
}
.warn-box strong { color: #ff62e5; }
.filter-bar {
  border: 2px outset #564196;
  padding: 10px 12px;
  margin: 10px 0;
  background-color: #1c163d;
  line-height: 2.1;
}
.filter-bar label {
  margin-right: 10px;
  white-space: nowrap;
  color: #d6ccff;
}
.filter-bar select,
.filter-bar input[type="text"] {
  background-color: #0b091a;
  color: #e8f1ff;
  border: 2px inset #5a4596;
  padding: 3px 6px;
  font-family: Verdana, Tahoma, sans-serif;
  font-size: 12px;
}
.filter-bar select:focus,
.filter-bar input[type="text"]:focus {
  outline: 1px solid #00e5ff;
}
table.work {
  border: 2px outset #5c489e;
  border-collapse: collapse;
  width: 100%;
  margin-top: 10px;
}
table.work th {
  background: linear-gradient(180deg, #2d1e63 0%, #1f1447 100%);
  color: #4ce8ff;
  font-family: "Courier New", Courier, monospace;
  font-size: 12px;
  text-transform: uppercase;
  letter-spacing: 0.5px;
  font-weight: bold;
  padding: 7px 8px;
  text-align: left;
  border-bottom: 2px solid #e040fb;
  border-right: 1px solid #352963;
}
table.work td {
  padding: 6px 8px;
  vertical-align: top;
  border-bottom: 1px solid #2a2152;
  border-right: 1px solid #241c47;
}
table.work tbody tr:nth-child(odd) { background-color: #15112e; }
table.work tbody tr:nth-child(even) { background-color: #1b163a; }
table.work tbody tr:hover { background-color: #251d52; }
table.work tbody tr.my-turn {
  background-color: #162645;
  box-shadow: inset 3px 0 0 #00e5ff;
}
table.work tbody tr.my-turn:hover { background-color: #1d3259; }
.badge {
  display: inline-block;
  font-family: "Courier New", Courier, monospace;
  font-size: 11px;
  font-weight: bold;
  padding: 1px 6px;
  border: 1px solid #564196;
  background-color: #21184a;
  color: #e8f1ff;
}
.badge-pr { border-color: #00b8d4; color: #4ce8ff; background-color: #0e2738; }
.badge-draft { border-color: #5b5280; color: #a79ec7; background-color: #1d1836; }
.badge-issue { border-color: #d946ef; color: #f58bff; background-color: #301440; }
.status-badge {
  display: inline-block;
  font-family: "Courier New", Courier, monospace;
  font-size: 11px;
  font-weight: bold;
  padding: 2px 6px;
  white-space: nowrap;
}
.reason-me { color: #4ce8ff; font-weight: bold; }
.reason-other { color: #b7aed9; }
.mono { font-family: "Courier New", Courier, monospace; font-size: 12px; }
.updated-cell { color: #a79ec7; white-space: nowrap; }
.footer {
  text-align: center;
  margin-top: 12px;
  font-family: "Courier New", Courier, monospace;
  font-size: 11px;
  color: #9e94c4;
}
.retro-pill {
  display: inline-block;
  border: 2px outset #6a53a6;
  background-color: #1e1642;
  color: #c7d2fe;
  padding: 2px 7px;
  margin: 0 3px;
  font-size: 10px;
  letter-spacing: 0.5px;
}
details { margin-top: 4px; }
details summary {
  cursor: pointer;
  color: #c29dff;
  font-family: "Courier New", Courier, monospace;
  font-size: 11px;
}
details summary:hover { color: #ff62e5; }
.detail-box {
  margin-top: 5px;
  padding: 6px 8px;
  background-color: #0f0c24;
  border: 1px inset #4e3b8a;
  font-size: 11px;
  color: #d5dcf5;
  line-height: 1.5;
}
.detail-box p { margin: 2px 0; }
.detail-box strong { color: #4ce8ff; }
"#;

pub fn render_404() -> String {
    r#"<!DOCTYPE html>
<html><head><title>404 — Relay</title><link rel="icon" type="image/png" href="/favicon.png"><link rel="stylesheet" href="/style.css"></head>
<body><div id="container"><h1>404 Not Found</h1><p>The path you requested does not exist on this local Relay viewer.</p>
<p><a href="/">← Back to dashboard</a></p></div></body></html>"#
        .to_string()
}

pub fn render_page(config: &Config, state: &WebSharedState, query: &str) -> String {
    let filters = WebFilterParams::from_query(query, config);
    let orgs: Vec<String> = config.orgs.iter().map(|o| o.name.clone()).collect();
    let multi_org = orgs.len() > 1;

    let items: &[WorkItem] = state
        .snapshot
        .as_ref()
        .map(|s| s.items.as_slice())
        .unwrap_or(&[]);
    let warnings: &[String] = state
        .snapshot
        .as_ref()
        .map(|s| s.warnings.as_slice())
        .unwrap_or(&[]);

    let visible = filters.filter_and_sort(items);
    let total = items.len();
    let visible_count = visible.len();
    let my_turn_count = items
        .iter()
        .filter(|i| i.assessment.turn.owner == TurnOwner::Me)
        .count();

    let meta_refresh = if state.is_loading {
        r#"<meta http-equiv="refresh" content="5">"#.to_string()
    } else if config.refresh_interval_secs > 0 {
        format!(
            r#"<meta http-equiv="refresh" content="{}">"#,
            config.refresh_interval_secs
        )
    } else {
        String::new()
    };

    let status_text = render_status_line(state);
    let warning_html = render_warnings(warnings, state.last_error.as_deref());
    let filter_html = render_filter_form(config, &filters, &orgs, query);
    let table_html = render_table(&visible, multi_org);
    let return_to = if query.is_empty() {
        "/".to_string()
    } else {
        format!("/?{}", query)
    };

    format!(
        r#"<!DOCTYPE html>
<html lang="en">
<head>
<meta charset="utf-8">
<title>RELAY — Local GitHub Open Work</title>
<link rel="icon" type="image/png" href="/favicon.png">
{meta_refresh}
<link rel="stylesheet" href="/style.css">
</head>
<body>
<div id="container">
<div class="header-banner">
<img src="/assets/relay_horizontal.png" alt="RELAY — Local GitHub Open Work" class="header-logo">
<p class="header-subtitle"><em>Local GitHub Open Work · Read-Only · Multi-Org · Pure HTML &amp; CSS</em></p>
</div>
<hr class="divider">
<div class="status-pill">
<strong>Orgs:</strong> {orgs_list} ·
<strong>My Turn:</strong> {my_turn} / <strong>Visible:</strong> {visible} (<strong>Total:</strong> {total})
<br>{status_line}
<br>
<form method="POST" action="/refresh" style="display:inline">
<input type="hidden" name="return_to" value="{return_to}">
<button type="submit" class="refresh-btn"><img src="/assets/relay_r.png" class="btn-icon" alt="">Refresh Open Work</button>
</form>
· <a href="/api/snapshot.json">snapshot.json</a>
</div>
{warnings}
{filters}
{table}
<hr class="divider">
<div class="footer">
<span class="retro-pill">PURE HTML + CSS</span>
<span class="retro-pill">ZERO JAVASCRIPT</span>
<span class="retro-pill">READ-ONLY</span>
<span class="retro-pill">LOCALHOST</span>
</div>
</div>
</body>
</html>"#,
        meta_refresh = meta_refresh,
        orgs_list = escape_html(&orgs.join(", ")),
        my_turn = my_turn_count,
        visible = visible_count,
        total = total,
        status_line = status_text,
        return_to = escape_html(&return_to),
        warnings = warning_html,
        filters = filter_html,
        table = table_html,
    )
}

fn render_status_line(state: &WebSharedState) -> String {
    if state.is_loading {
        if state.from_cache {
            if let Some(ts) = state.last_updated {
                let rel = compact_relative(ts);
                return escape_html(&format!("Refreshing... (cached {rel} ago)"));
            }
            return "Refreshing... (cached)".to_string();
        }
        return "Loading open work from GitHub...".to_string();
    }
    if let Some(ts) = state.last_updated {
        let rfc = ts.to_rfc3339();
        let rel = compact_relative(ts);
        return format!(
            r#"Last updated: <span title="{rfc}">{rel} ago</span>"#,
            rfc = escape_html(&rfc),
            rel = escape_html(&rel),
        );
    }
    if let Some(ref err) = state.last_error {
        return format!("<strong>Error:</strong> {}", escape_html(err));
    }
    "No data yet.".to_string()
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

fn render_warnings(warnings: &[String], last_error: Option<&str>) -> String {
    if warnings.is_empty() && last_error.is_none() {
        return String::new();
    }
    let mut lines = Vec::new();
    for w in warnings {
        lines.push(format!("<li>{}</li>", escape_html(w)));
    }
    if let Some(e) = last_error {
        lines.push(format!("<li>{}</li>", escape_html(e)));
    }
    format!(
        r#"<div class="warn-box"><strong>Warnings</strong><ul>{}</ul></div>"#,
        lines.join("\n")
    )
}

fn render_filter_form(
    _config: &Config,
    filters: &WebFilterParams,
    orgs: &[String],
    _query: &str,
) -> String {
    let org_options = {
        let mut s = String::from(r#"<option value="">All Orgs</option>"#);
        for o in orgs {
            let sel = filters.org_filter.as_deref() == Some(o.as_str());
            s.push_str(&format!(
                r#"<option value="{}"{}>{}</option>"#,
                escape_html(o),
                if sel { " selected" } else { "" },
                escape_html(o),
            ));
        }
        s
    };

    let type_sel = |v: &str, want: WebTypeFilter| {
        let cur = match want {
            WebTypeFilter::All => "all",
            WebTypeFilter::PrsOnly => "pr",
            WebTypeFilter::IssuesOnly => "issue",
        };
        if v == cur {
            " selected"
        } else {
            ""
        }
    };

    let sort_sel = |v: &str, want: SortOrder| {
        let cur = match want {
            SortOrder::Updated => "updated",
            SortOrder::Turn => "turn",
            SortOrder::Org => "org",
            SortOrder::Repo => "repo",
        };
        if v == cur {
            " selected"
        } else {
            ""
        }
    };

    let days_options = {
        let mut s = String::from(r#"<option value="">All time</option>"#);
        for d in filters.age_day_presets() {
            let sel = filters.max_age_days == Some(d);
            s.push_str(&format!(
                r#"<option value="{d}"{}>{d} days</option>"#,
                if sel { " selected" } else { "" }
            ));
        }
        s
    };

    let q = escape_html(&filters.search_query);
    let my_turn_chk = if filters.my_turn_only { " checked" } else { "" };
    let hide_q = if filters.hide_merge_queue {
        " checked"
    } else {
        ""
    };
    let hide_c = if filters.hide_created_only_issues {
        " checked"
    } else {
        ""
    };

    format!(
        r#"<div class="filter-bar">
<form method="GET" action="/">
<input type="hidden" name="submitted" value="1">
<label>Org <select name="org">{org_options}</select></label>
<label>Type <select name="type">
<option value="all"{t_all}>All</option>
<option value="pr"{t_pr}>PRs Only</option>
<option value="issue"{t_issue}>Issues Only</option>
</select></label>
<label>Sort <select name="sort">
<option value="updated"{s_upd}>Updated (Newest)</option>
<option value="turn"{s_turn}>My Turn First</option>
<option value="org"{s_org}>Org</option>
<option value="repo"{s_repo}>Repo</option>
</select></label>
<label>Age <select name="days">{days_options}</select></label>
<label>Search <input type="text" name="q" value="{q}" placeholder="filter text, !exclude, days:10" size="40"></label>
<br>
<label><input type="checkbox" name="my_turn" value="1"{my_turn_chk}> My Turn Only</label>
<label><input type="checkbox" name="hide_queued" value="1"{hide_q}> Hide Queued/Auto-Merge</label>
<label><input type="checkbox" name="hide_created" value="1"{hide_c}> Hide Created-Only Issues</label>
<button type="submit">Apply Filters</button>
<a class="btn" href="/" style="margin-left:8px">Reset Defaults</a>
</form>
</div>"#,
        org_options = org_options,
        t_all = type_sel("all", filters.type_filter),
        t_pr = type_sel("pr", WebTypeFilter::PrsOnly),
        t_issue = type_sel("issue", WebTypeFilter::IssuesOnly),
        s_upd = sort_sel("updated", filters.sort_order),
        s_turn = sort_sel("turn", SortOrder::Turn),
        s_org = sort_sel("org", SortOrder::Org),
        s_repo = sort_sel("repo", SortOrder::Repo),
        days_options = days_options,
        q = q,
        my_turn_chk = my_turn_chk,
        hide_q = hide_q,
        hide_c = hide_c,
    )
}

fn render_table(items: &[&WorkItem], multi_org: bool) -> String {
    if items.is_empty() {
        return r#"<p><em>No items match the current filters.</em></p>"#.to_string();
    }

    let org_th = if multi_org { "<th>Org</th>" } else { "" };

    let mut rows = String::new();
    for item in items {
        let my_turn = item.assessment.turn.owner == TurnOwner::Me;
        let row_class = if my_turn { r#" class="my-turn""# } else { "" };

        let type_badge = match item.kind {
            ItemKind::PullRequest => {
                if item.pr.as_ref().is_some_and(|p| p.is_draft) {
                    r#"<span class="badge badge-draft">PR*</span>"#
                } else {
                    r#"<span class="badge badge-pr">PR</span>"#
                }
            }
            ItemKind::Issue => r#"<span class="badge badge-issue">Issue</span>"#,
        };

        let org_td = if multi_org {
            format!("<td>{}</td>", escape_html(&item.org))
        } else {
            String::new()
        };

        let repo = format!("{}#{}", item.repo_short, item.number);
        let title = escape_html(&item.title);
        let url = escape_html(&item.url);
        let details = render_details(item);
        let updated_rfc = escape_html(&item.updated_at.to_rfc3339());
        let updated_rel = escape_html(&compact_relative(item.updated_at));

        let badge = format_status(item);
        let status_style = status_tone_css(badge.tone);
        let status_html = format!(
            r#"<span class="status-badge" style="{status_style}">{}</span>"#,
            escape_html(&badge.text),
            status_style = status_style,
        );

        let reason = format_reasons(&item.reasons);
        let reason_html = if my_turn {
            format!(r#"<span class="reason-me">{}</span>"#, escape_html(&reason))
        } else {
            format!(
                r#"<span class="reason-other">{}</span>"#,
                escape_html(&reason)
            )
        };

        rows.push_str(&format!(
            r#"<tr{row_class}>
<td>{type_badge}</td>
{org_td}
<td class="mono">{repo}</td>
<td><a href="{url}" target="_blank" rel="noopener noreferrer">{title}</a>{details}</td>
<td class="mono updated-cell" title="{updated_rfc}">{updated_rel}</td>
<td>{status_html}</td>
<td>{reason_html}</td>
</tr>"#,
            row_class = row_class,
            type_badge = type_badge,
            org_td = org_td,
            repo = escape_html(&repo),
            url = url,
            title = title,
            details = details,
            updated_rfc = updated_rfc,
            updated_rel = updated_rel,
            status_html = status_html,
            reason_html = reason_html,
        ));
    }

    format!(
        r#"<table class="work">
<thead><tr>
<th>Type</th>{org_th}<th>Repo</th><th>Title</th><th>Updated</th><th>Status</th><th>Reason</th>
</tr></thead>
<tbody>{rows}</tbody>
</table>"#,
        org_th = org_th,
        rows = rows,
    )
}

fn render_details(item: &WorkItem) -> String {
    let turn = &item.assessment.turn;
    let blockers: String = item
        .assessment
        .blockers
        .iter()
        .map(|b| {
            if b.detail.is_empty() {
                escape_html(&b.code)
            } else {
                format!("{}: {}", escape_html(&b.code), escape_html(&b.detail))
            }
        })
        .collect::<Vec<_>>()
        .join(", ");

    let (assignees, labels) = match item.kind {
        ItemKind::PullRequest => {
            let pr = item.pr.as_ref();
            (
                pr.map(|p| p.assignees.join(", ")).unwrap_or_default(),
                pr.map(|p| p.labels.join(", ")).unwrap_or_default(),
            )
        }
        ItemKind::Issue => {
            let iss = item.issue.as_ref();
            (
                iss.map(|i| i.assignees.join(", ")).unwrap_or_default(),
                iss.map(|i| i.labels.join(", ")).unwrap_or_default(),
            )
        }
    };

    let blockers_cell = if blockers.is_empty() {
        "<em>none</em>".to_string()
    } else {
        blockers
    };
    format!(
        r#" <details><summary>details</summary>
<div class="mono detail-box">
<p><strong>Turn:</strong> {} ({}) — {}</p>
<p><strong>Rules:</strong> {}</p>
<p><strong>Blockers</strong> [{}]: {}</p>
<p><strong>Assignees:</strong> {}</p>
<p><strong>Labels:</strong> {}</p>
</div></details>"#,
        escape_html(&format!("{:?}", turn.owner)),
        escape_html(&turn.action),
        escape_html(&turn.explanation),
        escape_html(&turn.rule_ids.join(", ")),
        escape_html(&format!("{:?}", item.assessment.blockers_completeness)),
        blockers_cell,
        escape_html(&assignees),
        escape_html(&labels),
    )
}

fn status_tone_css(tone: StatusTone) -> &'static str {
    match tone {
        StatusTone::Good => "background-color:#0d2f26;color:#4bffb5;border:1px solid #24b87e;",
        StatusTone::Warning => "background-color:#33260f;color:#ffd166;border:1px solid #d99b26;",
        StatusTone::Danger => "background-color:#3a1124;color:#ff5c93;border:1px solid #e0366f;",
        StatusTone::Info => "background-color:#0e293d;color:#4ce8ff;border:1px solid #00b8d4;",
        StatusTone::Muted => "background-color:#201b3b;color:#aba2cc;border:1px solid #4a3e7a;",
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::{OrgConfig, ThemeConfig, WebConfig};
    use crate::model::{
        Assessment, BlockersCompleteness, ItemKind, MergeConflicts, MergeInfo, MergeQueueStatus,
        MergeReadiness, OrgSnapshotMeta, PrDetails, PrReviews, QueueAvailability, Snapshot, Turn,
        TurnConfidence, TurnOwner, SCHEMA_VERSION,
    };
    use chrono::TimeZone;

    fn test_config() -> Config {
        Config {
            refresh_interval_secs: 120,
            show_detail_pane: true,
            default_sort: SortOrder::Updated,
            hide_merge_queue: true,
            hide_created_only_issues: true,
            max_age_days: Some(30),
            theme: ThemeConfig::default(),
            cache_enabled: true,
            cache_path: None,
            web: WebConfig::default(),
            orgs: vec![OrgConfig {
                name: "acme".into(),
                host: "github.com".into(),
                verify_repo: None,
                include_repos: vec![],
                exclude_repos: vec![],
            }],
        }
    }

    fn sample_item(title: &str, owner: TurnOwner) -> WorkItem {
        let ts = Utc.with_ymd_and_hms(2024, 6, 1, 12, 0, 0).unwrap();
        WorkItem {
            node_id: "n1".into(),
            kind: ItemKind::PullRequest,
            host: "github.com".into(),
            org: "acme".into(),
            repo: "acme/api".into(),
            repo_short: "api".into(),
            is_private: false,
            number: 1,
            title: title.into(),
            url: "https://example.com".into(),
            author: None,
            created_at: ts,
            updated_at: ts,
            reasons: vec!["authored".into()],
            issue: None,
            pr: Some(PrDetails {
                is_draft: false,
                assignees: vec![],
                labels: vec![],
                head_oid: None,
                reviews: PrReviews::default(),
                ci: Default::default(),
                merge: MergeInfo {
                    conflicts: MergeConflicts::None,
                    readiness: MergeReadiness::Unknown,
                    queue_status: MergeQueueStatus {
                        availability: QueueAvailability::Available,
                        in_queue: None,
                        ..Default::default()
                    },
                    auto_merge_enabled: false,
                },
            }),
            assessment: Assessment {
                turn: Turn {
                    owner,
                    action: "review".into(),
                    confidence: TurnConfidence::High,
                    rule_ids: vec![],
                    explanation: String::new(),
                },
                blockers: vec![],
                blockers_completeness: BlockersCompleteness::Unknown,
            },
        }
    }

    #[test]
    fn escape_html_neutralizes_script_tags() {
        let evil = "<script>alert(1)</script>";
        assert_eq!(escape_html(evil), "&lt;script&gt;alert(1)&lt;/script&gt;");
        let item = sample_item(evil, TurnOwner::Me);
        let snap = Snapshot {
            schema_version: SCHEMA_VERSION.into(),
            collected_at: Utc::now(),
            orgs: vec![OrgSnapshotMeta {
                host: "github.com".into(),
                org: "acme".into(),
                viewer_login: None,
                viewer_teams: vec![],
                capabilities: Default::default(),
            }],
            warnings: vec![],
            items: vec![item],
        };
        let state = WebSharedState {
            snapshot: Some(snap),
            is_loading: false,
            ..Default::default()
        };
        let html = render_page(&test_config(), &state, "submitted=1");
        assert!(!html.to_lowercase().contains("<script"));
        assert!(html.contains("&lt;script&gt;"));
    }

    #[test]
    fn from_query_uses_config_defaults_without_submitted() {
        let config = test_config();
        let p = WebFilterParams::from_query("", &config);
        assert!(p.hide_merge_queue);
        assert!(p.hide_created_only_issues);
        assert!(!p.my_turn_only);
        assert_eq!(p.max_age_days, Some(30));
    }

    #[test]
    fn from_query_respects_unchecked_boxes_when_submitted() {
        let config = test_config();
        let p = WebFilterParams::from_query("submitted=1", &config);
        assert!(!p.hide_merge_queue);
        assert!(!p.hide_created_only_issues);
    }

    #[test]
    fn filter_my_turn_hide_flags_days_negation_and_inline_days() {
        let config = test_config();
        let now = Utc::now();
        let mut me = sample_item("mine", TurnOwner::Me);
        me.updated_at = now;
        let mut other = sample_item("other", TurnOwner::Others);
        other.updated_at = now - chrono::Duration::days(20);
        let mut queued = sample_item("queued", TurnOwner::Others);
        queued.updated_at = now;
        if let Some(ref mut pr) = queued.pr {
            pr.merge.auto_merge_enabled = true;
        }

        let items = vec![me.clone(), other, queued];
        let mut p = WebFilterParams::from_query("submitted=1&my_turn=1", &config);
        let filtered = p.filter_and_sort(&items);
        assert_eq!(filtered.len(), 1);
        assert_eq!(filtered[0].title, "mine");

        p = WebFilterParams::from_query("submitted=1&hide_queued=1", &config);
        let filtered = p.filter_and_sort(&items);
        assert_eq!(filtered.len(), 2);

        p = WebFilterParams::from_query("submitted=1&days=7", &config);
        let filtered = p.filter_and_sort(&items);
        assert_eq!(filtered.len(), 2);

        p = WebFilterParams::from_query("submitted=1&q=!queued", &config);
        let filtered = p.filter_and_sort(&items);
        assert_eq!(filtered.len(), 2);
        assert!(!filtered.iter().any(|i| i.title == "queued"));

        p = WebFilterParams::from_query("submitted=1&q=days:7", &config);
        let filtered = p.filter_and_sort(&items);
        assert_eq!(filtered.len(), 2);
    }
}
