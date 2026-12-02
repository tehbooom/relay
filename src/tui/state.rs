use std::collections::HashSet;

use chrono::{DateTime, Utc};
use ratatui::widgets::TableState;

use crate::config::{Config, SortOrder};
use crate::model::{ItemKind, Snapshot, TurnOwner, WorkItem};
use crate::rules::{format_reasons, format_status};
use crate::theme::ResolvedTheme;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TypeFilter {
    All,
    PrsOnly,
    IssuesOnly,
}

pub struct AppState {
    pub items: Vec<WorkItem>,
    pub warnings: Vec<String>,
    pub configured_orgs: Vec<String>,
    pub last_updated: Option<DateTime<Utc>>,
    pub is_loading: bool,
    pub spinner_tick: usize,
    pub status_message: Option<String>,
    pub refresh_interval_secs: u64,

    pub theme: ResolvedTheme,
    pub selected_node_id: Option<String>,
    pub table_state: TableState,
    pub my_turn_only: bool,
    pub hide_merge_queue: bool,
    pub hide_created_only_issues: bool,
    pub max_age_days: Option<u64>,
    configured_max_age_days: Option<u64>,
    pub org_filter: Option<String>,
    pub type_filter: TypeFilter,
    pub sort_order: SortOrder,
    pub search_query: String,
    pub search_active: bool,
    pub show_detail_pane: bool,
    pub show_warnings_popup: bool,
    pub show_help_popup: bool,
    pub from_cache: bool,
    pub web_url: Option<String>,
}

impl AppState {
    pub fn new(config: &Config) -> Self {
        let configured_orgs: Vec<String> = config.orgs.iter().map(|o| o.name.clone()).collect();
        let theme = ResolvedTheme::from_config(&config.theme).unwrap_or_default();
        Self {
            items: Vec::new(),
            warnings: Vec::new(),
            configured_orgs,
            last_updated: None,
            is_loading: true,
            spinner_tick: 0,
            status_message: None,
            refresh_interval_secs: config.refresh_interval_secs,
            theme,
            selected_node_id: None,
            table_state: TableState::default(),
            my_turn_only: false,
            hide_merge_queue: config.hide_merge_queue,
            hide_created_only_issues: config.hide_created_only_issues,
            max_age_days: config.max_age_days,
            configured_max_age_days: config.max_age_days,
            org_filter: None,
            type_filter: TypeFilter::All,
            sort_order: config.default_sort,
            search_query: String::new(),
            search_active: false,
            show_detail_pane: config.show_detail_pane,
            show_warnings_popup: false,
            show_help_popup: false,
            from_cache: false,
            web_url: None,
        }
    }

    pub fn apply_cached_snapshot(&mut self, snapshot: Snapshot) {
        self.items = snapshot.items;
        self.last_updated = Some(snapshot.collected_at);
        self.from_cache = true;
        self.is_loading = true;
        self.recompute_selection();
    }

    pub fn apply_snapshot(&mut self, snapshot: Snapshot) {
        let succeeded_orgs: HashSet<(String, String)> = snapshot
            .orgs
            .iter()
            .map(|meta| (meta.host.to_lowercase(), meta.org.to_lowercase()))
            .collect();

        if succeeded_orgs.is_empty() && !self.items.is_empty() && !snapshot.warnings.is_empty() {
            self.warnings = snapshot.warnings;
            self.is_loading = false;
            self.status_message =
                Some("Refresh had errors — keeping previous items (press w)".into());
            return;
        }

        if succeeded_orgs.is_empty() && snapshot.warnings.is_empty() {
            self.items = snapshot.items;
            self.warnings = snapshot.warnings;
            self.last_updated = Some(snapshot.collected_at);
            self.is_loading = false;
            self.status_message = None;
            self.recompute_selection();
            return;
        }

        if !succeeded_orgs.is_empty() {
            self.from_cache = false;
        }

        let preserved: Vec<WorkItem> = self
            .items
            .iter()
            .filter(|item| {
                !succeeded_orgs.contains(&(item.host.to_lowercase(), item.org.to_lowercase()))
            })
            .cloned()
            .collect();
        let had_preserved = !preserved.is_empty();
        let warnings_empty = snapshot.warnings.is_empty();

        let mut combined = preserved;
        combined.extend(snapshot.items);
        self.items = combined;
        self.warnings = snapshot.warnings;
        self.last_updated = Some(snapshot.collected_at);
        self.is_loading = false;

        if warnings_empty || !had_preserved {
            self.status_message = None;
        } else {
            self.status_message =
                Some("Some orgs failed — showing last known data (press w)".into());
        }

        self.recompute_selection();
    }

