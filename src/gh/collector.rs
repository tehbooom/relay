use std::collections::{BTreeMap, HashMap, HashSet};
use std::sync::Arc;
use std::time::{Duration, Instant};

use anyhow::anyhow;
use chrono::{DateTime, Utc};
use futures::stream::{self, StreamExt};
use serde_json::Value;
use tokio::sync::Semaphore;
use tokio::time::sleep;

use crate::config::{Config, OrgConfig};
use crate::gh::queries::{
    build_hydrate_nodes_query, ORG_TEAMS_QUERY, RETRY_MERGEABLE_QUERY, SEARCH_DISCOVERY_QUERY,
    VIEWER_AND_CAPABILITIES_QUERY,
};
use crate::gh::GhClient;
use crate::model::{
    BlockerAvailability, BlockingIssue, Capabilities, CiState, CiSummary, IssueDetails, ItemKind,
    MergeConflicts, MergeInfo, MergeQueueStatus, MergeReadiness, MyLastReview, OrgSnapshotMeta,
    PrDetails, PrReviews, QueueAvailability, RecordedBlockers, ReviewDecision, Snapshot, WorkItem,
    SCHEMA_VERSION,
};
use crate::rules::evaluate_assessment;

const DISCOVERY_PAGE_CAP: usize = 10;
const HYDRATE_BATCH_SIZE: usize = 40;
const HOST_SEARCH_CONCURRENCY: usize = 5;
const HYDRATE_CONCURRENCY: usize = 6;
const DEFAULT_RETRY_DELAY: Duration = Duration::from_secs(2);
const FULL_PR_REHYDRATE_INTERVAL: Duration = Duration::from_secs(600);
const SCOPE_CHUNK_MAX_TOKENS: usize = 5;
const SCOPE_CHUNK_MAX_CHARS: usize = 180;

const BUCKET_SPECS: &[(&str, &str)] = &[
    ("is:issue author:@me", "created"),
    ("is:issue assignee:@me", "assigned"),
    ("is:issue commenter:@me", "commented"),
    ("is:issue mentions:@me", "mentioned"),
    ("is:pr author:@me", "authored"),
    ("is:pr assignee:@me", "assigned"),
    ("is:pr review-requested:@me", "__review_requested_any"),
    ("is:pr reviewed-by:@me", "reviewed_previously"),
];

#[derive(Default)]
pub struct CollectorSession {
    hosts: HashMap<String, SessionHostState>,
    orgs: HashMap<(String, String), CachedOrgPreflight>,
    pub last_full_pr_hydration: Option<Instant>,
}

impl CollectorSession {
    pub fn new() -> Self {
        Self::default()
    }
}

#[derive(Clone)]
struct SessionHostState {
    viewer_login: String,
    supports_blocked_by: bool,
    supports_merge_queue: bool,
    supports_auto_merge: bool,
    warnings: Vec<String>,
}

#[derive(Clone)]
struct CachedOrgPreflight {
    viewer_teams: Vec<String>,
    capabilities: Capabilities,
    warnings: Vec<String>,
}

struct HostState {
    viewer_login: String,
    supports_blocked_by: bool,
    supports_merge_queue: bool,
    supports_auto_merge: bool,
}

const REASON_ORDER: &[&str] = &[
    "created",
    "assigned",
    "commented",
    "mentioned",
    "authored",
    "review_requested_direct",
    "reviewed_previously",
];

pub async fn collect_all<C: GhClient>(client: &C, config: &Config) -> anyhow::Result<Snapshot> {
    let mut session = CollectorSession::new();
    collect_all_with_options(client, config, &mut session, None, DEFAULT_RETRY_DELAY).await
}

pub async fn collect_all_with_session<C: GhClient>(
    client: &C,
    config: &Config,
    session: &mut CollectorSession,
    previous_items: Option<&[WorkItem]>,
) -> anyhow::Result<Snapshot> {
    collect_all_with_options(client, config, session, previous_items, DEFAULT_RETRY_DELAY).await
}

pub async fn collect_all_with_retry_delay<C: GhClient>(
    client: &C,
    config: &Config,
    retry_delay: Duration,
) -> anyhow::Result<Snapshot> {
    let mut session = CollectorSession::new();
    collect_all_with_options(client, config, &mut session, None, retry_delay).await
}

pub async fn collect_all_with_options<C: GhClient>(
    client: &C,
    config: &Config,
    session: &mut CollectorSession,
    previous_items: Option<&[WorkItem]>,
    retry_delay: Duration,
) -> anyhow::Result<Snapshot> {
    let prev_map: HashMap<&str, &WorkItem> = previous_items
        .map(|items| items.iter().map(|w| (w.node_id.as_str(), w)).collect())
        .unwrap_or_default();

    let force_full_pr = session
        .last_full_pr_hydration
        .is_none_or(|t| t.elapsed() >= FULL_PR_REHYDRATE_INTERVAL);

    let mut warnings = Vec::new();
    let mut org_metas = Vec::new();
    let mut all_items = Vec::new();
    let mut any_pr_skipped = false;

    let mut by_host: HashMap<String, Vec<&OrgConfig>> = HashMap::new();
    for org in &config.orgs {
        by_host.entry(org.host.clone()).or_default().push(org);
    }

    for (host, orgs) in by_host {
        let org_names: Vec<_> = orgs.iter().map(|o| o.name.as_str()).collect();
        match collect_host(
            client,
            &host,
            &orgs,
            session,
            &prev_map,
            force_full_pr,
            retry_delay,
            &mut warnings,
            &mut any_pr_skipped,
        )
        .await
        {
            Ok((metas, items)) => {
                org_metas.extend(metas);
                all_items.extend(items);
            }
            Err(e) => {
                warnings.push(format!(
                    "collection failed for host {host} (orgs: {}): {e}",
                    org_names.join(", ")
                ));
            }
        }
    }

    if force_full_pr || !any_pr_skipped {
        session.last_full_pr_hydration = Some(Instant::now());
    }

    all_items.sort_by_key(|b| std::cmp::Reverse(b.updated_at));

    Ok(Snapshot {
        schema_version: SCHEMA_VERSION.to_string(),
        collected_at: Utc::now(),
        orgs: org_metas,
        warnings,
        items: all_items,
    })
}

fn build_scope_chunks(tokens: &[String]) -> Vec<String> {
    let mut chunks = Vec::new();
    let mut current: Vec<&str> = Vec::new();
    let mut current_len = 0usize;

    for token in tokens {
        let added_len = if current.is_empty() {
            token.len()
        } else {
            token.len() + 1
        };
        if !current.is_empty()
            && (current.len() >= SCOPE_CHUNK_MAX_TOKENS
                || current_len + added_len > SCOPE_CHUNK_MAX_CHARS)
        {
            chunks.push(current.join(" "));
            current.clear();
            current_len = 0;
        }
        current.push(token.as_str());
        current_len += if current.len() == 1 {
            token.len()
        } else {
            token.len() + 1
        };
    }
    if !current.is_empty() {
        chunks.push(current.join(" "));
    }
    chunks
}

fn scope_tokens_for_orgs(orgs: &[&OrgConfig]) -> Vec<String> {
    let mut tokens = Vec::new();
    for org_cfg in orgs {
        if org_cfg.include_repos.is_empty() {
            tokens.push(format!("org:{}", org_cfg.name));
        } else {
            for r in org_cfg.normalized_include_repos() {
                tokens.push(format!("repo:{r}"));
            }
        }
    }
    tokens
}

fn org_names_in_scope_chunk(chunk: &str) -> HashSet<String> {
    let mut names = HashSet::new();
    for token in chunk.split_whitespace() {
        if let Some(org) = token.strip_prefix("org:") {
            names.insert(org.to_ascii_lowercase());
        } else if let Some(repo) = token.strip_prefix("repo:") {
            if let Some((owner, _)) = repo.split_once('/') {
                names.insert(owner.to_ascii_lowercase());
            }
        }
    }
    names
}

fn resolve_org_config<'a>(repo: &str, orgs: &[&'a OrgConfig]) -> Option<&'a OrgConfig> {
    let owner = repo.split('/').next()?;
    orgs.iter()
        .find(|o| o.name.eq_ignore_ascii_case(owner))
        .copied()
}

#[allow(clippy::too_many_arguments)]
async fn collect_host<C: GhClient>(
    client: &C,
    host: &str,
    orgs: &[&OrgConfig],
    session: &mut CollectorSession,
    prev_map: &HashMap<&str, &WorkItem>,
    force_full_pr: bool,
    retry_delay: Duration,
    warnings: &mut Vec<String>,
    any_pr_skipped: &mut bool,
) -> anyhow::Result<(Vec<OrgSnapshotMeta>, Vec<WorkItem>)> {
    let (host_state, host_warnings) = ensure_host_state(client, host, session).await?;
    warnings.extend(host_warnings);

    if host_state.is_none() {
        return Ok((Vec::new(), Vec::new()));
    }
    let host_state = host_state.unwrap();

    let mut org_team_map: HashMap<String, Vec<String>> = HashMap::new();
    let mut org_capabilities: HashMap<String, Capabilities> = HashMap::new();
    let mut metas = Vec::new();
    let mut discovery_failed_orgs: HashSet<String> = HashSet::new();

    for org_cfg in orgs {
        let (teams, capabilities, org_warnings) =
            ensure_org_preflight(client, host, org_cfg, &host_state, session).await?;
        org_warnings.iter().for_each(|w| warnings.push(w.clone()));
        org_team_map.insert(org_cfg.name.clone(), teams.clone());
        org_capabilities.insert(org_cfg.name.clone(), capabilities.clone());
        metas.push(OrgSnapshotMeta {
            host: host.to_string(),
            org: org_cfg.name.clone(),
            viewer_login: Some(host_state.viewer_login.clone()),
            viewer_teams: teams,
            capabilities,
        });
    }

    let scope_tokens = scope_tokens_for_orgs(orgs);
    let scope_chunks = build_scope_chunks(&scope_tokens);
    let search_limit = Arc::new(Semaphore::new(HOST_SEARCH_CONCURRENCY));

    let (host_discovered, discovery_warnings, failed_orgs) =
        run_host_discovery(client, host, orgs, &scope_chunks, search_limit).await?;
    warnings.extend(discovery_warnings);
    discovery_failed_orgs.extend(failed_orgs);

    metas.retain(|m| !discovery_failed_orgs.contains(&m.org.to_ascii_lowercase()));

    for org_cfg in orgs {
        if discovery_failed_orgs.contains(&org_cfg.name.to_ascii_lowercase()) {
            warnings.push(format!(
                "discovery failed for org {} on host {host}",
                org_cfg.name
            ));
        }
    }

    let items = hydrate_host_items(
        client,
        host,
        &host_state,
        &host_discovered,
        &org_team_map,
        &org_capabilities,
        prev_map,
        force_full_pr,
        retry_delay,
        warnings,
        any_pr_skipped,
    )
    .await?;

    warnings.sort();

    Ok((metas, items))
}