    pub fn visible_items(&self) -> Vec<&WorkItem> {
        let mut items: Vec<&WorkItem> = self
            .items
            .iter()
            .filter(|item| self.matches_filters(item))
            .collect();
        self.sort_items(&mut items);
        items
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

    fn age_day_presets(&self) -> Vec<u64> {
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

    fn matches_filters(&self, item: &WorkItem) -> bool {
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
            TypeFilter::All => {}
            TypeFilter::PrsOnly if item.kind != ItemKind::PullRequest => return false,
            TypeFilter::IssuesOnly if item.kind != ItemKind::Issue => return false,
            _ => {}
        }
        if !self.search_query.is_empty() {
            let blob = Self::item_search_blob(item);
            let now = Utc::now();
            for token in self.search_query.split_whitespace() {
                if let Some(days) = Self::parse_search_age_days(token) {
                    if !crate::rules::is_within_days(item, days, now) {
                        return false;
                    }
                    continue;
                }
                if token.len() > 1 && token.starts_with('!') {
                    let exclude = &token[1..];
                    if Self::token_matches_blob(exclude, &blob) {
                        return false;
                    }
                } else if !Self::token_matches_blob(token, &blob) {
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

    pub fn selected_item(&self) -> Option<&WorkItem> {
        let visible = self.visible_items();
        let sel = self.table_state.selected()?;
        visible.get(sel).copied()
    }

    pub fn select_next(&mut self) {
        let len = self.visible_items().len();
        if len == 0 {
            self.selected_node_id = None;
            self.table_state.select(None);
            return;
        }
        let next = match self.table_state.selected() {
            Some(i) if i + 1 < len => i + 1,
            Some(_) => len - 1,
            None => 0,
        };
        self.set_selection_index(next);
    }

    pub fn select_prev(&mut self) {
        let len = self.visible_items().len();
        if len == 0 {
            self.selected_node_id = None;
            self.table_state.select(None);
            return;
        }
        let prev = match self.table_state.selected() {
            Some(i) if i > 0 => i - 1,
            Some(_) => 0,
            None => 0,
        };
        self.set_selection_index(prev);
    }

    pub fn select_first(&mut self) {
        if self.visible_items().is_empty() {
            self.selected_node_id = None;
            self.table_state.select(None);
        } else {
            self.set_selection_index(0);
        }
    }

    pub fn select_last(&mut self) {
        let len = self.visible_items().len();
        if len == 0 {
            self.selected_node_id = None;
            self.table_state.select(None);
        } else {
            self.set_selection_index(len - 1);
        }
    }

    pub fn page_down(&mut self, page: usize) {
        let len = self.visible_items().len();
        if len == 0 {
            return;
        }
        let next = match self.table_state.selected() {
            Some(i) => (i + page).min(len - 1),
            None => 0,
        };
        self.set_selection_index(next);
    }

    pub fn page_up(&mut self, page: usize) {
        let len = self.visible_items().len();
        if len == 0 {
            return;
        }
        let prev = match self.table_state.selected() {
            Some(i) => i.saturating_sub(page),
            None => 0,
        };
        self.set_selection_index(prev);
    }

    pub(crate) fn set_selection_index(&mut self, index: usize) {
        self.table_state.select(Some(index));
        let visible = self.visible_items();
        self.selected_node_id = visible.get(index).map(|i| i.node_id.clone());
    }

    pub fn recompute_selection(&mut self) {
        let visible = self.visible_items();
        if visible.is_empty() {
            self.selected_node_id = None;
            self.table_state.select(None);
            return;
        }
        if let Some(ref id) = self.selected_node_id {
            if let Some(idx) = visible.iter().position(|i| &i.node_id == id) {
                self.table_state.select(Some(idx));
                return;
            }
        }
        let idx = self
            .table_state
            .selected()
            .map(|i| i.min(visible.len() - 1))
            .unwrap_or(0);
        self.set_selection_index(idx);
    }

    pub fn toggle_my_turn(&mut self) {
        self.my_turn_only = !self.my_turn_only;
        self.status_message = None;
        self.recompute_selection();
    }

    pub fn toggle_hide_merge_queue(&mut self) {
        self.hide_merge_queue = !self.hide_merge_queue;
        self.status_message = None;
        self.recompute_selection();
    }

    pub fn toggle_hide_created_only_issues(&mut self) {
        self.hide_created_only_issues = !self.hide_created_only_issues;
        self.status_message = None;
        self.recompute_selection();
    }

    pub fn cycle_max_age_days(&mut self) {
        let presets = self.age_day_presets();
        if presets.is_empty() {
            return;
        }
        self.max_age_days = match self.max_age_days {
            None => Some(presets[0]),
            Some(current) => presets
                .iter()
                .position(|&p| p == current)
                .map(|pos| {
                    if pos + 1 < presets.len() {
                        Some(presets[pos + 1])
                    } else {
                        None
                    }
                })
                .unwrap_or(Some(presets[0])),
        };
        self.status_message = None;
        self.recompute_selection();
    }

    pub fn toggle_help_popup(&mut self) {
        self.show_help_popup = !self.show_help_popup;
        self.status_message = None;
    }

    pub fn cycle_org_filter(&mut self) {
        if self.configured_orgs.is_empty() {
            return;
        }
        self.org_filter = match &self.org_filter {
            None => Some(self.configured_orgs[0].clone()),
            Some(current) => {
                let pos = self
                    .configured_orgs
                    .iter()
                    .position(|o| o == current)
                    .unwrap_or(0);
                if pos + 1 < self.configured_orgs.len() {
                    Some(self.configured_orgs[pos + 1].clone())
                } else {
                    None
                }
            }
        };
        self.status_message = None;
        self.recompute_selection();
    }

    pub fn cycle_type_filter(&mut self) {
        self.type_filter = match self.type_filter {
            TypeFilter::All => TypeFilter::PrsOnly,
            TypeFilter::PrsOnly => TypeFilter::IssuesOnly,
            TypeFilter::IssuesOnly => TypeFilter::All,
        };
        self.status_message = None;
        self.recompute_selection();
    }

    pub fn cycle_sort_order(&mut self) {
        self.sort_order = match self.sort_order {
            SortOrder::Turn => SortOrder::Updated,
            SortOrder::Updated => SortOrder::Org,
            SortOrder::Org => SortOrder::Repo,
            SortOrder::Repo => SortOrder::Turn,
        };
        self.status_message = None;
        self.recompute_selection();
    }

    pub fn toggle_detail_pane(&mut self) {
        self.show_detail_pane = !self.show_detail_pane;
        self.status_message = None;
    }

    pub fn toggle_warnings_popup(&mut self) {
        self.show_warnings_popup = !self.show_warnings_popup;
        self.status_message = None;
    }

    pub fn my_turn_count(&self) -> usize {
        self.items
            .iter()
            .filter(|i| i.assessment.turn.owner == TurnOwner::Me)
            .count()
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

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::ThemeConfig;
    use crate::model::{
        Assessment, MergeInfo, MergeQueueStatus, QueueAvailability, Turn, TurnConfidence,
    };

    fn sample_item(node_id: &str, org: &str, owner: TurnOwner, kind: ItemKind) -> WorkItem {
        let now = Utc::now();
        WorkItem {
            node_id: node_id.into(),
            kind,
            host: "github.com".into(),
            org: org.into(),
            repo: format!("{org}/proj"),
            repo_short: "proj".into(),
            is_private: false,
            number: 1,
            title: format!("Title {node_id}"),
            url: format!("https://github.com/{org}/proj/pull/1"),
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
                blockers_completeness: crate::model::BlockersCompleteness::Complete,
            },
        }
    }

    fn test_config() -> Config {
        Config {
            refresh_interval_secs: 60,
            show_detail_pane: false,
            default_sort: SortOrder::Turn,
            hide_merge_queue: false,
            hide_created_only_issues: false,
            max_age_days: None,
            theme: ThemeConfig::default(),
            cache_enabled: true,
            cache_path: None,
            web: crate::config::WebConfig::default(),
            orgs: vec![crate::config::OrgConfig {
                name: "a".into(),
                host: "github.com".into(),
                verify_repo: None,
                include_repos: vec![],
                exclude_repos: vec![],
            }],
        }
    }

    fn snapshot_with(items: Vec<WorkItem>) -> Snapshot {
        let mut seen: HashSet<(String, String)> = HashSet::new();
        for item in &items {
            seen.insert((item.host.clone(), item.org.clone()));
        }
        let orgs: Vec<crate::model::OrgSnapshotMeta> = seen
            .into_iter()
            .map(|(host, org)| crate::model::OrgSnapshotMeta {
                host,
                org,
                viewer_login: None,
                viewer_teams: vec![],
                capabilities: Default::default(),
            })
            .collect();
        Snapshot {
            schema_version: crate::model::SCHEMA_VERSION.into(),
            collected_at: Utc::now(),
            orgs,
            warnings: vec![],
            items,
        }
    }

    fn snapshot_failed(warnings: Vec<String>) -> Snapshot {
        Snapshot {
            schema_version: crate::model::SCHEMA_VERSION.into(),
            collected_at: Utc::now(),
            orgs: vec![],
            warnings,
            items: vec![],
        }
    }

    fn org_meta(org: &str) -> crate::model::OrgSnapshotMeta {
        crate::model::OrgSnapshotMeta {
            host: "github.com".into(),
            org: org.into(),
            viewer_login: None,
            viewer_teams: vec![],
            capabilities: Default::default(),
        }
    }

    fn snapshot_for_orgs(orgs: Vec<&str>, items: Vec<WorkItem>) -> Snapshot {
        Snapshot {
            schema_version: crate::model::SCHEMA_VERSION.into(),
            collected_at: Utc::now(),
            orgs: orgs.into_iter().map(org_meta).collect(),
            warnings: vec![],
            items,
        }
    }

    fn pr_item(node_id: &str, pr: crate::model::PrDetails) -> WorkItem {
        let mut item = sample_item(node_id, "a", TurnOwner::Others, ItemKind::PullRequest);
        item.pr = Some(pr);
        item
    }

    fn default_pr() -> crate::model::PrDetails {
        let merge = MergeInfo {
            conflicts: crate::model::MergeConflicts::None,
            readiness: crate::model::MergeReadiness::Clean,
            queue_status: MergeQueueStatus {
                availability: QueueAvailability::Available,
                ..Default::default()
            },
            auto_merge_enabled: false,
        };
        crate::model::PrDetails {
            is_draft: false,
            assignees: Vec::new(),
            labels: Vec::new(),
            head_oid: None,
            reviews: crate::model::PrReviews::default(),
            ci: crate::model::CiSummary::default(),
            merge,
        }
    }

    #[test]
    fn apply_snapshot_preserves_selection_by_node_id_on_reorder() {
        let mut state = AppState::new(&Config {
            refresh_interval_secs: 60,
            show_detail_pane: false,
            default_sort: SortOrder::Org,
            hide_merge_queue: false,
            hide_created_only_issues: false,
            max_age_days: None,
            theme: ThemeConfig::default(),
            cache_enabled: true,
            cache_path: None,
            web: crate::config::WebConfig::default(),
            orgs: vec![
                crate::config::OrgConfig {
                    name: "a".into(),
                    host: "github.com".into(),
                    verify_repo: None,
                    include_repos: vec![],
                    exclude_repos: vec![],
                },
                crate::config::OrgConfig {
                    name: "b".into(),
                    host: "github.com".into(),
                    verify_repo: None,
                    include_repos: vec![],
                    exclude_repos: vec![],
                },
            ],
        });
        let i1 = sample_item("id-b", "b", TurnOwner::Others, ItemKind::PullRequest);
        let i2 = sample_item("id-a", "a", TurnOwner::Me, ItemKind::PullRequest);
        state.apply_snapshot(snapshot_with(vec![i1.clone(), i2.clone()]));
        let idx = state
            .visible_items()
            .iter()
            .position(|i| i.node_id == "id-a")
            .expect("id-a visible");
        state.set_selection_index(idx);
        assert_eq!(state.selected_node_id.as_deref(), Some("id-a"));

        let i2_first = sample_item("id-a", "a", TurnOwner::Me, ItemKind::PullRequest);
        let i1_second = sample_item("id-b", "b", TurnOwner::Others, ItemKind::PullRequest);
        state.apply_snapshot(snapshot_with(vec![i2_first, i1_second]));
        assert_eq!(state.selected_node_id.as_deref(), Some("id-a"));
        assert_eq!(state.table_state.selected(), Some(0));
    }

    #[test]
    fn apply_snapshot_fallback_when_selected_drops_out() {
        let mut state = AppState::new(&Config {
            refresh_interval_secs: 60,
            show_detail_pane: false,
            default_sort: SortOrder::Turn,
            hide_merge_queue: false,
            hide_created_only_issues: false,
            max_age_days: None,
            theme: ThemeConfig::default(),
            cache_enabled: true,
            cache_path: None,
            web: crate::config::WebConfig::default(),
            orgs: vec![crate::config::OrgConfig {
                name: "a".into(),
                host: "github.com".into(),
                verify_repo: None,
                include_repos: vec![],
                exclude_repos: vec![],
            }],
        });
        let i1 = sample_item("gone", "a", TurnOwner::Me, ItemKind::PullRequest);
        let i2 = sample_item("stay", "a", TurnOwner::Others, ItemKind::Issue);
        state.apply_snapshot(snapshot_with(vec![i1, i2]));
        let idx = state
            .visible_items()
            .iter()
            .position(|i| i.node_id == "gone")
            .expect("gone visible");
        state.set_selection_index(idx);
        assert_eq!(state.selected_node_id.as_deref(), Some("gone"));

        let only = sample_item("stay", "a", TurnOwner::Others, ItemKind::Issue);
        state.apply_snapshot(snapshot_with(vec![only]));
        assert_eq!(state.selected_node_id.as_deref(), Some("stay"));
        assert_eq!(state.table_state.selected(), Some(0));
    }

    #[test]
    fn my_turn_only_filter() {
        let mut state = AppState::new(&test_config());
        state.apply_snapshot(snapshot_with(vec![
            sample_item("1", "a", TurnOwner::Me, ItemKind::PullRequest),
            sample_item("2", "a", TurnOwner::Others, ItemKind::Issue),
        ]));
        state.toggle_my_turn();
        let visible = state.visible_items();
        assert_eq!(visible.len(), 1);
        assert_eq!(visible[0].assessment.turn.owner, TurnOwner::Me);
    }

    #[test]
    fn hide_merge_queue_filters_in_queue_and_auto_merge() {
        let mut state = AppState::new(&test_config());
        let mut queued = default_pr();
        queued.merge.queue_status.in_queue = Some(true);
        let mut auto = default_pr();
        auto.merge.auto_merge_enabled = true;
        state.apply_snapshot(snapshot_with(vec![
            pr_item("normal", default_pr()),
            pr_item("queued", queued),
            pr_item("auto", auto),
            sample_item("issue", "a", TurnOwner::Others, ItemKind::Issue),
        ]));
        state.hide_merge_queue = true;
        let mut ids: Vec<_> = state
            .visible_items()
            .iter()
            .map(|i| i.node_id.as_str())
            .collect();
        ids.sort();
        assert_eq!(ids, vec!["issue", "normal"]);
    }

    #[test]
    fn search_negation_excludes_substrings() {
        let mut state = AppState::new(&test_config());
        let mut queued = sample_item("q", "a", TurnOwner::Others, ItemKind::PullRequest);
        queued.title = "Queued merge work".into();
        let mut auth = sample_item("a", "a", TurnOwner::Me, ItemKind::PullRequest);
        auth.title = "Fix authentication".into();
        let mut docs = sample_item("d", "a", TurnOwner::Others, ItemKind::Issue);
        docs.title = "Update docs".into();
        state.apply_snapshot(snapshot_with(vec![queued, auth, docs]));

        state.search_query = "!queued".into();
        let titles: Vec<_> = state
            .visible_items()
            .iter()
            .map(|i| i.title.as_str())
            .collect();
        assert_eq!(titles.len(), 2);
        assert!(!titles.contains(&"Queued merge work"));

        state.search_query = "auth !docs".into();
        let visible = state.visible_items();
        assert_eq!(visible.len(), 1);
        assert!(visible[0].title.contains("authentication"));
    }

    #[test]
    fn sort_updated_newest_first() {
        let mut state = AppState::new(&Config {
            refresh_interval_secs: 60,
            show_detail_pane: false,
            default_sort: SortOrder::Updated,
            hide_merge_queue: false,
            hide_created_only_issues: false,
            max_age_days: None,
            theme: ThemeConfig::default(),
            cache_enabled: true,
            cache_path: None,
            web: crate::config::WebConfig::default(),
            orgs: vec![crate::config::OrgConfig {
                name: "a".into(),
                host: "github.com".into(),
                verify_repo: None,
                include_repos: vec![],
                exclude_repos: vec![],
            }],
        });
        let base = Utc::now();
        let mut old = sample_item("old", "a", TurnOwner::Others, ItemKind::Issue);
        old.updated_at = base - chrono::Duration::hours(2);
        let mut new = sample_item("new", "a", TurnOwner::Me, ItemKind::PullRequest);
        new.updated_at = base;
        state.apply_snapshot(snapshot_with(vec![old, new]));
        assert_eq!(state.sort_order, SortOrder::Updated);
        let ids: Vec<_> = state
            .visible_items()
            .iter()
            .map(|i| i.node_id.as_str())
            .collect();
        assert_eq!(ids, vec!["new", "old"]);
    }

    #[test]
    fn toggle_help_popup() {
        let mut state = AppState::new(&test_config());
        assert!(!state.show_help_popup);
        state.toggle_help_popup();
        assert!(state.show_help_popup);
        state.toggle_help_popup();
        assert!(!state.show_help_popup);
    }

    #[test]
    fn org_filter_cycles() {
        let mut state = AppState::new(&Config {
            refresh_interval_secs: 60,
            show_detail_pane: false,
            default_sort: SortOrder::Turn,
            hide_merge_queue: false,
            hide_created_only_issues: false,
            max_age_days: None,
            theme: ThemeConfig::default(),
            cache_enabled: true,
            cache_path: None,
            web: crate::config::WebConfig::default(),
            orgs: vec![
                crate::config::OrgConfig {
                    name: "org1".into(),
                    host: "github.com".into(),
                    verify_repo: None,
                    include_repos: vec![],
                    exclude_repos: vec![],
                },
                crate::config::OrgConfig {
                    name: "org2".into(),
                    host: "github.com".into(),
                    verify_repo: None,
                    include_repos: vec![],
                    exclude_repos: vec![],
                },
            ],
        });
        state.apply_snapshot(snapshot_with(vec![
            sample_item("1", "org1", TurnOwner::Me, ItemKind::PullRequest),
            sample_item("2", "org2", TurnOwner::Me, ItemKind::Issue),
        ]));
        state.cycle_org_filter();
        assert_eq!(state.org_filter.as_deref(), Some("org1"));
        assert_eq!(state.visible_items().len(), 1);
        state.cycle_org_filter();
        assert_eq!(state.org_filter.as_deref(), Some("org2"));
        state.cycle_org_filter();
        assert_eq!(state.org_filter, None);
    }

    #[test]
    fn type_filter_cycles() {
        let mut state = AppState::new(&test_config());
        state.apply_snapshot(snapshot_with(vec![
            sample_item("1", "a", TurnOwner::Me, ItemKind::PullRequest),
            sample_item("2", "a", TurnOwner::Others, ItemKind::Issue),
        ]));
        state.cycle_type_filter();
        assert_eq!(state.type_filter, TypeFilter::PrsOnly);
        assert_eq!(state.visible_items().len(), 1);
        state.cycle_type_filter();
        assert_eq!(state.type_filter, TypeFilter::IssuesOnly);
        state.cycle_type_filter();
        assert_eq!(state.type_filter, TypeFilter::All);
    }

    #[test]
    fn search_filter_matches_title() {
        let mut state = AppState::new(&test_config());
        let mut i1 = sample_item("1", "a", TurnOwner::Me, ItemKind::PullRequest);
        i1.title = "Fix authentication".into();
        let mut i2 = sample_item("2", "a", TurnOwner::Others, ItemKind::Issue);
        i2.title = "Update docs".into();
        state.apply_snapshot(snapshot_with(vec![i1, i2]));
        state.search_query = "auth".into();
        assert_eq!(state.visible_items().len(), 1);
        assert!(state.visible_items()[0].title.contains("authentication"));
    }

    #[test]
    fn sort_turn_owner_order() {
        let mut state = AppState::new(&test_config());
        state.apply_snapshot(snapshot_with(vec![
            sample_item("none", "a", TurnOwner::None, ItemKind::Issue),
            sample_item("others", "a", TurnOwner::Others, ItemKind::Issue),
            sample_item("unknown", "a", TurnOwner::Unknown, ItemKind::Issue),
            sample_item("me", "a", TurnOwner::Me, ItemKind::PullRequest),
        ]));
        let owners: Vec<_> = state
            .visible_items()
            .iter()
            .map(|i| i.assessment.turn.owner)
            .collect();
        assert_eq!(
            owners,
            vec![
                TurnOwner::Me,
                TurnOwner::Unknown,
                TurnOwner::Others,
                TurnOwner::None
            ]
        );
    }

    fn issue_with_reasons(node_id: &str, reasons: Vec<&str>) -> WorkItem {
        let mut item = sample_item(node_id, "a", TurnOwner::Unknown, ItemKind::Issue);
        item.reasons = reasons.into_iter().map(str::to_string).collect();
        item.issue = Some(crate::model::IssueDetails {
            assignees: Vec::new(),
            labels: Vec::new(),
            recorded_blockers: crate::model::RecordedBlockers::default(),
        });
        item
    }

    #[test]
    fn hide_created_only_issues_filter() {
        let mut state = AppState::new(&test_config());
        state.apply_snapshot(snapshot_with(vec![
            issue_with_reasons("created-only", vec!["created"]),
            issue_with_reasons("created-commented", vec!["created", "commented"]),
            issue_with_reasons("assigned", vec!["assigned"]),
            sample_item("pr", "a", TurnOwner::Others, ItemKind::PullRequest),
        ]));
        assert_eq!(state.visible_items().len(), 4);

        state.hide_created_only_issues = true;
        let mut ids: Vec<_> = state
            .visible_items()
            .iter()
            .map(|i| i.node_id.as_str())
            .collect();
        ids.sort();
        assert_eq!(ids, vec!["assigned", "created-commented", "pr"]);
    }

    #[test]
    fn cycle_max_age_days_presets() {
        let mut state = AppState::new(&test_config());
        assert_eq!(state.max_age_days, None);

        state.cycle_max_age_days();
        assert_eq!(state.max_age_days, Some(7));
        state.cycle_max_age_days();
        assert_eq!(state.max_age_days, Some(14));
        state.cycle_max_age_days();
        assert_eq!(state.max_age_days, Some(30));
        state.cycle_max_age_days();
        assert_eq!(state.max_age_days, Some(90));
        state.cycle_max_age_days();
        assert_eq!(state.max_age_days, None);

        let mut custom = AppState::new(&Config {
            refresh_interval_secs: 60,
            show_detail_pane: false,
            default_sort: SortOrder::Turn,
            hide_merge_queue: false,
            hide_created_only_issues: false,
            max_age_days: Some(21),
            theme: ThemeConfig::default(),
            cache_enabled: true,
            cache_path: None,
            web: crate::config::WebConfig::default(),
            orgs: vec![crate::config::OrgConfig {
                name: "a".into(),
                host: "github.com".into(),
                verify_repo: None,
                include_repos: vec![],
                exclude_repos: vec![],
            }],
        });
        assert_eq!(custom.max_age_days, Some(21));
        custom.cycle_max_age_days();
        assert_eq!(custom.max_age_days, Some(30));
        custom.cycle_max_age_days();
        assert_eq!(custom.max_age_days, Some(90));
        custom.cycle_max_age_days();
        assert_eq!(custom.max_age_days, None);
        custom.cycle_max_age_days();
        assert_eq!(custom.max_age_days, Some(7));
        custom.cycle_max_age_days();
        assert_eq!(custom.max_age_days, Some(14));
        custom.cycle_max_age_days();
        assert_eq!(custom.max_age_days, Some(21));
    }

    #[test]
    fn max_age_days_filters_stale_items() {
        let mut state = AppState::new(&test_config());
        let base = Utc::now();
        let mut recent = sample_item("recent", "a", TurnOwner::Others, ItemKind::Issue);
        recent.updated_at = base - chrono::Duration::days(3);
        let mut stale = sample_item("stale", "a", TurnOwner::Others, ItemKind::Issue);
        stale.updated_at = base - chrono::Duration::days(20);
        state.apply_snapshot(snapshot_with(vec![recent, stale]));

        state.max_age_days = Some(7);
        let ids: Vec<_> = state
            .visible_items()
            .iter()
            .map(|i| i.node_id.as_str())
            .collect();
        assert_eq!(ids, vec!["recent"]);
    }

    #[test]
    fn apply_snapshot_preserves_items_when_all_orgs_fail() {
        let mut state = AppState::new(&Config {
            refresh_interval_secs: 60,
            show_detail_pane: false,
            default_sort: SortOrder::Turn,
            hide_merge_queue: false,
            hide_created_only_issues: false,
            max_age_days: None,
            theme: ThemeConfig::default(),
            cache_enabled: true,
            cache_path: None,
            web: crate::config::WebConfig::default(),
            orgs: vec![crate::config::OrgConfig {
                name: "a".into(),
                host: "github.com".into(),
                verify_repo: None,
                include_repos: vec![],
                exclude_repos: vec![],
            }],
        });
        let item = sample_item("keep", "a", TurnOwner::Me, ItemKind::PullRequest);
        state.apply_snapshot(snapshot_with(vec![item.clone()]));
        assert_eq!(state.items.len(), 1);

        state.apply_snapshot(snapshot_failed(vec!["org a: network error".into()]));
        assert_eq!(state.items.len(), 1);
        assert_eq!(state.items[0].node_id, "keep");
        assert!(state
            .status_message
            .as_ref()
            .is_some_and(|m| m.contains("keeping")));
        assert!(!state.warnings.is_empty());
    }

    #[test]
    fn apply_snapshot_preserves_failed_org_while_updating_succeeded_org() {
        let mut state = AppState::new(&Config {
            refresh_interval_secs: 60,
            show_detail_pane: false,
            default_sort: SortOrder::Turn,
            hide_merge_queue: false,
            hide_created_only_issues: false,
            max_age_days: None,
            theme: ThemeConfig::default(),
            cache_enabled: true,
            cache_path: None,
            web: crate::config::WebConfig::default(),
            orgs: vec![
                crate::config::OrgConfig {
                    name: "a".into(),
                    host: "github.com".into(),
                    verify_repo: None,
                    include_repos: vec![],
                    exclude_repos: vec![],
                },
                crate::config::OrgConfig {
                    name: "b".into(),
                    host: "github.com".into(),
                    verify_repo: None,
                    include_repos: vec![],
                    exclude_repos: vec![],
                },
            ],
        });
        let closed_a = sample_item("closed-a", "a", TurnOwner::Others, ItemKind::PullRequest);
        let b_item = sample_item("b-stale", "b", TurnOwner::Me, ItemKind::Issue);
        state.apply_snapshot(snapshot_for_orgs(
            vec!["a", "b"],
            vec![closed_a, b_item.clone()],
        ));

        let new_a = sample_item("new-a", "a", TurnOwner::Me, ItemKind::PullRequest);
        state.apply_snapshot(snapshot_for_orgs(vec!["a"], vec![new_a.clone()]));

        let ids: Vec<_> = state.items.iter().map(|i| i.node_id.as_str()).collect();
        assert!(ids.contains(&"b-stale"));
        assert!(ids.contains(&"new-a"));
        assert!(!ids.contains(&"closed-a"));
        assert_eq!(state.items.len(), 2);
    }

    #[test]
    fn apply_cached_snapshot_then_live_refresh() {
        let mut state = AppState::new(&test_config());
        let cached_open = sample_item("open", "a", TurnOwner::Me, ItemKind::PullRequest);
        let cached_closed = sample_item("closed", "a", TurnOwner::Others, ItemKind::Issue);
        let collected_at = Utc::now() - chrono::Duration::hours(2);
        let cached = Snapshot {
            schema_version: crate::model::SCHEMA_VERSION.into(),
            collected_at,
            orgs: vec![org_meta("a")],
            warnings: vec![],
            items: vec![cached_open.clone(), cached_closed.clone()],
        };
        state.apply_cached_snapshot(cached);
        assert!(state.is_loading);
        assert!(state.from_cache);
        assert_eq!(state.items.len(), 2);
        assert!(state.items.iter().any(|i| i.node_id == "closed"));

        let live_open = sample_item("open", "a", TurnOwner::Me, ItemKind::PullRequest);
        state.apply_snapshot(snapshot_for_orgs(vec!["a"], vec![live_open]));
        assert!(!state.is_loading);
        assert!(!state.from_cache);
        assert_eq!(state.items.len(), 1);
        assert_eq!(state.items[0].node_id, "open");
    }

    #[test]
    fn search_inline_age_tokens() {
        let mut state = AppState::new(&test_config());
        let base = Utc::now();
        let mut recent = sample_item("recent", "a", TurnOwner::Others, ItemKind::Issue);
        recent.updated_at = base - chrono::Duration::days(3);
        recent.title = "Fresh bug".into();
        let mut stale = sample_item("stale", "a", TurnOwner::Others, ItemKind::Issue);
        stale.updated_at = base - chrono::Duration::days(20);
        stale.title = "Stale bug".into();
        let mut queued = sample_item("q", "a", TurnOwner::Others, ItemKind::PullRequest);
        queued.title = "Queued merge work".into();
        queued.updated_at = base - chrono::Duration::days(1);
        state.apply_snapshot(snapshot_with(vec![recent.clone(), stale, queued]));

        state.search_query = "days:10".into();
        assert_eq!(state.visible_items().len(), 2);
        assert!(state.visible_items().iter().any(|i| i.node_id == "recent"));
        assert!(state.visible_items().iter().any(|i| i.node_id == "q"));

        state.search_query = "age:5d bug".into();
        assert_eq!(state.visible_items().len(), 1);
        assert_eq!(state.visible_items()[0].node_id, "recent");

        state.search_query = "days:10 !queued".into();
        let visible = state.visible_items();
        assert_eq!(visible.len(), 1);
        assert_eq!(visible[0].node_id, "recent");
    }
}