async fn ensure_host_state<C: GhClient>(
    client: &C,
    host: &str,
    session: &mut CollectorSession,
) -> anyhow::Result<(Option<HostState>, Vec<String>)> {
    let host_key = host.to_ascii_lowercase();
    if let Some(cached) = session.hosts.get(&host_key) {
        return Ok((
            Some(HostState {
                viewer_login: cached.viewer_login.clone(),
                supports_blocked_by: cached.supports_blocked_by,
                supports_merge_queue: cached.supports_merge_queue,
                supports_auto_merge: cached.supports_auto_merge,
            }),
            cached.warnings.clone(),
        ));
    }

    let mut warnings = Vec::new();
    if let Err(e) = client.check_auth(host).await {
        warnings.push(format!("gh auth failed for host {host}: {e}"));
        return Ok((None, warnings));
    }

    let host_state = load_host_state(client, host, &mut warnings).await?;

    session.hosts.insert(
        host_key,
        SessionHostState {
            viewer_login: host_state.viewer_login.clone(),
            supports_blocked_by: host_state.supports_blocked_by,
            supports_merge_queue: host_state.supports_merge_queue,
            supports_auto_merge: host_state.supports_auto_merge,
            warnings: warnings.clone(),
        },
    );

    Ok((Some(host_state), warnings))
}

async fn ensure_org_preflight<C: GhClient>(
    client: &C,
    host: &str,
    org_cfg: &OrgConfig,
    host_state: &HostState,
    session: &mut CollectorSession,
) -> anyhow::Result<(Vec<String>, Capabilities, Vec<String>)> {
    let key = (host.to_ascii_lowercase(), org_cfg.name.to_ascii_lowercase());
    if let Some(cached) = session.orgs.get(&key) {
        return Ok((
            cached.viewer_teams.clone(),
            cached.capabilities.clone(),
            cached.warnings.clone(),
        ));
    }

    let mut warnings = Vec::new();

    let (teams, mut team_warnings) =
        fetch_viewer_teams(client, host, &org_cfg.name, &host_state.viewer_login).await?;
    warnings.append(&mut team_warnings);

    let mut capabilities = Capabilities {
        issue_dependencies: host_state.supports_blocked_by,
        merge_queue: host_state.supports_merge_queue,
        ..Capabilities::default()
    };

    if let Some(repo) = &org_cfg.verify_repo {
        verify_private_repo(
            client,
            host,
            org_cfg,
            repo,
            &mut capabilities,
            &mut warnings,
        )
        .await;
    }

    session.orgs.insert(
        key,
        CachedOrgPreflight {
            viewer_teams: teams.clone(),
            capabilities: capabilities.clone(),
            warnings: warnings.clone(),
        },
    );

    Ok((teams, capabilities, warnings))
}

async fn run_host_discovery<C: GhClient>(
    client: &C,
    host: &str,
    orgs: &[&OrgConfig],
    scope_chunks: &[String],
    search_limit: Arc<Semaphore>,
) -> anyhow::Result<(BTreeMap<String, Discovered>, Vec<String>, HashSet<String>)> {
    let mut discovered: BTreeMap<String, Discovered> = BTreeMap::new();
    let mut warnings = Vec::new();
    let mut failed_orgs: HashSet<String> = HashSet::new();

    let searches: Vec<(HashSet<String>, String, &'static str)> = scope_chunks
        .iter()
        .flat_map(|chunk| {
            let chunk_orgs = org_names_in_scope_chunk(chunk);
            BUCKET_SPECS
                .iter()
                .map(move |(qualifier, reason)| {
                    (
                        chunk_orgs.clone(),
                        format!("{chunk} is:open {qualifier}"),
                        *reason,
                    )
                })
                .collect::<Vec<_>>()
        })
        .collect();

    let search_count = searches.len().max(1);
    let results = stream::iter(searches)
        .map(|(chunk_orgs, search_q, reason)| {
            let search_limit = Arc::clone(&search_limit);
            async move {
                (
                    chunk_orgs,
                    discover_bucket(client, host, search_q, reason, search_limit).await,
                )
            }
        })
        .buffer_unordered(search_count)
        .collect::<Vec<_>>()
        .await;

    for (chunk_orgs, result) in results {
        match result {
            Ok((bucket_items, mut bucket_warnings)) => {
                warnings.append(&mut bucket_warnings);
                for (id, mut item) in bucket_items {
                    let Some(org_cfg) = resolve_org_config(&item.repo, orgs) else {
                        continue;
                    };
                    if !org_cfg.matches_repo(&item.repo) {
                        continue;
                    }
                    item.org = org_cfg.name.clone();

                    discovered
                        .entry(id)
                        .and_modify(|e| {
                            merge_reasons(&mut e.reasons, &item.reasons);
                            if item.updated_at > e.updated_at {
                                e.updated_at = item.updated_at;
                            }
                        })
                        .or_insert(item);
                }
            }
            Err(e) => {
                failed_orgs.extend(chunk_orgs);
                warnings.push(format!("search failed for scope chunk: {e}"));
            }
        }
    }

    Ok((discovered, warnings, failed_orgs))
}

async fn load_host_state<C: GhClient>(
    client: &C,
    host: &str,
    warnings: &mut Vec<String>,
) -> anyhow::Result<HostState> {
    let resp = client
        .graphql(host, VIEWER_AND_CAPABILITIES_QUERY, Value::Null)
        .await?;

    collect_graphql_warnings(&resp, warnings);

    let viewer_login = resp
        .pointer("/data/viewer/login")
        .and_then(|v| v.as_str())
        .ok_or_else(|| anyhow!("missing viewer login from GraphQL"))?
        .to_string();

    let issue_fields = field_names(resp.pointer("/data/issueType/fields"));
    let pr_fields = field_names(resp.pointer("/data/pullRequestType/fields"));

    Ok(HostState {
        viewer_login,
        supports_blocked_by: issue_fields.contains(&"blockedBy".to_string()),
        supports_merge_queue: pr_fields
            .iter()
            .any(|f| f == "isInMergeQueue" || f == "mergeQueueEntry"),
        supports_auto_merge: pr_fields.contains(&"autoMergeRequest".to_string()),
    })
}

fn field_names(fields: Option<&Value>) -> Vec<String> {
    fields
        .and_then(|v| v.as_array())
        .map(|arr| {
            arr.iter()
                .filter_map(|f| f.get("name").and_then(|n| n.as_str()).map(str::to_string))
                .collect()
        })
        .unwrap_or_default()
}

#[derive(Clone)]
struct Discovered {
    typename: String,
    repo: String,
    updated_at: DateTime<Utc>,
    reasons: HashSet<String>,
    org: String,
}

async fn fetch_viewer_teams<C: GhClient>(
    client: &C,
    host: &str,
    org: &str,
    login: &str,
) -> anyhow::Result<(Vec<String>, Vec<String>)> {
    let mut warnings = Vec::new();
    let mut teams = Vec::new();
    let mut cursor: Option<String> = None;

    loop {
        let mut variables = serde_json::json!({
            "org": org,
            "login": login,
        });
        if let Some(ref c) = cursor {
            variables["endCursor"] = Value::String(c.clone());
        }

        let resp = match client.graphql(host, ORG_TEAMS_QUERY, variables).await {
            Ok(resp) => resp,
            Err(e) => {
                warnings.push(format!(
                    "viewer teams unavailable for org {org} (teams query failed: {e})"
                ));
                return Ok((Vec::new(), warnings));
            }
        };

        if let Some(errors) = resp.get("errors").and_then(|e| e.as_array()) {
            if !errors.is_empty() {
                let msgs: Vec<_> = errors
                    .iter()
                    .filter_map(|err| err.get("message").and_then(|m| m.as_str()))
                    .collect();
                warnings.push(format!(
                    "viewer teams unavailable for org {org} (GraphQL: {})",
                    msgs.join("; ")
                ));
                return Ok((Vec::new(), warnings));
            }
        }

        let org_node = resp.pointer("/data/organization");
        if org_node.map(|v| v.is_null()).unwrap_or(true) {
            warnings.push(format!(
                "viewer teams unavailable for org {org} (organization not visible)"
            ));
            return Ok((Vec::new(), warnings));
        }

        let teams_conn = match resp.pointer("/data/organization/teams") {
            Some(v) if !v.is_null() => v,
            _ => {
                warnings.push(format!(
                    "viewer teams unavailable for org {org} (teams not visible)"
                ));
                return Ok((Vec::new(), warnings));
            }
        };

        if let Some(nodes) = teams_conn.get("nodes").and_then(|n| n.as_array()) {
            for node in nodes {
                let slug = node.get("slug").and_then(|s| s.as_str());
                let combined = node
                    .get("combinedSlug")
                    .and_then(|s| s.as_str())
                    .map(str::to_string)
                    .or_else(|| slug.map(|s| format!("{org}/{s}")));
                if let Some(c) = combined {
                    teams.push(c);
                }
            }
        }

        let page = teams_conn.get("pageInfo");
        let has_next = page
            .and_then(|p| p.get("hasNextPage"))
            .and_then(|v| v.as_bool())
            .unwrap_or(false);
        if !has_next {
            break;
        }
        cursor = page
            .and_then(|p| p.get("endCursor"))
            .and_then(|v| v.as_str())
            .map(str::to_string);
        if cursor.is_none() {
            break;
        }
    }

    Ok((teams, warnings))
}

async fn verify_private_repo<C: GhClient>(
    client: &C,
    host: &str,
    org_cfg: &OrgConfig,
    repo: &str,
    capabilities: &mut Capabilities,
    warnings: &mut Vec<String>,
) {
    let full_repo = if repo.contains('/') {
        repo.to_string()
    } else {
        format!("{}/{repo}", org_cfg.name)
    };

    match client.rest_get(host, &format!("repos/{full_repo}")).await {
        Ok(resp) => {
            let sso = resp
                .headers
                .get("x-github-sso")
                .map(String::as_str)
                .unwrap_or("");
            if !sso.is_empty() || resp.status == 403 {
                warnings.push(format!(
                    "SAML SSO authorization required for org {} (verify_repo {full_repo})",
                    org_cfg.name
                ));
                return;
            }
            if resp.status == 404 {
                warnings.push(format!(
                    "verify_repo {full_repo} was not accessible for org {} (check repo name or scopes)",
                    org_cfg.name
                ));
                return;
            }
            if resp.status == 200 {
                if let Ok(body) = serde_json::from_str::<Value>(&resp.body) {
                    if body.get("private").and_then(|v| v.as_bool()) == Some(true) {
                        capabilities.private_repo_verified = true;
                    }
                }
            }
        }
        Err(e) => {
            warnings.push(format!(
                "verify_repo probe failed for org {}: {e}",
                org_cfg.name
            ));
        }
    }
}

async fn discover_bucket<C: GhClient>(
    client: &C,
    host: &str,
    search_q: String,
    reason: &str,
    search_limit: Arc<Semaphore>,
) -> anyhow::Result<(Vec<(String, Discovered)>, Vec<String>)> {
    let search_q = search_q.as_str();
    let mut warnings = Vec::new();
    let mut out = Vec::new();
    let mut cursor: Option<String> = None;
    let mut pages = 0usize;
    let mut issue_count: Option<u64> = None;

    loop {
        pages += 1;
        if pages > DISCOVERY_PAGE_CAP {
            break;
        }

        let mut variables = serde_json::json!({ "q": search_q });
        if let Some(ref c) = cursor {
            variables["endCursor"] = Value::String(c.clone());
        }

        let _search_permit = search_limit
            .acquire()
            .await
            .map_err(|_| anyhow!("search concurrency semaphore closed"))?;
        let resp = client
            .graphql(host, SEARCH_DISCOVERY_QUERY, variables)
            .await?;

        let search = resp
            .pointer("/data/search")
            .ok_or_else(|| anyhow!("missing search data"))?;

        if issue_count.is_none() {
            issue_count = search.get("issueCount").and_then(|v| v.as_u64());
        }

        if let Some(nodes) = search.get("nodes").and_then(|n| n.as_array()) {
            for node in nodes {
                let Some(id) = node.get("id").and_then(|v| v.as_str()) else {
                    continue;
                };
                let typename = node
                    .get("__typename")
                    .and_then(|v| v.as_str())
                    .unwrap_or("Issue")
                    .to_string();
                let repo = node
                    .pointer("/repository/nameWithOwner")
                    .and_then(|v| v.as_str())
                    .unwrap_or("")
                    .to_string();
                let updated_at = node
                    .get("updatedAt")
                    .and_then(|v| v.as_str())
                    .and_then(parse_ts)
                    .unwrap_or_else(Utc::now);

                let mut reasons = HashSet::new();
                reasons.insert(reason.to_string());

                out.push((
                    id.to_string(),
                    Discovered {
                        typename,
                        repo: repo.clone(),
                        updated_at,
                        reasons,
                        org: String::new(),
                    },
                ));
            }
        }

        let page = search.get("pageInfo");
        let has_next = page
            .and_then(|p| p.get("hasNextPage"))
            .and_then(|v| v.as_bool())
            .unwrap_or(false);
        if !has_next {
            break;
        }
        cursor = page
            .and_then(|p| p.get("endCursor"))
            .and_then(|v| v.as_str())
            .map(str::to_string);
        if cursor.is_none() {
            break;
        }
    }

    if issue_count.unwrap_or(0) > 1000 {
        warnings.push(format!(
            "search results truncated for `{search_q}` (issueCount > 1000)"
        ));
    }

    Ok((out, warnings))
}

fn merge_reasons(target: &mut HashSet<String>, incoming: &HashSet<String>) {
    for r in incoming {
        target.insert(r.clone());
    }
}

fn canonical_reasons(reasons: &HashSet<String>) -> Vec<String> {
    let mut filtered = reasons.clone();
    filtered.remove("__review_requested_any");
    let mut team: Vec<String> = filtered
        .iter()
        .filter(|r| r.starts_with("review_requested_team:"))
        .cloned()
        .collect();
    team.sort();

    let mut ordered = Vec::new();
    for key in REASON_ORDER {
        if filtered.contains(*key) {
            ordered.push((*key).to_string());
        }
    }
    ordered.extend(team);
    ordered
}

fn canonical_issue_reasons(reasons: &HashSet<String>) -> Vec<String> {
    canonical_reasons(reasons)
}

fn pr_has_pending_review_request(pr: &PrDetails) -> bool {
    pr.reviews.pending_for_me_direct || !pr.reviews.pending_for_me_teams.is_empty()
}

fn pr_is_volatile(pr: &PrDetails) -> bool {
    pr.ci.state == CiState::Pending
        || pr.merge.conflicts == MergeConflicts::Unknown
        || pr.merge.readiness == MergeReadiness::Unknown
        || pr.merge.queue_status.in_queue == Some(true)
        || pr.merge.auto_merge_enabled
}

fn non_review_request_reasons(reasons: &[String]) -> Vec<&str> {
    reasons
        .iter()
        .map(String::as_str)
        .filter(|r| *r != "review_requested_direct" && !r.starts_with("review_requested_team:"))
        .collect()
}

fn can_reuse_item(prev: &WorkItem, disc: &Discovered, force_full_pr: bool) -> bool {
    if prev.updated_at != disc.updated_at {
        return false;
    }

    let disc_canonical = canonical_issue_reasons(&disc.reasons);
    let had_review_any = disc.reasons.contains("__review_requested_any");

    match (prev.kind, disc.typename.as_str()) {
        (ItemKind::Issue, "Issue") => prev.reasons == disc_canonical,
        (ItemKind::PullRequest, "PullRequest") => {
            if force_full_pr {
                return false;
            }
            let Some(pr) = &prev.pr else {
                return false;
            };
            if pr_is_volatile(pr) {
                return false;
            }
            let prev_other = non_review_request_reasons(&prev.reasons);
            let disc_other: Vec<&str> = disc_canonical.iter().map(String::as_str).collect();
            if prev_other != disc_other {
                return false;
            }
            had_review_any == pr_has_pending_review_request(pr)
        }
        _ => false,
    }
}

#[allow(clippy::too_many_arguments)]
async fn hydrate_host_items<C: GhClient>(
    client: &C,
    host: &str,
    host_state: &HostState,
    discovered: &BTreeMap<String, Discovered>,
    org_teams: &HashMap<String, Vec<String>>,
    org_capabilities: &HashMap<String, Capabilities>,
    prev_map: &HashMap<&str, &WorkItem>,
    force_full_pr: bool,
    retry_delay: Duration,
    warnings: &mut Vec<String>,
    any_pr_skipped: &mut bool,
) -> anyhow::Result<Vec<WorkItem>> {
    if discovered.is_empty() {
        return Ok(Vec::new());
    }

    let mut reused_items = Vec::new();
    let mut ids_to_hydrate = Vec::new();

    for (id, disc) in discovered {
        if let Some(prev) = prev_map.get(id.as_str()) {
            if prev.host == host && can_reuse_item(prev, disc, force_full_pr) {
                let mut item = (*prev).clone();
                if item.kind == ItemKind::Issue {
                    item.reasons = canonical_issue_reasons(&disc.reasons);
                }
                item.assessment = evaluate_assessment(&item, Some(&host_state.viewer_login));
                reused_items.push(item);
                if prev.kind == ItemKind::PullRequest {
                    *any_pr_skipped = true;
                }
                continue;
            }
        }
        ids_to_hydrate.push(id.clone());
    }

    let query = build_hydrate_nodes_query(
        host_state.supports_blocked_by,
        host_state.supports_merge_queue,
        host_state.supports_auto_merge,
    );

    let chunk_ids: Vec<Vec<String>> = ids_to_hydrate
        .chunks(HYDRATE_BATCH_SIZE)
        .map(|chunk| chunk.to_vec())
        .collect();

    let mut items = Vec::new();
    for chunk_batch in chunk_ids.chunks(HYDRATE_CONCURRENCY) {
        let batch_results = stream::iter(chunk_batch.iter().cloned())
            .map(|chunk| {
                hydrate_nodes_batch(
                    client,
                    host,
                    &query,
                    chunk,
                    discovered,
                    org_teams,
                    org_capabilities,
                    host_state,
                )
            })
            .buffer_unordered(chunk_batch.len())
            .collect::<Vec<_>>()
            .await;

        for result in batch_results {
            let (mut batch_items, mut batch_warnings) = result?;
            warnings.append(&mut batch_warnings);
            items.append(&mut batch_items);
        }
    }

    retry_mergeable_pass(client, host, &mut items, retry_delay, warnings).await?;

    for item in &mut items {
        item.assessment = evaluate_assessment(item, Some(&host_state.viewer_login));
    }

    let mut combined = reused_items;
    combined.append(&mut items);
    Ok(combined)
}

#[allow(clippy::too_many_arguments)]
async fn hydrate_nodes_batch<C: GhClient>(
    client: &C,
    host: &str,
    query: &str,
    chunk: Vec<String>,
    discovered: &BTreeMap<String, Discovered>,
    org_teams: &HashMap<String, Vec<String>>,
    org_capabilities: &HashMap<String, Capabilities>,
    host_state: &HostState,
) -> anyhow::Result<(Vec<WorkItem>, Vec<String>)> {
    let mut warnings = Vec::new();
    let variables = serde_json::json!({ "ids": chunk });
    let resp = client.graphql(host, query, variables).await?;
    collect_graphql_warnings(&resp, &mut warnings);

    let nodes = resp
        .pointer("/data/nodes")
        .and_then(|v| v.as_array())
        .cloned()
        .unwrap_or_default();

    let mut items = Vec::new();
    for node in nodes {
        if node.is_null() {
            continue;
        }
        let Some(id) = node.get("id").and_then(|v| v.as_str()) else {
            continue;
        };
        let Some(disc) = discovered.get(id) else {
            continue;
        };
        let state = node.get("state").and_then(|v| v.as_str()).unwrap_or("");
        if state != "OPEN" {
            continue;
        }

        let viewer_teams = org_teams.get(&disc.org).cloned().unwrap_or_default();
        let caps = org_capabilities.get(&disc.org).cloned().unwrap_or_default();

        let item = if node.get("__typename").and_then(|t| t.as_str()) == Some("PullRequest")
            || disc.typename == "PullRequest"
        {
            parse_pull_request(
                client,
                host,
                &node,
                disc,
                &disc.reasons,
                &host_state.viewer_login,
                &viewer_teams,
                &caps,
                &mut warnings,
            )
            .await?
        } else {
            parse_issue(
                client,
                host,
                &node,
                disc,
                &disc.reasons,
                &caps,
                &mut warnings,
            )
            .await?
        };

        items.push(item);
    }

    Ok((items, warnings))
}

async fn parse_issue(
    client: &impl GhClient,
    host: &str,
    node: &Value,
    disc: &Discovered,
    reasons: &HashSet<String>,
    caps: &Capabilities,
    warnings: &mut Vec<String>,
) -> anyhow::Result<WorkItem> {
    let repo_full = node
        .pointer("/repository/nameWithOwner")
        .and_then(|v| v.as_str())
        .unwrap_or(&disc.repo)
        .to_string();
    let repo_short = repo_full
        .rsplit('/')
        .next()
        .unwrap_or(&repo_full)
        .to_string();
    let number = node.get("number").and_then(|v| v.as_u64()).unwrap_or(0);

    let blockers = parse_blockers(client, host, node, caps, &repo_full, number, warnings).await;

    let mut reason_set = reasons.clone();
    reason_set.remove("__review_requested_any");

    Ok(WorkItem {
        node_id: node
            .get("id")
            .and_then(|v| v.as_str())
            .unwrap_or("")
            .to_string(),
        kind: ItemKind::Issue,
        host: host.to_string(),
        org: disc.org.clone(),
        repo: repo_full,
        repo_short,
        is_private: node
            .pointer("/repository/isPrivate")
            .and_then(|v| v.as_bool())
            .unwrap_or(false),
        number,
        title: node
            .get("title")
            .and_then(|v| v.as_str())
            .unwrap_or("")
            .to_string(),
        url: node
            .get("url")
            .and_then(|v| v.as_str())
            .unwrap_or("")
            .to_string(),
        author: node
            .pointer("/author/login")
            .and_then(|v| v.as_str())
            .map(str::to_string),
        created_at: node
            .get("createdAt")
            .and_then(|v| v.as_str())
            .and_then(parse_ts)
            .unwrap_or_else(Utc::now),
        updated_at: node
            .get("updatedAt")
            .and_then(|v| v.as_str())
            .and_then(parse_ts)
            .unwrap_or_else(Utc::now),
        reasons: canonical_reasons(&reason_set),
        issue: Some(IssueDetails {
            assignees: login_list(node.pointer("/assignees/nodes")),
            labels: name_list(node.pointer("/labels/nodes")),
            recorded_blockers: blockers,
        }),
        pr: None,
        assessment: Default::default(),
    })
}

#[allow(clippy::too_many_arguments)]
async fn parse_pull_request(
    client: &impl GhClient,
    host: &str,
    node: &Value,
    disc: &Discovered,
    reasons: &HashSet<String>,
    viewer_login: &str,
    viewer_teams: &[String],
    caps: &Capabilities,
    warnings: &mut Vec<String>,
) -> anyhow::Result<WorkItem> {
    let repo_full = node
        .pointer("/repository/nameWithOwner")
        .and_then(|v| v.as_str())
        .unwrap_or(&disc.repo)
        .to_string();
    let repo_short = repo_full
        .rsplit('/')
        .next()
        .unwrap_or(&repo_full)
        .to_string();
    let number = node.get("number").and_then(|v| v.as_u64()).unwrap_or(0);

    let head_oid = node
        .pointer("/commits/nodes/0/commit/oid")
        .and_then(|v| v.as_str())
        .map(str::to_string);

    let mut reason_set = reasons.clone();
    reason_set.remove("__review_requested_any");

    let (pending_users, pending_teams, pending_for_me_direct, pending_for_me_teams) =
        reconcile_review_requests(node, viewer_login, viewer_teams, &mut reason_set);

    let reviews = PrReviews {
        decision: map_review_decision(node.get("reviewDecision").and_then(|v| v.as_str())),
        pending_users,
        pending_teams,
        pending_for_me_direct,
        pending_for_me_teams,
        my_last_review: extract_my_last_review(node, viewer_login, head_oid.as_deref()),
        unresolved_threads_count: Some(unresolved_thread_count(node)),
        unresolved_threads_truncated: {
            let total = node
                .pointer("/reviewThreads/totalCount")
                .and_then(|v| v.as_u64())
                .unwrap_or(0);
            let len = node
                .pointer("/reviewThreads/nodes")
                .and_then(|v| v.as_array())
                .map(|a| a.len() as u64)
                .unwrap_or(0);
            total > len
        },
    };

    let ci = parse_ci_summary(node);
    let merge = parse_merge_info(node, caps);

    let _ = (client, warnings);

    Ok(WorkItem {
        node_id: node
            .get("id")
            .and_then(|v| v.as_str())
            .unwrap_or("")
            .to_string(),
        kind: ItemKind::PullRequest,
        host: host.to_string(),
        org: disc.org.clone(),
        repo: repo_full,
        repo_short,
        is_private: node
            .pointer("/repository/isPrivate")
            .and_then(|v| v.as_bool())
            .unwrap_or(false),
        number,
        title: node
            .get("title")
            .and_then(|v| v.as_str())
            .unwrap_or("")
            .to_string(),
        url: node
            .get("url")
            .and_then(|v| v.as_str())
            .unwrap_or("")
            .to_string(),
        author: node
            .pointer("/author/login")
            .and_then(|v| v.as_str())
            .map(str::to_string),
        created_at: node
            .get("createdAt")
            .and_then(|v| v.as_str())
            .and_then(parse_ts)
            .unwrap_or_else(Utc::now),
        updated_at: node
            .get("updatedAt")
            .and_then(|v| v.as_str())
            .and_then(parse_ts)
            .unwrap_or_else(Utc::now),
        reasons: canonical_reasons(&reason_set),
        issue: None,
        pr: Some(PrDetails {
            is_draft: node
                .get("isDraft")
                .and_then(|v| v.as_bool())
                .unwrap_or(false),
            assignees: login_list(node.pointer("/assignees/nodes")),
            labels: name_list(node.pointer("/labels/nodes")),
            head_oid,
            reviews,
            ci,
            merge,
        }),
        assessment: Default::default(),
    })
}

fn reconcile_review_requests(
    node: &Value,
    viewer_login: &str,
    viewer_teams: &[String],
    reasons: &mut HashSet<String>,
) -> (Vec<String>, Vec<String>, bool, Vec<String>) {
    let team_set: HashSet<String> = viewer_teams.iter().map(|t| t.to_lowercase()).collect();

    let mut pending_users = Vec::new();
    let mut pending_teams = Vec::new();
    let mut pending_for_me_direct = false;
    let mut pending_for_me_teams = Vec::new();

    if let Some(nodes) = node
        .pointer("/reviewRequests/nodes")
        .and_then(|v| v.as_array())
    {
        for rr in nodes {
            let reviewer = rr.get("requestedReviewer");
            let Some(reviewer) = reviewer else { continue };
            let typename = reviewer.get("__typename").and_then(|t| t.as_str());
            match typename {
                Some("User") => {
                    if let Some(login) = reviewer.get("login").and_then(|l| l.as_str()) {
                        pending_users.push(login.to_string());
                        if login.eq_ignore_ascii_case(viewer_login) {
                            pending_for_me_direct = true;
                        }
                    }
                }
                Some("Team") => {
                    let combined = reviewer
                        .get("combinedSlug")
                        .and_then(|s| s.as_str())
                        .map(str::to_string)
                        .or_else(|| {
                            reviewer
                                .get("slug")
                                .and_then(|s| s.as_str())
                                .map(|s| s.to_string())
                        });
                    if let Some(team) = combined {
                        pending_teams.push(team.clone());
                        if team_set.contains(&team.to_lowercase()) {
                            pending_for_me_teams.push(team);
                        }
                    }
                }
                _ => {}
            }
        }
    }

    if pending_for_me_direct {
        reasons.insert("review_requested_direct".to_string());
    }

    for team in &pending_for_me_teams {
        reasons.insert(format!("review_requested_team:{team}"));
    }

    pending_for_me_teams.sort();
    pending_for_me_teams.dedup();

    (
        pending_users,
        pending_teams,
        pending_for_me_direct,
        pending_for_me_teams,
    )
}

fn extract_my_last_review(
    node: &Value,
    viewer_login: &str,
    head_oid: Option<&str>,
) -> Option<MyLastReview> {
    let nodes = node.pointer("/latestReviews/nodes")?.as_array()?;
    let mut best: Option<MyLastReview> = None;

    for review in nodes {
        let author = review.pointer("/author/login")?.as_str()?;
        if !author.eq_ignore_ascii_case(viewer_login) {
            continue;
        }
        let state = review.get("state")?.as_str()?.to_string();
        let submitted_at = review
            .get("submittedAt")
            .and_then(|v| v.as_str())
            .and_then(parse_ts)?;
        let commit_oid = review
            .pointer("/commit/oid")
            .and_then(|v| v.as_str())
            .map(str::to_string);
        let is_on_head = head_oid.zip(commit_oid.as_deref()).map(|(h, c)| h == c);

        let candidate = MyLastReview {
            state,
            submitted_at,
            commit_oid,
            is_on_head,
        };

        best = Some(match best {
            None => candidate,
            Some(prev) if candidate.submitted_at > prev.submitted_at => candidate,
            Some(prev) => prev,
        });
    }

    best
}

fn parse_ci_summary(node: &Value) -> CiSummary {
    let rollup = node.pointer("/commits/nodes/0/commit/statusCheckRollup");
    let Some(rollup) = rollup else {
        return CiSummary {
            state: CiState::None,
            total_contexts: Some(0),
            ..CiSummary::default()
        };
    };

    let contexts = rollup.pointer("/contexts/nodes").and_then(|v| v.as_array());
    let total_count = rollup
        .pointer("/contexts/totalCount")
        .and_then(|v| v.as_u64());

    let mut passed_count = 0u64;
    let mut failing = Vec::new();
    let mut pending = Vec::new();

    if let Some(nodes) = contexts {
        for ctx in nodes {
            let typename = ctx.get("__typename").and_then(|t| t.as_str());
            match typename {
                Some("CheckRun") => {
                    let name = ctx
                        .get("name")
                        .and_then(|n| n.as_str())
                        .unwrap_or("check")
                        .to_string();
                    let status = ctx.get("status").and_then(|s| s.as_str()).unwrap_or("");
                    let conclusion = ctx.get("conclusion").and_then(|c| c.as_str()).unwrap_or("");
                    if matches!(
                        status,
                        "QUEUED" | "IN_PROGRESS" | "WAITING" | "PENDING" | "REQUESTED"
                    ) {
                        pending.push(name);
                    } else if matches!(conclusion, "SUCCESS" | "NEUTRAL" | "SKIPPED") {
                        passed_count += 1;
                    } else if matches!(
                        conclusion,
                        "FAILURE"
                            | "TIMED_OUT"
                            | "CANCELLED"
                            | "ACTION_REQUIRED"
                            | "STARTUP_FAILURE"
                            | "STALE"
                    ) {
                        failing.push(name);
                    }
                }
                Some("StatusContext") => {
                    let name = ctx
                        .get("context")
                        .and_then(|n| n.as_str())
                        .unwrap_or("status")
                        .to_string();
                    let state = ctx.get("state").and_then(|s| s.as_str()).unwrap_or("");
                    if matches!(state, "PENDING" | "EXPECTED") {
                        pending.push(name);
                    } else if state == "SUCCESS" {
                        passed_count += 1;
                    } else if matches!(state, "FAILURE" | "ERROR") {
                        failing.push(name);
                    }
                }
                _ => {}
            }
        }
    }

    let nodes_len = contexts.map(|a| a.len() as u64).unwrap_or(0);
    let contexts_truncated = total_count.unwrap_or(nodes_len) > nodes_len;

    let rollup_state = rollup.get("state").and_then(|s| s.as_str()).unwrap_or("");

    let state = if !failing.is_empty() {
        CiState::Failure
    } else if !pending.is_empty() {
        CiState::Pending
    } else {
        match rollup_state {
            "SUCCESS" => CiState::Success,
            "PENDING" | "EXPECTED" => CiState::Pending,
            "FAILURE" | "ERROR" => CiState::Failure,
            _ => CiState::Unknown,
        }
    };

    CiSummary {
        state,
        passed_count,
        failing,
        pending,
        total_contexts: total_count,
        contexts_truncated,
    }
}

fn parse_merge_info(node: &Value, caps: &Capabilities) -> MergeInfo {
    let conflicts = match node.get("mergeable").and_then(|v| v.as_str()) {
        Some("MERGEABLE") => MergeConflicts::None,
        Some("CONFLICTING") => MergeConflicts::Conflicting,
        _ => MergeConflicts::Unknown,
    };

    let readiness = match node.get("mergeStateStatus").and_then(|v| v.as_str()) {
        Some("CLEAN") => MergeReadiness::Clean,
        Some("BLOCKED") => MergeReadiness::Blocked,
        Some("BEHIND") => MergeReadiness::Behind,
        Some("DIRTY") => MergeReadiness::Dirty,
        Some("DRAFT") => MergeReadiness::Draft,
        Some("HAS_HOOKS") => MergeReadiness::HasHooks,
        Some("UNSTABLE") => MergeReadiness::Unstable,
        _ => MergeReadiness::Unknown,
    };

    let queue_status = if caps.merge_queue {
        let in_queue = node.get("isInMergeQueue").and_then(|v| v.as_bool());
        let entry = node.get("mergeQueueEntry");
        MergeQueueStatus {
            availability: QueueAvailability::Available,
            in_queue,
            state: entry
                .and_then(|e| e.get("state"))
                .and_then(|s| s.as_str())
                .map(str::to_string),
            position: entry
                .and_then(|e| e.get("position"))
                .and_then(|v| v.as_u64()),
            estimated_time_to_merge: entry
                .and_then(|e| e.get("estimatedTimeToMerge"))
                .and_then(|v| v.as_u64()),
        }
    } else {
        MergeQueueStatus::default()
    };

    MergeInfo {
        conflicts,
        readiness,
        queue_status,
        auto_merge_enabled: node.get("autoMergeRequest").is_some_and(|v| !v.is_null()),
    }
}

async fn parse_blockers(
    client: &dyn GhClient,
    host: &str,
    node: &Value,
    caps: &Capabilities,
    repo_full: &str,
    number: u64,
    warnings: &mut Vec<String>,
) -> RecordedBlockers {
    if caps.issue_dependencies && node.get("blockedBy").is_some() {
        let blocked = node.get("blockedBy");
        let total = blocked
            .and_then(|b| b.get("totalCount"))
            .and_then(|v| v.as_u64())
            .unwrap_or(0);
        let nodes = blocked
            .and_then(|b| b.get("nodes"))
            .and_then(|n| n.as_array());
        let items: Vec<BlockingIssue> = nodes
            .map(|arr| {
                arr.iter()
                    .filter_map(|b| {
                        Some(BlockingIssue {
                            repo: b
                                .pointer("/repository/nameWithOwner")?
                                .as_str()?
                                .to_string(),
                            number: b.get("number")?.as_u64()?,
                            title: b.get("title")?.as_str()?.to_string(),
                            state: b.get("state")?.as_str()?.to_string(),
                            url: b.get("url")?.as_str()?.to_string(),
                        })
                    })
                    .collect()
            })
            .unwrap_or_default();

        let availability = if total > items.len() as u64 {
            BlockerAvailability::Truncated
        } else {
            BlockerAvailability::Available
        };

        return RecordedBlockers {
            availability,
            items,
        };
    }

    if caps.issue_dependencies {
        return RecordedBlockers::default();
    }

    let endpoint = format!("repos/{repo_full}/issues/{number}/dependencies/blocked_by");
    match client.rest_get(host, &endpoint).await {
        Ok(resp) if resp.status == 200 => {
            if let Ok(body) = serde_json::from_str::<Value>(&resp.body) {
                let items: Vec<BlockingIssue> = body
                    .as_array()
                    .map(|arr| {
                        arr.iter()
                            .filter_map(|b| {
                                Some(BlockingIssue {
                                    repo: b
                                        .pointer("/repository/nameWithOwner")?
                                        .as_str()
                                        .or_else(|| b.get("repository")?.as_str())
                                        .map(str::to_string)?,
                                    number: b.get("number")?.as_u64()?,
                                    title: b.get("title")?.as_str()?.to_string(),
                                    state: b
                                        .get("state")
                                        .and_then(|s| s.as_str())
                                        .unwrap_or("OPEN")
                                        .to_string(),
                                    url: b
                                        .get("html_url")
                                        .or_else(|| b.get("url"))
                                        .and_then(|u| u.as_str())?
                                        .to_string(),
                                })
                            })
                            .collect()
                    })
                    .unwrap_or_default();
                return RecordedBlockers {
                    availability: BlockerAvailability::Available,
                    items,
                };
            }
        }
        Ok(_) | Err(_) => {}
    }

    let _ = warnings;
    RecordedBlockers::default()
}

async fn retry_mergeable_pass<C: GhClient>(
    client: &C,
    host: &str,
    items: &mut [WorkItem],
    retry_delay: Duration,
    warnings: &mut Vec<String>,
) -> anyhow::Result<()> {
    let mut retry_ids = Vec::new();
    for item in items.iter() {
        if let Some(pr) = &item.pr {
            if pr.merge.conflicts == MergeConflicts::Unknown
                || pr.merge.readiness == MergeReadiness::Unknown
            {
                retry_ids.push(item.node_id.clone());
            }
        }
    }

    if retry_ids.is_empty() {
        return Ok(());
    }

    sleep(retry_delay).await;

    let variables = serde_json::json!({ "ids": retry_ids });
    let resp = client
        .graphql(host, RETRY_MERGEABLE_QUERY, variables)
        .await?;
    collect_graphql_warnings(&resp, warnings);

    let nodes = resp
        .pointer("/data/nodes")
        .and_then(|v| v.as_array())
        .cloned()
        .unwrap_or_default();

    let mut updates: HashMap<String, (MergeConflicts, MergeReadiness)> = HashMap::new();
    for node in nodes {
        if node.is_null() {
            continue;
        }
        let Some(id) = node.get("id").and_then(|v| v.as_str()) else {
            continue;
        };
        let conflicts = match node.get("mergeable").and_then(|v| v.as_str()) {
            Some("MERGEABLE") => MergeConflicts::None,
            Some("CONFLICTING") => MergeConflicts::Conflicting,
            _ => MergeConflicts::Unknown,
        };
        let readiness = match node.get("mergeStateStatus").and_then(|v| v.as_str()) {
            Some("CLEAN") => MergeReadiness::Clean,
            Some("BLOCKED") => MergeReadiness::Blocked,
            Some("BEHIND") => MergeReadiness::Behind,
            Some("DIRTY") => MergeReadiness::Dirty,
            Some("DRAFT") => MergeReadiness::Draft,
            Some("HAS_HOOKS") => MergeReadiness::HasHooks,
            Some("UNSTABLE") => MergeReadiness::Unstable,
            _ => MergeReadiness::Unknown,
        };
        updates.insert(id.to_string(), (conflicts, readiness));
    }

    for item in items.iter_mut() {
        if let Some((conflicts, readiness)) = updates.get(&item.node_id) {
            if let Some(pr) = &mut item.pr {
                if pr.merge.conflicts == MergeConflicts::Unknown {
                    pr.merge.conflicts = *conflicts;
                }
                if pr.merge.readiness == MergeReadiness::Unknown {
                    pr.merge.readiness = *readiness;
                }
            }
        }
    }

    Ok(())
}

fn unresolved_thread_count(node: &Value) -> u64 {
    node.pointer("/reviewThreads/nodes")
        .and_then(|v| v.as_array())
        .map(|nodes| {
            nodes
                .iter()
                .filter(|t| t.get("isResolved").and_then(|v| v.as_bool()) == Some(false))
                .count() as u64
        })
        .unwrap_or(0)
}

fn map_review_decision(value: Option<&str>) -> ReviewDecision {
    match value {
        Some("APPROVED") => ReviewDecision::Approved,
        Some("CHANGES_REQUESTED") => ReviewDecision::ChangesRequested,
        Some("REVIEW_REQUIRED") => ReviewDecision::ReviewRequired,
        _ => ReviewDecision::Unknown,
    }
}

fn login_list(nodes: Option<&Value>) -> Vec<String> {
    nodes
        .and_then(|v| v.as_array())
        .map(|arr| {
            arr.iter()
                .filter_map(|n| n.get("login").and_then(|l| l.as_str()).map(str::to_string))
                .collect()
        })
        .unwrap_or_default()
}

fn name_list(nodes: Option<&Value>) -> Vec<String> {
    nodes
        .and_then(|v| v.as_array())
        .map(|arr| {
            arr.iter()
                .filter_map(|n| n.get("name").and_then(|l| l.as_str()).map(str::to_string))
                .collect()
        })
        .unwrap_or_default()
}

fn parse_ts(s: &str) -> Option<DateTime<Utc>> {
    DateTime::parse_from_rfc3339(s)
        .ok()
        .map(|dt| dt.with_timezone(&Utc))
}

fn collect_graphql_warnings(resp: &Value, warnings: &mut Vec<String>) {
    if let Some(errors) = resp.get("errors").and_then(|e| e.as_array()) {
        for err in errors {
            if let Some(msg) = err.get("message").and_then(|m| m.as_str()) {
                warnings.push(format!("GraphQL: {msg}"));
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::{OrgConfig, ThemeConfig, WebConfig};
    use crate::gh::{parse_rest_include_output, RestResponse};
    use async_trait::async_trait;
    use std::sync::Mutex;

    struct MockGhClient {
        state: Mutex<MockState>,
    }

    struct MockState {
        auth_hosts: HashSet<String>,
        viewer_login: String,
        issue_fields: Vec<String>,
        pr_fields: Vec<String>,
        teams_by_org: HashMap<String, Vec<String>>,
        teams_unavailable_orgs: HashSet<String>,
        rest: HashMap<String, RestResponse>,
        searches: HashMap<String, Vec<Value>>,
        hydrate_by_id: HashMap<String, Value>,
        retry_updates: HashMap<String, Value>,
        call_counts: HashMap<String, usize>,
    }

    impl MockGhClient {
        fn new() -> Self {
            Self {
                state: Mutex::new(MockState {
                    auth_hosts: HashSet::from(["github.com".to_string()]),
                    viewer_login: "octocat".to_string(),
                    issue_fields: vec!["blockedBy".to_string()],
                    pr_fields: vec!["isInMergeQueue".to_string(), "mergeQueueEntry".to_string()],
                    teams_by_org: HashMap::new(),
                    teams_unavailable_orgs: HashSet::new(),
                    rest: HashMap::new(),
                    searches: HashMap::new(),
                    hydrate_by_id: HashMap::new(),
                    retry_updates: HashMap::new(),
                    call_counts: HashMap::new(),
                }),
            }
        }

        fn with_search_pages(self, q: &str, pages: Vec<Value>) -> Self {
            {
                let mut state = self.state.lock().unwrap();
                state.searches.insert(q.to_string(), pages);
            }
            self
        }

        fn with_hydrate(self, id: &str, node: Value) -> Self {
            {
                let mut state = self.state.lock().unwrap();
                state.hydrate_by_id.insert(id.to_string(), node);
            }
            self
        }

        fn with_teams(self, org: &str, teams: Vec<String>) -> Self {
            {
                let mut state = self.state.lock().unwrap();
                state.teams_by_org.insert(org.to_string(), teams);
            }
            self
        }

        fn with_teams_unavailable(self, org: &str) -> Self {
            {
                let mut state = self.state.lock().unwrap();
                state.teams_unavailable_orgs.insert(org.to_string());
            }
            self
        }

        fn with_pr_fields(self, fields: Vec<String>) -> Self {
            {
                let mut state = self.state.lock().unwrap();
                state.pr_fields = fields;
            }
            self
        }

        fn with_rest(self, endpoint: &str, resp: RestResponse) -> Self {
            {
                let mut state = self.state.lock().unwrap();
                state.rest.insert(endpoint.to_string(), resp);
            }
            self
        }

        fn with_retry(self, id: &str, mergeable: &str, merge_state: &str) -> Self {
            {
                let mut state = self.state.lock().unwrap();
                state.retry_updates.insert(
                    id.to_string(),
                    serde_json::json!({
                        "id": id,
                        "mergeable": mergeable,
                        "mergeStateStatus": merge_state
                    }),
                );
            }
            self
        }

        fn call_count(&self, key: &str) -> usize {
            self.state
                .lock()
                .unwrap()
                .call_counts
                .get(key)
                .copied()
                .unwrap_or(0)
        }

        fn hydrate_call_count(&self) -> usize {
            self.state
                .lock()
                .unwrap()
                .call_counts
                .iter()
                .filter(|(k, _)| k.starts_with("HydrateNodes:"))
                .map(|(_, v)| v)
                .sum()
        }
    }

    #[async_trait]
    impl GhClient for MockGhClient {
        async fn check_auth(&self, host: &str) -> anyhow::Result<()> {
            let mut state = self.state.lock().unwrap();
            *state
                .call_counts
                .entry("check_auth".to_string())
                .or_insert(0) += 1;
            if state.auth_hosts.contains(host) {
                Ok(())
            } else {
                Err(anyhow!("not authed"))
            }
        }

        async fn graphql(
            &self,
            _host: &str,
            query: &str,
            variables: Value,
        ) -> anyhow::Result<Value> {
            let mut state = self.state.lock().unwrap();

            if query.contains("ViewerAndCapabilities") {
                *state
                    .call_counts
                    .entry("ViewerAndCapabilities".to_string())
                    .or_insert(0) += 1;
                return Ok(serde_json::json!({
                    "data": {
                        "viewer": { "login": state.viewer_login },
                        "issueType": { "fields": state.issue_fields.iter().map(|n| serde_json::json!({"name": n})).collect::<Vec<_>>() },
                        "pullRequestType": { "fields": state.pr_fields.iter().map(|n| serde_json::json!({"name": n})).collect::<Vec<_>>() },
                    }
                }));
            }

            if query.contains("organization(login:") || query.contains("OrgTeams") {
                *state.call_counts.entry("OrgTeams".to_string()).or_insert(0) += 1;
                let org = variables["org"].as_str().unwrap_or("");
                if state.teams_unavailable_orgs.contains(org) {
                    return Ok(serde_json::json!({
                        "data": { "organization": null }
                    }));
                }
                let teams = state.teams_by_org.get(org).cloned().unwrap_or_default();
                return Ok(serde_json::json!({
                    "data": {
                        "organization": {
                            "teams": {
                                "pageInfo": { "hasNextPage": false, "endCursor": null },
                                "nodes": teams.iter().map(|t| serde_json::json!({
                                    "slug": t.split('/').next_back().unwrap_or(t),
                                    "combinedSlug": t
                                })).collect::<Vec<_>>()
                            }
                        }
                    }
                }));
            }

            if query.contains("search(type: ISSUE") || query.contains("SearchDiscovery") {
                let q = variables["q"].as_str().unwrap_or("").to_string();
                let pages = state.searches.get(&q).cloned().unwrap_or_else(|| {
                    vec![serde_json::json!({
                        "issueCount": 0,
                        "pageInfo": { "hasNextPage": false, "endCursor": null },
                        "nodes": []
                    })]
                });
                let key = format!("search:{q}");
                let idx = *state.call_counts.entry(key.clone()).or_insert(0);
                state.call_counts.insert(key, idx + 1);
                let page = pages.get(idx).unwrap_or(&pages[pages.len() - 1]);
                return Ok(serde_json::json!({ "data": { "search": page } }));
            }

            if query.contains("RetryMergeable") {
                let ids = variables["ids"].as_array().cloned().unwrap_or_default();
                let nodes: Vec<Value> = ids
                    .iter()
                    .filter_map(|id| id.as_str())
                    .filter_map(|id| state.retry_updates.get(id).cloned())
                    .collect();
                return Ok(serde_json::json!({ "data": { "nodes": nodes } }));
            }

            if query.contains("HydrateNodes") {
                let ids = variables["ids"].as_array().cloned().unwrap_or_default();
                let batch_key = format!("HydrateNodes:{}", ids.len());
                *state.call_counts.entry(batch_key).or_insert(0) += 1;
                let nodes: Vec<Value> = ids
                    .iter()
                    .filter_map(|id| id.as_str())
                    .filter_map(|id| state.hydrate_by_id.get(id).cloned())
                    .collect();
                return Ok(serde_json::json!({ "data": { "nodes": nodes } }));
            }

            Err(anyhow!("unexpected graphql query"))
        }

        async fn rest_get(&self, _host: &str, endpoint: &str) -> anyhow::Result<RestResponse> {
            let state = self.state.lock().unwrap();
            state
                .rest
                .get(endpoint)
                .cloned()
                .ok_or_else(|| anyhow!("no rest mock for {endpoint}"))
        }
    }

    fn sample_pr_hydrate(id: &str, state: &str, mergeable: &str, merge_state: &str) -> Value {
        serde_json::json!({
            "__typename": "PullRequest",
            "id": id,
            "number": 1,
            "title": "Test PR",
            "url": format!("https://github.com/acme/repo/pull/1"),
            "state": state,
            "isDraft": false,
            "createdAt": "2024-01-01T00:00:00Z",
            "updatedAt": "2024-01-02T00:00:00Z",
            "repository": { "nameWithOwner": "acme/repo", "isPrivate": false },
            "author": { "login": "other" },
            "assignees": { "nodes": [] },
            "labels": { "nodes": [] },
            "reviewDecision": "REVIEW_REQUIRED",
            "mergeable": mergeable,
            "mergeStateStatus": merge_state,
            "reviewRequests": { "nodes": [] },
            "latestReviews": { "nodes": [] },
            "reviewThreads": { "totalCount": 0, "nodes": [] },
            "commits": { "nodes": [{ "commit": { "oid": "abc", "statusCheckRollup": null } }] }
        })
    }

    fn config_one_org(org: &str) -> Config {
        Config {
            refresh_interval_secs: 120,
            show_detail_pane: true,
            default_sort: crate::config::SortOrder::Turn,
            hide_merge_queue: false,
            hide_created_only_issues: false,
            max_age_days: None,
            theme: ThemeConfig::default(),
            cache_enabled: true,
            cache_path: None,
            web: WebConfig::default(),
            orgs: vec![OrgConfig {
                name: org.to_string(),
                host: "github.com".to_string(),
                verify_repo: None,
                include_repos: vec![],
                exclude_repos: vec![],
            }],
        }
    }

    #[tokio::test]
    async fn pagination_dedup_review_reasons() {
        let pr_id = "PR_kwDOA";
        let q_review_req = "org:acme is:open is:pr review-requested:@me";
        let q_reviewed = "org:acme is:open is:pr reviewed-by:@me";

        let client = MockGhClient::new()
            .with_search_pages(q_review_req, vec![serde_json::json!({
                "issueCount": 1,
                "pageInfo": { "hasNextPage": false, "endCursor": null },
                "nodes": [{
                    "__typename": "PullRequest",
                    "id": pr_id,
                    "updatedAt": "2024-01-02T00:00:00Z",
                    "repository": { "nameWithOwner": "acme/repo" }
                }]
            })])
            .with_search_pages(q_reviewed, vec![
                serde_json::json!({
                    "issueCount": 2,
                    "pageInfo": { "hasNextPage": true, "endCursor": "c1" },
                    "nodes": [{
                        "__typename": "PullRequest",
                        "id": pr_id,
                        "updatedAt": "2024-01-03T00:00:00Z",
                        "repository": { "nameWithOwner": "acme/repo" }
                    }]
                }),
                serde_json::json!({
                    "issueCount": 2,
                    "pageInfo": { "hasNextPage": false, "endCursor": null },
                    "nodes": []
                }),
            ])
            .with_hydrate(pr_id, {
                let mut v = sample_pr_hydrate(pr_id, "OPEN", "MERGEABLE", "CLEAN");
                if let Some(obj) = v.as_object_mut() {
                    obj.insert(
                        "reviewRequests".to_string(),
                        serde_json::json!({
                            "nodes": [{ "requestedReviewer": { "__typename": "User", "login": "octocat" } }]
                        }),
                    );
                    obj.insert(
                        "latestReviews".to_string(),
                        serde_json::json!({
                            "nodes": [{
                                "author": { "login": "octocat" },
                                "state": "COMMENTED",
                                "submittedAt": "2024-01-01T12:00:00Z",
                                "commit": { "oid": "abc" }
                            }]
                        }),
                    );
                }
                v
            });

        let snap = collect_all_with_retry_delay(&client, &config_one_org("acme"), Duration::ZERO)
            .await
            .unwrap();

        assert_eq!(snap.items.len(), 1);
        let item = &snap.items[0];
        assert!(item
            .reasons
            .contains(&"review_requested_direct".to_string()));
        assert!(item.reasons.contains(&"reviewed_previously".to_string()));
        let pr = item.pr.as_ref().unwrap();
        assert!(pr.reviews.pending_for_me_direct);
        assert!(pr.reviews.my_last_review.is_some());
    }

    #[tokio::test]
    async fn multi_org_exclude_and_team_review() {
        let pr_id = "PR_team";
        let client = MockGhClient::new()
            .with_teams("acme", vec!["acme/platform".to_string()])
            .with_search_pages(
                "org:acme org:other is:open is:pr review-requested:@me",
                vec![serde_json::json!({
                    "issueCount": 1,
                    "pageInfo": { "hasNextPage": false, "endCursor": null },
                    "nodes": [{
                        "__typename": "PullRequest",
                        "id": pr_id,
                        "updatedAt": "2024-01-02T00:00:00Z",
                        "repository": { "nameWithOwner": "acme/repo" }
                    }, {
                        "__typename": "PullRequest",
                        "id": "PR_excluded",
                        "updatedAt": "2024-01-02T00:00:00Z",
                        "repository": { "nameWithOwner": "acme/archived" }
                    }]
                })],
            )
            .with_hydrate(pr_id, {
                let mut v = sample_pr_hydrate(pr_id, "OPEN", "MERGEABLE", "CLEAN");
                if let Some(obj) = v.as_object_mut() {
                    obj.insert(
                        "reviewRequests".to_string(),
                        serde_json::json!({
                            "nodes": [{
                                "requestedReviewer": {
                                    "__typename": "Team",
                                    "slug": "platform",
                                    "combinedSlug": "acme/platform"
                                }
                            }]
                        }),
                    );
                }
                v
            });

        let config = Config {
            refresh_interval_secs: 120,
            show_detail_pane: true,
            default_sort: crate::config::SortOrder::Turn,
            hide_merge_queue: false,
            hide_created_only_issues: false,
            max_age_days: None,
            theme: ThemeConfig::default(),
            cache_enabled: true,
            cache_path: None,
            web: WebConfig::default(),
            orgs: vec![
                OrgConfig {
                    name: "acme".to_string(),
                    host: "github.com".to_string(),
                    verify_repo: None,
                    include_repos: vec![],
                    exclude_repos: vec!["acme/archived".to_string()],
                },
                OrgConfig {
                    name: "other".to_string(),
                    host: "github.com".to_string(),
                    verify_repo: None,
                    include_repos: vec![],
                    exclude_repos: vec![],
                },
            ],
        };

        let snap = collect_all_with_retry_delay(&client, &config, Duration::ZERO)
            .await
            .unwrap();

        assert_eq!(snap.orgs.len(), 2);
        assert_eq!(snap.items.len(), 1);
        assert!(snap.items[0]
            .reasons
            .iter()
            .any(|r| r == "review_requested_team:acme/platform"));
    }

    #[tokio::test]
    async fn closed_item_drops_on_second_collect() {
        let pr_id = "PR_close";
        let q = "org:acme is:open is:pr author:@me";

        let client_open = MockGhClient::new()
            .with_search_pages(
                q,
                vec![serde_json::json!({
                    "issueCount": 1,
                    "pageInfo": { "hasNextPage": false, "endCursor": null },
                    "nodes": [{
                        "__typename": "PullRequest",
                        "id": pr_id,
                        "updatedAt": "2024-01-02T00:00:00Z",
                        "repository": { "nameWithOwner": "acme/repo" }
                    }]
                })],
            )
            .with_hydrate(
                pr_id,
                sample_pr_hydrate(pr_id, "OPEN", "MERGEABLE", "CLEAN"),
            );

        let snap1 =
            collect_all_with_retry_delay(&client_open, &config_one_org("acme"), Duration::ZERO)
                .await
                .unwrap();
        assert_eq!(snap1.items.len(), 1);

        let client_closed = MockGhClient::new()
            .with_search_pages(
                q,
                vec![serde_json::json!({
                    "issueCount": 1,
                    "pageInfo": { "hasNextPage": false, "endCursor": null },
                    "nodes": [{
                        "__typename": "PullRequest",
                        "id": pr_id,
                        "updatedAt": "2024-01-02T00:00:00Z",
                        "repository": { "nameWithOwner": "acme/repo" }
                    }]
                })],
            )
            .with_hydrate(
                pr_id,
                sample_pr_hydrate(pr_id, "CLOSED", "MERGEABLE", "CLEAN"),
            );

        let snap2 =
            collect_all_with_retry_delay(&client_closed, &config_one_org("acme"), Duration::ZERO)
                .await
                .unwrap();
        assert!(snap2.items.is_empty());
    }

    #[tokio::test]
    async fn sso_verify_repo_warning_still_collects() {
        let client = MockGhClient::new().with_rest(
            "repos/acme/smoke",
            RestResponse {
                status: 403,
                headers: HashMap::from([(
                    "x-github-sso".to_string(),
                    "required; url=https://github.com/orgs/acme/sso".to_string(),
                )]),
                body: "{}".to_string(),
            },
        );

        let config = Config {
            refresh_interval_secs: 120,
            show_detail_pane: true,
            default_sort: crate::config::SortOrder::Turn,
            hide_merge_queue: false,
            hide_created_only_issues: false,
            max_age_days: None,
            theme: ThemeConfig::default(),
            cache_enabled: true,
            cache_path: None,
            web: WebConfig::default(),
            orgs: vec![OrgConfig {
                name: "acme".to_string(),
                host: "github.com".to_string(),
                verify_repo: Some("acme/smoke".to_string()),
                include_repos: vec![],
                exclude_repos: vec![],
            }],
        };

        let snap = collect_all_with_retry_delay(&client, &config, Duration::ZERO)
            .await
            .unwrap();

        assert!(snap
            .warnings
            .iter()
            .any(|w| w.contains("SAML SSO") && w.contains("acme")));
        assert_eq!(snap.orgs.len(), 1);
    }

    #[tokio::test]
    async fn mergeable_retry_updates_unknown() {
        let pr_id = "PR_retry";
        let q = "org:acme is:open is:pr author:@me";

        let client = MockGhClient::new()
            .with_search_pages(
                q,
                vec![serde_json::json!({
                    "issueCount": 1,
                    "pageInfo": { "hasNextPage": false, "endCursor": null },
                    "nodes": [{
                        "__typename": "PullRequest",
                        "id": pr_id,
                        "updatedAt": "2024-01-02T00:00:00Z",
                        "repository": { "nameWithOwner": "acme/repo" }
                    }]
                })],
            )
            .with_hydrate(
                pr_id,
                sample_pr_hydrate(pr_id, "OPEN", "UNKNOWN", "UNKNOWN"),
            )
            .with_retry(pr_id, "MERGEABLE", "CLEAN");

        let snap = collect_all_with_retry_delay(&client, &config_one_org("acme"), Duration::ZERO)
            .await
            .unwrap();

        let pr = snap.items[0].pr.as_ref().unwrap();
        assert_eq!(pr.merge.conflicts, MergeConflicts::None);
        assert_eq!(pr.merge.readiness, MergeReadiness::Clean);
    }

    #[test]
    fn auto_merge_request_sets_enabled_flag() {
        let caps = Capabilities::default();
        let with_request = serde_json::json!({
            "autoMergeRequest": { "enabledAt": "2024-01-01T00:00:00Z" }
        });
        let with_null = serde_json::json!({ "autoMergeRequest": null });

        assert!(parse_merge_info(&with_request, &caps).auto_merge_enabled);
        assert!(!parse_merge_info(&with_null, &caps).auto_merge_enabled);
    }

    #[tokio::test]
    async fn org_teams_failure_does_not_drop_sibling_org() {
        let good_id = "PR_good";
        let combined_q = "org:good org:restricted is:open is:pr author:@me";

        let client = MockGhClient::new()
            .with_teams_unavailable("restricted")
            .with_search_pages(
                combined_q,
                vec![serde_json::json!({
                    "issueCount": 1,
                    "pageInfo": { "hasNextPage": false, "endCursor": null },
                    "nodes": [{
                        "__typename": "PullRequest",
                        "id": good_id,
                        "updatedAt": "2024-01-02T00:00:00Z",
                        "repository": { "nameWithOwner": "good/repo" }
                    }]
                })],
            )
            .with_hydrate(
                good_id,
                sample_pr_hydrate(good_id, "OPEN", "MERGEABLE", "CLEAN"),
            );

        let config = Config {
            refresh_interval_secs: 120,
            show_detail_pane: true,
            default_sort: crate::config::SortOrder::Turn,
            hide_merge_queue: false,
            hide_created_only_issues: false,
            max_age_days: None,
            theme: Default::default(),
            cache_enabled: true,
            cache_path: None,
            web: WebConfig::default(),
            orgs: vec![
                OrgConfig {
                    name: "good".to_string(),
                    host: "github.com".to_string(),
                    verify_repo: None,
                    include_repos: vec![],
                    exclude_repos: vec![],
                },
                OrgConfig {
                    name: "restricted".to_string(),
                    host: "github.com".to_string(),
                    verify_repo: None,
                    include_repos: vec![],
                    exclude_repos: vec![],
                },
            ],
        };

        let snap = collect_all_with_retry_delay(&client, &config, Duration::ZERO)
            .await
            .unwrap();

        assert_eq!(snap.orgs.len(), 2);
        assert_eq!(snap.items.len(), 1);
        assert_eq!(snap.items[0].org, "good");
        assert!(snap
            .warnings
            .iter()
            .any(|w| w.contains("restricted") && w.contains("viewer teams")));
    }

    #[tokio::test]
    async fn hydrate_includes_auto_merge_when_supported() {
        let pr_id = "PR_auto";
        let q = "org:acme is:open is:pr author:@me";

        let mut node = sample_pr_hydrate(pr_id, "OPEN", "MERGEABLE", "CLEAN");
        if let Some(obj) = node.as_object_mut() {
            obj.insert(
                "autoMergeRequest".to_string(),
                serde_json::json!({ "enabledAt": "2024-01-01T00:00:00Z" }),
            );
        }

        let client = MockGhClient::new()
            .with_pr_fields(vec![
                "isInMergeQueue".to_string(),
                "mergeQueueEntry".to_string(),
                "autoMergeRequest".to_string(),
            ])
            .with_search_pages(
                q,
                vec![serde_json::json!({
                    "issueCount": 1,
                    "pageInfo": { "hasNextPage": false, "endCursor": null },
                    "nodes": [{
                        "__typename": "PullRequest",
                        "id": pr_id,
                        "updatedAt": "2024-01-02T00:00:00Z",
                        "repository": { "nameWithOwner": "acme/repo" }
                    }]
                })],
            )
            .with_hydrate(pr_id, node);

        let snap = collect_all_with_retry_delay(&client, &config_one_org("acme"), Duration::ZERO)
            .await
            .unwrap();

        assert!(snap.items[0].pr.as_ref().unwrap().merge.auto_merge_enabled);
    }

    #[test]
    fn rest_response_parsing_crlf_and_lf() {
        let crlf = "HTTP/1.1 403 Forbidden\r\nX-GitHub-SSO: required\r\n\r\n{}";
        let lf = "HTTP/2 200\ncontent-type: application/json\n\n{\"ok\":true}";
        let r1 = parse_rest_include_output(crlf).unwrap();
        let r2 = parse_rest_include_output(lf).unwrap();
        assert_eq!(r1.status, 403);
        assert!(r1.headers.contains_key("x-github-sso"));
        assert_eq!(r2.status, 200);
        assert_eq!(r2.body, "{\"ok\":true}");
    }

    #[test]
    fn build_scope_chunks_combines_orgs_and_splits_repos() {
        let two_orgs = vec!["org:acme".to_string(), "org:acme-labs".to_string()];
        let chunks = build_scope_chunks(&two_orgs);
        assert_eq!(chunks, vec!["org:acme org:acme-labs"]);

        let repos: Vec<String> = (1..=7).map(|i| format!("repo:acme/r{i}")).collect();
        let repo_chunks = build_scope_chunks(&repos);
        assert_eq!(repo_chunks.len(), 2);
        assert_eq!(repo_chunks[0].split_whitespace().count(), 5);
        assert_eq!(repo_chunks[1].split_whitespace().count(), 2);
    }

    #[tokio::test]
    async fn include_repos_uses_repo_scopes_and_filters() {
        let pr_id = "PR_api";
        let q = "repo:acme/api repo:acme/web is:open is:pr review-requested:@me";

        let client = MockGhClient::new()
            .with_search_pages(
                q,
                vec![serde_json::json!({
                    "issueCount": 2,
                    "pageInfo": { "hasNextPage": false, "endCursor": null },
                    "nodes": [{
                        "__typename": "PullRequest",
                        "id": pr_id,
                        "updatedAt": "2024-01-02T00:00:00Z",
                        "repository": { "nameWithOwner": "acme/api" }
                    }, {
                        "__typename": "PullRequest",
                        "id": "PR_skip",
                        "updatedAt": "2024-01-02T00:00:00Z",
                        "repository": { "nameWithOwner": "acme/other" }
                    }]
                })],
            )
            .with_hydrate(pr_id, {
                let mut v = sample_pr_hydrate(pr_id, "OPEN", "MERGEABLE", "CLEAN");
                if let Some(obj) = v.as_object_mut() {
                    obj.insert(
                        "repository".to_string(),
                        serde_json::json!({
                            "nameWithOwner": "acme/api",
                            "isPrivate": false
                        }),
                    );
                    obj.insert(
                        "url".to_string(),
                        Value::String("https://github.com/acme/api/pull/1".to_string()),
                    );
                }
                v
            });

        let config = Config {
            refresh_interval_secs: 120,
            show_detail_pane: true,
            default_sort: crate::config::SortOrder::Turn,
            hide_merge_queue: false,
            hide_created_only_issues: false,
            max_age_days: None,
            theme: ThemeConfig::default(),
            cache_enabled: true,
            cache_path: None,
            web: WebConfig::default(),
            orgs: vec![OrgConfig {
                name: "acme".to_string(),
                host: "github.com".to_string(),
                verify_repo: None,
                include_repos: vec!["api".to_string(), "acme/web".to_string()],
                exclude_repos: vec![],
            }],
        };

        let snap = collect_all_with_retry_delay(&client, &config, Duration::ZERO)
            .await
            .unwrap();
        assert_eq!(snap.items.len(), 1);
        assert_eq!(snap.items[0].repo, "acme/api");
    }

    #[tokio::test]
    async fn collector_session_caches_phase_zero() {
        let client = MockGhClient::new().with_teams("acme", vec![]);
        let config = config_one_org("acme");
        let mut session = CollectorSession::new();

        collect_all_with_options(&client, &config, &mut session, None, Duration::ZERO)
            .await
            .unwrap();
        collect_all_with_options(&client, &config, &mut session, None, Duration::ZERO)
            .await
            .unwrap();

        assert_eq!(client.call_count("check_auth"), 1);
        assert_eq!(client.call_count("ViewerAndCapabilities"), 1);
        assert_eq!(client.call_count("OrgTeams"), 1);
    }

    #[tokio::test]
    async fn incremental_hydration_skips_stable_items() {
        let stable_pr = "PR_stable";
        let volatile_pr = "PR_pending";
        let issue_id = "ISSUE_1";
        let q_author = "org:acme is:open is:pr author:@me";
        let q_created = "org:acme is:open is:issue author:@me";

        let client = MockGhClient::new()
            .with_search_pages(
                q_author,
                vec![serde_json::json!({
                    "issueCount": 2,
                    "pageInfo": { "hasNextPage": false, "endCursor": null },
                    "nodes": [
                        {
                            "__typename": "PullRequest",
                            "id": stable_pr,
                            "updatedAt": "2024-01-02T00:00:00Z",
                            "repository": { "nameWithOwner": "acme/repo" }
                        },
                        {
                            "__typename": "PullRequest",
                            "id": volatile_pr,
                            "updatedAt": "2024-01-03T00:00:00Z",
                            "repository": { "nameWithOwner": "acme/repo" }
                        }
                    ]
                })],
            )
            .with_search_pages(
                q_created,
                vec![serde_json::json!({
                    "issueCount": 1,
                    "pageInfo": { "hasNextPage": false, "endCursor": null },
                    "nodes": [{
                        "__typename": "Issue",
                        "id": issue_id,
                        "updatedAt": "2024-01-02T00:00:00Z",
                        "repository": { "nameWithOwner": "acme/repo" }
                    }]
                })],
            )
            .with_hydrate(
                stable_pr,
                sample_pr_hydrate(stable_pr, "OPEN", "MERGEABLE", "CLEAN"),
            )
            .with_hydrate(volatile_pr, {
                let mut v = sample_pr_hydrate(volatile_pr, "OPEN", "MERGEABLE", "CLEAN");
                if let Some(obj) = v.as_object_mut() {
                    obj.insert(
                        "commits".to_string(),
                        serde_json::json!({
                            "nodes": [{
                                "commit": {
                                    "oid": "abc",
                                    "statusCheckRollup": {
                                        "state": "PENDING",
                                        "contexts": { "totalCount": 1, "nodes": [{
                                            "__typename": "CheckRun",
                                            "name": "ci",
                                            "status": "IN_PROGRESS",
                                            "conclusion": null
                                        }]}
                                    }
                                }
                            }]
                        }),
                    );
                }
                v
            })
            .with_hydrate(
                issue_id,
                serde_json::json!({
                    "__typename": "Issue",
                    "id": issue_id,
                    "number": 9,
                    "title": "Issue",
                    "url": "https://github.com/acme/repo/issues/9",
                    "state": "OPEN",
                    "createdAt": "2024-01-01T00:00:00Z",
                    "updatedAt": "2024-01-02T00:00:00Z",
                    "repository": { "nameWithOwner": "acme/repo", "isPrivate": false },
                    "author": { "login": "octocat" },
                    "assignees": { "nodes": [] },
                    "labels": { "nodes": [] }
                }),
            );

        let config = config_one_org("acme");
        let mut session = CollectorSession::new();
        session.last_full_pr_hydration = Some(Instant::now());

        let snap1 = collect_all_with_options(&client, &config, &mut session, None, Duration::ZERO)
            .await
            .unwrap();
        assert_eq!(snap1.items.len(), 3);
        assert!(client.hydrate_call_count() > 0);

        let client2 = MockGhClient::new()
            .with_search_pages(
                q_author,
                vec![serde_json::json!({
                    "issueCount": 2,
                    "pageInfo": { "hasNextPage": false, "endCursor": null },
                    "nodes": [
                        {
                            "__typename": "PullRequest",
                            "id": stable_pr,
                            "updatedAt": "2024-01-02T00:00:00Z",
                            "repository": { "nameWithOwner": "acme/repo" }
                        },
                        {
                            "__typename": "PullRequest",
                            "id": volatile_pr,
                            "updatedAt": "2024-01-04T00:00:00Z",
                            "repository": { "nameWithOwner": "acme/repo" }
                        }
                    ]
                })],
            )
            .with_search_pages(
                q_created,
                vec![serde_json::json!({
                    "issueCount": 1,
                    "pageInfo": { "hasNextPage": false, "endCursor": null },
                    "nodes": [{
                        "__typename": "Issue",
                        "id": issue_id,
                        "updatedAt": "2024-01-02T00:00:00Z",
                        "repository": { "nameWithOwner": "acme/repo" }
                    }]
                })],
            )
            .with_hydrate(volatile_pr, {
                let mut v = sample_pr_hydrate(volatile_pr, "OPEN", "MERGEABLE", "CLEAN");
                if let Some(obj) = v.as_object_mut() {
                    obj.insert(
                        "updatedAt".to_string(),
                        Value::String("2024-01-04T00:00:00Z".to_string()),
                    );
                    obj.insert(
                        "commits".to_string(),
                        serde_json::json!({
                            "nodes": [{
                                "commit": {
                                    "oid": "abc",
                                    "statusCheckRollup": {
                                        "state": "PENDING",
                                        "contexts": { "totalCount": 1, "nodes": [{
                                            "__typename": "CheckRun",
                                            "name": "ci",
                                            "status": "IN_PROGRESS",
                                            "conclusion": null
                                        }]}
                                    }
                                }
                            }]
                        }),
                    );
                }
                v
            });

        let snap2 = collect_all_with_options(
            &client2,
            &config,
            &mut session,
            Some(&snap1.items),
            Duration::ZERO,
        )
        .await
        .unwrap();
        assert_eq!(snap2.items.len(), 3);
        assert_eq!(client2.hydrate_call_count(), 1);
    }
}
