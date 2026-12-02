use crate::model::{
    Assessment, Blocker, BlockerAvailability, BlockersCompleteness, CiState, ItemKind,
    MergeConflicts, MergeReadiness, PrDetails, ReviewDecision, Turn, TurnConfidence, TurnOwner,
    WorkItem,
};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StatusTone {
    Good,
    Warning,
    Danger,
    Info,
    Muted,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StatusBadge {
    pub text: String,
    pub tone: StatusTone,
}

pub fn evaluate_assessment(item: &WorkItem, viewer_login: Option<&str>) -> Assessment {
    let turn = evaluate_turn(item, viewer_login);
    let (blockers, blockers_completeness) = evaluate_blockers(item);
    Assessment {
        turn,
        blockers,
        blockers_completeness,
    }
}

pub fn evaluate_turn(item: &WorkItem, viewer_login: Option<&str>) -> Turn {
    match item.kind {
        ItemKind::PullRequest => evaluate_pr_turn(item, viewer_login),
        ItemKind::Issue => evaluate_issue_turn(item),
    }
}

pub fn evaluate_blockers(item: &WorkItem) -> (Vec<Blocker>, BlockersCompleteness) {
    match item.kind {
        ItemKind::PullRequest => evaluate_pr_blockers(item),
        ItemKind::Issue => evaluate_issue_blockers(item),
    }
}

pub fn is_queued_or_merging(item: &WorkItem) -> bool {
    item.pr.as_ref().is_some_and(|pr| {
        pr.merge.queue_status.in_queue == Some(true) || pr.merge.auto_merge_enabled
    })
}

pub fn is_created_only_issue(item: &WorkItem) -> bool {
    item.kind == ItemKind::Issue && item.reasons.len() == 1 && item.reasons[0] == "created"
}

pub fn is_within_days(
    item: &WorkItem,
    max_age_days: u64,
    now: chrono::DateTime<chrono::Utc>,
) -> bool {
    let days = i64::try_from(max_age_days).unwrap_or(i64::MAX / 86_400);
    let cutoff = now - chrono::Duration::days(days);
    item.updated_at >= cutoff
}

fn has_reason(item: &WorkItem, tag: &str) -> bool {
    item.reasons.iter().any(|r| r == tag)
}

fn make_turn(
    rule_id: &str,
    owner: TurnOwner,
    action: &str,
    confidence: TurnConfidence,
    explanation: &str,
) -> Turn {
    Turn {
        owner,
        action: action.into(),
        confidence,
        rule_ids: vec![rule_id.into()],
        explanation: explanation.into(),
    }
}

fn evaluate_pr_turn(item: &WorkItem, viewer_login: Option<&str>) -> Turn {
    let Some(pr) = item.pr.as_ref() else {
        return make_turn(
            "PR_FALLBACK_UNKNOWN",
            TurnOwner::Unknown,
            "triage_pr",
            TurnConfidence::Unknown,
            "Pull request details are missing; triage this item manually.",
        );
    };

    let is_author = has_reason(item, "authored")
        || viewer_login.is_some_and(|login| item.author.as_deref() == Some(login));
    let is_assigned = has_reason(item, "assigned");
    let is_owner = is_author || is_assigned;

    let queue_active = pr.merge.queue_status.in_queue == Some(true)
        && matches!(
            pr.merge.queue_status.state.as_deref(),
            None | Some("QUEUED" | "AWAITING_CHECKS" | "MERGEABLE")
        );

    if queue_active {
        return make_turn(
            "PR_QUEUED",
            TurnOwner::None,
            "wait_for_merge_queue",
            TurnConfidence::High,
            "This PR is in the merge queue; wait for checks and merge to complete.",
        );
    }
    if is_author && pr.is_draft {
        return make_turn(
            "PR_MY_DRAFT",
            TurnOwner::Me,
            "finish_draft",
            TurnConfidence::High,
            "You authored this draft PR; finish it and mark it ready for review.",
        );
    }
    if !is_author && pr.reviews.pending_for_me_direct && !pr.is_draft {
        return make_turn(
            "PR_REVIEW_DIRECT_NON_AUTHOR",
            TurnOwner::Me,
            "review_pr",
            TurnConfidence::High,
            "You were directly asked to review this PR (you are not the author).",
        );
    }
    if is_owner && pr.merge.conflicts == MergeConflicts::Conflicting {
        return make_turn(
            "PR_MY_FIX_CONFLICT",
            TurnOwner::Me,
            "resolve_conflicts",
            TurnConfidence::High,
            "Your PR has merge conflicts; resolve them before it can merge.",
        );
    }
    if is_owner && pr.reviews.decision == ReviewDecision::ChangesRequested {
        return make_turn(
            "PR_MY_ADDRESS_CHANGES",
            TurnOwner::Me,
            "address_review_feedback",
            TurnConfidence::High,
            "Reviewers requested changes; update the PR and re-request review.",
        );
    }
    if is_owner && pr.ci.state == CiState::Failure {
        return make_turn(
            "PR_MY_FIX_CI",
            TurnOwner::Me,
            "fix_failing_ci",
            TurnConfidence::High,
            "CI checks are failing on your PR; fix them to unblock merge.",
        );
    }
    if is_owner && pr.merge.readiness == MergeReadiness::Behind {
        return make_turn(
            "PR_MY_UPDATE_BRANCH",
            TurnOwner::Me,
            "update_branch",
            TurnConfidence::High,
            "Your branch is behind the base branch; update it to stay mergeable.",
        );
    }
    if is_owner
        && pr.merge.auto_merge_enabled
        && pr.merge.conflicts != MergeConflicts::Conflicting
        && pr.reviews.decision != ReviewDecision::ChangesRequested
        && pr.ci.state != CiState::Failure
        && (pr.merge.readiness == MergeReadiness::Clean || pr.ci.state == CiState::Pending)
    {
        return make_turn(
            "PR_AUTO_MERGE",
            TurnOwner::None,
            "wait_for_auto_merge",
            TurnConfidence::High,
            "Auto-merge is enabled; GitHub will merge this PR when checks pass.",
        );
    }
    if is_owner && pr.merge.readiness == MergeReadiness::Clean && pr.ci.state != CiState::Pending {
        return make_turn(
            "PR_MY_READY_TO_MERGE",
            TurnOwner::Me,
            "merge_or_enqueue",
            TurnConfidence::High,
            "Your PR looks mergeable; merge it or add it to the merge queue.",
        );
    }
    if is_owner && pr.ci.state == CiState::Pending {
        return make_turn(
            "PR_MY_WAIT_CI",
            TurnOwner::None,
            "wait_for_ci",
            TurnConfidence::High,
            "CI is still running on your PR; wait for checks to finish.",
        );
    }
    if is_owner
        && (!pr.reviews.pending_users.is_empty()
            || !pr.reviews.pending_teams.is_empty()
            || pr.reviews.decision == ReviewDecision::ReviewRequired)
    {
        return make_turn(
            "PR_MY_WAIT_REVIEW",
            TurnOwner::Others,
            "wait_for_review",
            TurnConfidence::High,
            "Your PR is waiting on reviewers before it can merge.",
        );
    }
    if is_owner
        && (matches!(
            pr.merge.readiness,
            MergeReadiness::Blocked | MergeReadiness::Unknown
        ) || pr.merge.conflicts == MergeConflicts::Unknown)
    {
        return make_turn(
            "PR_MY_UNEXPLAINED_BLOCK",
            TurnOwner::Unknown,
            "inspect_merge_state",
            TurnConfidence::Unknown,
            "Merge state is unclear or blocked; inspect branch protection and merge settings.",
        );
    }
    if pr.reviews.pending_for_me_direct && !pr.is_draft {
        return make_turn(
            "PR_REVIEW_DIRECT",
            TurnOwner::Me,
            "review_pr",
            TurnConfidence::High,
            "You have a pending direct review request on this PR.",
        );
    }
    if !pr.reviews.pending_for_me_teams.is_empty() && !pr.is_draft {
        return make_turn(
            "PR_REVIEW_TEAM",
            TurnOwner::Me,
            "review_pr_team_request",
            TurnConfidence::SharedWithTeam,
            "Your team was asked to review this PR; anyone on the team can respond.",
        );
    }
    if (pr.reviews.pending_for_me_direct || !pr.reviews.pending_for_me_teams.is_empty())
        && pr.is_draft
    {
        return make_turn(
            "PR_REVIEW_REQUESTED_DRAFT",
            TurnOwner::Others,
            "wait_for_ready_for_review",
            TurnConfidence::High,
            "Review was requested but the PR is still a draft; wait until it is ready.",
        );
    }
    if has_reason(item, "reviewed_previously") {
        return make_turn(
            "PR_REVIEWED_PREVIOUSLY",
            TurnOwner::Others,
            "monitor_author_response",
            TurnConfidence::High,
            "You reviewed this PR before; watch for updates from the author.",
        );
    }

    make_turn(
        "PR_FALLBACK_UNKNOWN",
        TurnOwner::Unknown,
        "triage_pr",
        TurnConfidence::Unknown,
        "Could not determine the next step for this PR; triage manually.",
    )
}

fn evaluate_issue_turn(item: &WorkItem) -> Turn {
    let Some(issue) = item.issue.as_ref() else {
        return make_turn(
            "ISSUE_FALLBACK_UNKNOWN",
            TurnOwner::Unknown,
            "triage_issue",
            TurnConfidence::Unknown,
            "Issue details are missing; triage this item manually.",
        );
    };

    let open_blockers = issue
        .recorded_blockers
        .items
        .iter()
        .filter(|b| b.state.eq_ignore_ascii_case("OPEN"))
        .count();

    if has_reason(item, "assigned") && open_blockers > 0 {
        return make_turn(
            "ISSUE_ASSIGNED_BLOCKED",
            TurnOwner::Others,
            "wait_for_blockers",
            TurnConfidence::High,
            "You are assigned but this issue is blocked by other open issues.",
        );
    }
    if has_reason(item, "assigned") {
        return make_turn(
            "ISSUE_ASSIGNED_ACTIVE",
            TurnOwner::Me,
            "work_on_issue",
            TurnConfidence::High,
            "You are assigned; this issue is ready for you to work on.",
        );
    }
    if has_reason(item, "created") && issue.assignees.is_empty() {
        return make_turn(
            "ISSUE_CREATED_UNASSIGNED",
            TurnOwner::Unknown,
            "triage_or_assign_issue",
            TurnConfidence::Unknown,
            "You opened this issue and nobody is assigned; triage or assign an owner.",
        );
    }
    if has_reason(item, "created") && !issue.assignees.is_empty() {
        return make_turn(
            "ISSUE_CREATED_ASSIGNED_OTHER",
            TurnOwner::Others,
            "wait_for_assignee",
            TurnConfidence::High,
            "You created this issue; wait for the assignee to make progress.",
        );
    }
    if has_reason(item, "mentioned") || has_reason(item, "commented") {
        return make_turn(
            "ISSUE_MENTIONED_OR_COMMENTED",
            TurnOwner::Unknown,
            "check_for_reply_needed",
            TurnConfidence::Unknown,
            "You were mentioned or commented here; check if a reply or action is needed.",
        );
    }

    make_turn(
        "ISSUE_FALLBACK_UNKNOWN",
        TurnOwner::Unknown,
        "triage_issue",
        TurnConfidence::Unknown,
        "Could not determine the next step for this issue; triage manually.",
    )
}

fn evaluate_pr_blockers(item: &WorkItem) -> (Vec<Blocker>, BlockersCompleteness) {
    let Some(pr) = item.pr.as_ref() else {
        return (Vec::new(), BlockersCompleteness::Unknown);
    };

    let mut blockers = Vec::new();

    if pr.is_draft {
        blockers.push(Blocker {
            code: "pr_is_draft".into(),
            detail: String::new(),
            source: "isDraft".into(),
        });
    }
    if pr.merge.conflicts == MergeConflicts::Conflicting {
        blockers.push(Blocker {
            code: "merge_conflicts".into(),
            detail: String::new(),
            source: "mergeable".into(),
        });
    }
    if pr.ci.state == CiState::Failure {
        blockers.push(Blocker {
            code: "ci_failing".into(),
            detail: ci_check_detail(&pr.ci.failing, pr.ci.failing.len() as u64),
            source: "statusCheckRollup".into(),
        });
    }
    if pr.ci.state == CiState::Pending {
        blockers.push(Blocker {
            code: "ci_pending".into(),
            detail: ci_check_detail(&pr.ci.pending, pr.ci.pending.len() as u64),
            source: "statusCheckRollup".into(),
        });
    }
    if pr.reviews.decision == ReviewDecision::ChangesRequested {
        blockers.push(Blocker {
            code: "changes_requested".into(),
            detail: String::new(),
            source: "reviewDecision".into(),
        });
    }
    if pr.reviews.decision == ReviewDecision::ReviewRequired {
        blockers.push(Blocker {
            code: "review_required".into(),
            detail: String::new(),
            source: "reviewDecision".into(),
        });
    }
    if pr.merge.readiness == MergeReadiness::Behind {
        blockers.push(Blocker {
            code: "branch_behind".into(),
            detail: String::new(),
            source: "mergeStateStatus".into(),
        });
    }
    let unresolved = pr.reviews.unresolved_threads_count.unwrap_or(0);
    if unresolved > 0 {
        blockers.push(Blocker {
            code: "unresolved_review_threads".into(),
            detail: format!("{unresolved} unresolved thread(s)"),
            source: "reviewThreads".into(),
        });
    }
    if pr.merge.queue_status.in_queue == Some(true) {
        let mut detail = String::new();
        if let Some(pos) = pr.merge.queue_status.position {
            detail.push_str(&format!("position #{pos}"));
        }
        if let Some(ref state) = pr.merge.queue_status.state {
            if !detail.is_empty() {
                detail.push_str(", ");
            }
            detail.push_str(state);
        }
        blockers.push(Blocker {
            code: "merge_queue_waiting".into(),
            detail,
            source: "mergeQueueEntry".into(),
        });
    }

    let has_known_block = blockers.iter().any(|b| {
        matches!(
            b.code.as_str(),
            "changes_requested"
                | "review_required"
                | "ci_failing"
                | "ci_pending"
                | "merge_conflicts"
                | "unresolved_review_threads"
        )
    });
    let branch_protection_unknown_block =
        pr.merge.readiness == MergeReadiness::Blocked && !has_known_block;

    if branch_protection_unknown_block {
        blockers.push(Blocker {
            code: "branch_protection_unknown_block".into(),
            detail: String::new(),
            source: "mergeStateStatus".into(),
        });
    }

    let completeness = pr_blockers_completeness(pr, branch_protection_unknown_block);
    (blockers, completeness)
}

fn ci_check_detail(names: &[String], count: u64) -> String {
    let preview: Vec<_> = names.iter().take(3).cloned().collect();
    if preview.is_empty() {
        return format!("{count} check(s)");
    }
    format!("{count} check(s): {}", preview.join(", "))
}

fn pr_blockers_completeness(
    pr: &PrDetails,
    branch_protection_unknown_block: bool,
) -> BlockersCompleteness {
    if pr.merge.conflicts == MergeConflicts::Unknown
        || pr.merge.readiness == MergeReadiness::Unknown
        || branch_protection_unknown_block
    {
        return BlockersCompleteness::Unknown;
    }
    if pr.ci.contexts_truncated
        || pr.reviews.unresolved_threads_truncated
        || pr.merge.queue_status.availability == crate::model::QueueAvailability::Unknown
    {
        return BlockersCompleteness::Partial;
    }
    BlockersCompleteness::Complete
}

fn evaluate_issue_blockers(item: &WorkItem) -> (Vec<Blocker>, BlockersCompleteness) {
    let Some(issue) = item.issue.as_ref() else {
        return (Vec::new(), BlockersCompleteness::Unknown);
    };

    let mut blockers = Vec::new();
    for b in issue
        .recorded_blockers
        .items
        .iter()
        .filter(|b| b.state.eq_ignore_ascii_case("OPEN"))
    {
        blockers.push(Blocker {
            code: "blocked_by_open_issue".into(),
            detail: format!("{}#{}: {}", b.repo, b.number, b.title),
            source: "blockedBy".into(),
        });
    }

    let completeness = match issue.recorded_blockers.availability {
        BlockerAvailability::Unknown => BlockersCompleteness::Unknown,
        BlockerAvailability::Truncated => BlockersCompleteness::Partial,
        BlockerAvailability::Available => BlockersCompleteness::Complete,
    };

    (blockers, completeness)
}

fn ci_count_suffix(ci: &crate::model::CiSummary) -> Option<String> {
    let total = ci.total_contexts?;
    if total == 0 {
        return None;
    }
    match ci.state {
        CiState::Failure => {
            let fail = ci.failing.len() as u64;
            Some(format!("CI {fail}/{total} failed"))
        }
        CiState::Pending => {
            let passed = ci.passed_count;
            Some(format!("CI {passed}/{total} running"))
        }
        CiState::Success => Some(format!("CI {total}/{total}")),
        _ => None,
    }
}

fn append_ci(base: &str, ci: &crate::model::CiSummary) -> String {
    match ci_count_suffix(ci) {
        Some(suffix) => format!("{base} · {suffix}"),
        None => base.to_string(),
    }
}

pub fn format_status(item: &WorkItem) -> StatusBadge {
    match item.kind {
        ItemKind::PullRequest => format_pr_status(item),
        ItemKind::Issue => format_issue_status(item),
    }
}

fn format_pr_status(item: &WorkItem) -> StatusBadge {
    let Some(pr) = item.pr.as_ref() else {
        return StatusBadge {
            text: "Unknown".into(),
            tone: StatusTone::Muted,
        };
    };

    if pr.merge.queue_status.in_queue == Some(true) {
        let text = match pr.merge.queue_status.position {
            Some(pos) => format!("Queued (#{pos})"),
            None => "Queued".into(),
        };
        return StatusBadge {
            text,
            tone: StatusTone::Info,
        };
    }

    if pr.is_draft {
        let text = match ci_count_suffix(&pr.ci) {
            Some(ci) => format!("Draft · {ci}"),
            None => "Draft".into(),
        };
        return StatusBadge {
            text,
            tone: StatusTone::Muted,
        };
    }

    if pr.merge.conflicts == MergeConflicts::Conflicting {
        return StatusBadge {
            text: "Conflicts".into(),
            tone: StatusTone::Danger,
        };
    }

    if pr.ci.state == CiState::Failure {
        let mut text = ci_count_suffix(&pr.ci).unwrap_or_else(|| "CI failed".into());
        if pr.reviews.decision == ReviewDecision::ChangesRequested {
            text.push_str(" · Changes req");
        }
        return StatusBadge {
            text,
            tone: StatusTone::Danger,
        };
    }

    if pr.merge.auto_merge_enabled {
        if pr.ci.state == CiState::Pending {
            let text = append_ci("Auto-merge", &pr.ci);
            return StatusBadge {
                text,
                tone: StatusTone::Info,
            };
        }
        if pr.merge.readiness == MergeReadiness::Clean {
            let text = append_ci("Auto-merge", &pr.ci);
            return StatusBadge {
                text,
                tone: StatusTone::Info,
            };
        }
    }

    if pr.ci.state == CiState::Pending {
        let mut text = ci_count_suffix(&pr.ci).unwrap_or_else(|| "CI running".into());
        if pr.reviews.decision == ReviewDecision::ChangesRequested {
            text.push_str(" · Changes req");
        }
        return StatusBadge {
            text,
            tone: StatusTone::Warning,
        };
    }

    if pr.reviews.decision == ReviewDecision::ChangesRequested {
        let text = match ci_count_suffix(&pr.ci) {
            Some(ci) => format!("Changes req · {ci}"),
            None => "Changes req".into(),
        };
        return StatusBadge {
            text,
            tone: StatusTone::Danger,
        };
    }

    if pr.merge.readiness == MergeReadiness::Behind {
        let text = append_ci("Behind", &pr.ci);
        return StatusBadge {
            text,
            tone: StatusTone::Warning,
        };
    }

    let is_clean = pr.merge.readiness == MergeReadiness::Clean;
    let needs_review = pr.reviews.decision == ReviewDecision::ReviewRequired
        || ((!pr.reviews.pending_users.is_empty() || !pr.reviews.pending_teams.is_empty())
            && !is_clean);

    if needs_review {
        let text = match ci_count_suffix(&pr.ci) {
            Some(ci) => format!("Needs review · {ci}"),
            None => "Needs review".into(),
        };
        return StatusBadge {
            text,
            tone: StatusTone::Warning,
        };
    }

    if is_clean {
        let text = append_ci("Mergeable", &pr.ci);
        return StatusBadge {
            text,
            tone: StatusTone::Good,
        };
    }

    if matches!(
        pr.merge.readiness,
        MergeReadiness::Blocked | MergeReadiness::Unknown
    ) {
        return StatusBadge {
            text: "Blocked (unknown)".into(),
            tone: StatusTone::Warning,
        };
    }

    StatusBadge {
        text: "Unknown".into(),
        tone: StatusTone::Muted,
    }
}

fn format_issue_status(item: &WorkItem) -> StatusBadge {
    let Some(issue) = item.issue.as_ref() else {
        return StatusBadge {
            text: "Unknown".into(),
            tone: StatusTone::Muted,
        };
    };

    let open_blockers = issue
        .recorded_blockers
        .items
        .iter()
        .filter(|b| b.state.eq_ignore_ascii_case("OPEN"))
        .count();

    if open_blockers > 0 {
        return StatusBadge {
            text: format!("Blocked ({open_blockers})"),
            tone: StatusTone::Danger,
        };
    }

    if issue.recorded_blockers.availability == BlockerAvailability::Unknown {
        return StatusBadge {
            text: "Open · blockers?".into(),
            tone: StatusTone::Muted,
        };
    }

    StatusBadge {
        text: "Open".into(),
        tone: StatusTone::Info,
    }
}

pub fn format_reasons(reasons: &[String]) -> String {
    let mut seen_labels = std::collections::HashSet::new();
    reasons
        .iter()
        .map(|r| format_reason_tag(r))
        .filter(|l| seen_labels.insert(l.clone()))
        .collect::<Vec<_>>()
        .join(", ")
}

fn format_reason_tag(reason: &str) -> String {
    if reason == "review_requested_direct" {
        return "Review req".into();
    }
    if let Some(team) = reason.strip_prefix("review_requested_team:") {
        let short = team.rsplit_once('/').map(|(_, t)| t).unwrap_or(team);
        return format!("Team: {short}");
    }
    match reason {
        "authored" => "Author".into(),
        "created" => "Created".into(),
        "assigned" => "Assigned".into(),
        "reviewed_previously" => "Reviewed".into(),
        "mentioned" => "Mentioned".into(),
        "commented" => "Commented".into(),
        other => other.to_string(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::{
        BlockingIssue, CiSummary, IssueDetails, MergeInfo, PrReviews, RecordedBlockers,
    };
    use chrono::Utc;

    fn base_item(kind: ItemKind) -> WorkItem {
        WorkItem {
            node_id: "n1".into(),
            kind,
            host: "github.com".into(),
            org: "acme".into(),
            repo: "acme/api".into(),
            repo_short: "api".into(),
            is_private: false,
            number: 42,
            title: "Test".into(),
            url: "https://example.com".into(),
            author: Some("alice".into()),
            created_at: Utc::now(),
            updated_at: Utc::now(),
            reasons: Vec::new(),
            issue: None,
            pr: None,
            assessment: Assessment::default(),
        }
    }

    fn default_pr() -> PrDetails {
        let merge = MergeInfo {
            conflicts: MergeConflicts::None,
            readiness: MergeReadiness::Clean,
            queue_status: crate::model::MergeQueueStatus {
                availability: crate::model::QueueAvailability::Available,
                ..Default::default()
            },
            auto_merge_enabled: false,
        };
        PrDetails {
            is_draft: false,
            assignees: Vec::new(),
            labels: Vec::new(),
            head_oid: None,
            reviews: PrReviews::default(),
            ci: CiSummary::default(),
            merge,
        }
    }

    fn pr_with_ci(state: CiState, passed: u64, total: u64, pending: &[&str]) -> PrDetails {
        let mut pr = default_pr();
        pr.ci.state = state;
        pr.ci.passed_count = passed;
        pr.ci.total_contexts = Some(total);
        pr.ci.pending = pending.iter().map(|s| (*s).to_string()).collect();
        pr
    }

    #[test]
    fn simultaneous_review_and_ci_pending() {
        let mut item = base_item(ItemKind::PullRequest);
        item.reasons = vec!["review_requested_direct".into()];
        let mut pr = pr_with_ci(CiState::Pending, 2, 5, &["lint", "test"]);
        pr.reviews.pending_for_me_direct = true;
        pr.merge.readiness = MergeReadiness::Clean;
        item.pr = Some(pr);

        let a = evaluate_assessment(&item, Some("bob"));
        assert_eq!(a.turn.owner, TurnOwner::Me);
        assert_eq!(a.turn.action, "review_pr");
        assert!(a.blockers.iter().any(|b| b.code == "ci_pending"));
        let badge = format_status(&item);
        assert!(badge.text.contains("CI 2/5 running"));
        assert_eq!(badge.tone, StatusTone::Warning);
    }

    #[test]
    fn team_review_shared_confidence() {
        let mut item = base_item(ItemKind::PullRequest);
        item.pr = Some({
            let mut pr = default_pr();
            pr.reviews.pending_for_me_teams = vec!["acme/reviewers".into()];
            pr
        });
        let a = evaluate_assessment(&item, Some("bob"));
        assert_eq!(a.turn.confidence, TurnConfidence::SharedWithTeam);
        assert_eq!(a.turn.action, "review_pr_team_request");
    }

    #[test]
    fn direct_review_request() {
        let mut item = base_item(ItemKind::PullRequest);
        item.pr = Some({
            let mut pr = default_pr();
            pr.reviews.pending_for_me_direct = true;
            pr
        });
        let a = evaluate_assessment(&item, Some("bob"));
        assert_eq!(a.turn.action, "review_pr");
        assert_eq!(a.turn.confidence, TurnConfidence::High);
    }

    #[test]
    fn reviewed_previously() {
        let mut item = base_item(ItemKind::PullRequest);
        item.reasons = vec!["reviewed_previously".into()];
        item.pr = Some(default_pr());
        let a = evaluate_assessment(&item, Some("bob"));
        assert_eq!(a.turn.action, "monitor_author_response");
        assert_eq!(a.turn.owner, TurnOwner::Others);
    }

    #[test]
    fn my_draft_pr() {
        let mut item = base_item(ItemKind::PullRequest);
        item.reasons = vec!["authored".into()];
        item.author = Some("alice".into());
        item.pr = Some({
            let mut pr = default_pr();
            pr.is_draft = true;
            pr
        });
        let a = evaluate_assessment(&item, Some("alice"));
        assert_eq!(a.turn.rule_ids[0], "PR_MY_DRAFT");
        assert!(a.blockers.iter().any(|b| b.code == "pr_is_draft"));
    }

    #[test]
    fn draft_review_requested() {
        let mut item = base_item(ItemKind::PullRequest);
        item.pr = Some({
            let mut pr = default_pr();
            pr.is_draft = true;
            pr.reviews.pending_for_me_direct = true;
            pr
        });
        let a = evaluate_assessment(&item, Some("bob"));
        assert_eq!(a.turn.action, "wait_for_ready_for_review");
        assert_eq!(a.turn.owner, TurnOwner::Others);
    }

    #[test]
    fn merge_queue_pr() {
        let mut item = base_item(ItemKind::PullRequest);
        item.reasons = vec!["authored".into()];
        item.pr = Some({
            let mut pr = default_pr();
            pr.merge.queue_status.in_queue = Some(true);
            pr.merge.queue_status.state = Some("QUEUED".into());
            pr.merge.queue_status.position = Some(3);
            pr
        });
        let a = evaluate_assessment(&item, Some("alice"));
        assert_eq!(a.turn.rule_ids[0], "PR_QUEUED");
        let badge = format_status(&item);
        assert_eq!(badge.text, "Queued (#3)");
    }

    #[test]
    fn author_conflicts() {
        let mut item = base_item(ItemKind::PullRequest);
        item.reasons = vec!["authored".into()];
        item.pr = Some({
            let mut pr = default_pr();
            pr.merge.conflicts = MergeConflicts::Conflicting;
            pr
        });
        let a = evaluate_assessment(&item, Some("alice"));
        assert_eq!(a.turn.action, "resolve_conflicts");
    }

    #[test]
    fn author_changes_requested() {
        let mut item = base_item(ItemKind::PullRequest);
        item.reasons = vec!["authored".into()];
        item.pr = Some({
            let mut pr = default_pr();
            pr.reviews.decision = ReviewDecision::ChangesRequested;
            pr
        });
        let a = evaluate_assessment(&item, Some("alice"));
        assert_eq!(a.turn.action, "address_review_feedback");
    }

    #[test]
    fn author_failing_ci() {
        let mut item = base_item(ItemKind::PullRequest);
        item.reasons = vec!["authored".into()];
        item.pr = Some({
            let mut pr = default_pr();
            pr.ci.state = CiState::Failure;
            pr.ci.failing = vec!["unit".into()];
            pr.ci.total_contexts = Some(3);
            pr
        });
        let a = evaluate_assessment(&item, Some("alice"));
        assert_eq!(a.turn.action, "fix_failing_ci");
    }

    #[test]
    fn author_behind_branch() {
        let mut item = base_item(ItemKind::PullRequest);
        item.reasons = vec!["authored".into()];
        item.pr = Some({
            let mut pr = default_pr();
            pr.merge.readiness = MergeReadiness::Behind;
            pr.ci.state = CiState::Success;
            pr
        });
        let a = evaluate_assessment(&item, Some("alice"));
        assert_eq!(a.turn.action, "update_branch");
    }

    #[test]
    fn author_mergeable_clean() {
        let mut item = base_item(ItemKind::PullRequest);
        item.reasons = vec!["authored".into()];
        item.pr = Some({
            let mut pr = default_pr();
            pr.merge.readiness = MergeReadiness::Clean;
            pr.ci.state = CiState::Success;
            pr.ci.total_contexts = Some(4);
            pr
        });
        let a = evaluate_assessment(&item, Some("alice"));
        assert_eq!(a.turn.action, "merge_or_enqueue");
        let badge = format_status(&item);
        assert!(badge.text.contains("Mergeable"));
    }

    #[test]
    fn author_wait_ci() {
        let mut item = base_item(ItemKind::PullRequest);
        item.reasons = vec!["authored".into()];
        item.pr = Some(pr_with_ci(CiState::Pending, 0, 3, &["build"]));
        let a = evaluate_assessment(&item, Some("alice"));
        assert_eq!(a.turn.action, "wait_for_ci");
        assert_eq!(a.turn.owner, TurnOwner::None);
    }

    #[test]
    fn author_wait_review() {
        let mut item = base_item(ItemKind::PullRequest);
        item.reasons = vec!["authored".into()];
        item.pr = Some({
            let mut pr = default_pr();
            pr.reviews.pending_users = vec!["bob".into()];
            pr.reviews.decision = ReviewDecision::ReviewRequired;
            pr.merge.conflicts = MergeConflicts::None;
            pr.merge.readiness = MergeReadiness::Blocked;
            pr.ci.state = CiState::Success;
            pr
        });
        let a = evaluate_assessment(&item, Some("alice"));
        assert_eq!(a.turn.action, "wait_for_review");
    }

    #[test]
    fn unknown_mergeability_turn() {
        let mut item = base_item(ItemKind::PullRequest);
        item.reasons = vec!["authored".into()];
        item.pr = Some({
            let mut pr = default_pr();
            pr.merge.readiness = MergeReadiness::Unknown;
            pr
        });
        let a = evaluate_assessment(&item, Some("alice"));
        assert_eq!(a.turn.action, "inspect_merge_state");
        assert_eq!(a.blockers_completeness, BlockersCompleteness::Unknown);
    }

    #[test]
    fn branch_protection_unknown_block() {
        let mut item = base_item(ItemKind::PullRequest);
        item.reasons = vec!["authored".into()];
        item.pr = Some({
            let mut pr = default_pr();
            pr.merge.readiness = MergeReadiness::Blocked;
            pr.ci.state = CiState::Success;
            pr.reviews.decision = ReviewDecision::Approved;
            pr
        });
        let a = evaluate_assessment(&item, Some("alice"));
        assert!(a
            .blockers
            .iter()
            .any(|b| b.code == "branch_protection_unknown_block"));
        assert_eq!(a.blockers_completeness, BlockersCompleteness::Unknown);
        let badge = format_status(&item);
        assert_eq!(badge.text, "Blocked (unknown)");
    }

    #[test]
    fn issue_assigned_blocked() {
        let mut item = base_item(ItemKind::Issue);
        item.reasons = vec!["assigned".into()];
        item.issue = Some(IssueDetails {
            assignees: vec!["alice".into()],
            labels: Vec::new(),
            recorded_blockers: RecordedBlockers {
                availability: BlockerAvailability::Available,
                items: vec![BlockingIssue {
                    repo: "acme/api".into(),
                    number: 1,
                    title: "Blocker".into(),
                    state: "OPEN".into(),
                    url: String::new(),
                }],
            },
        });
        let a = evaluate_assessment(&item, Some("alice"));
        assert_eq!(a.turn.action, "wait_for_blockers");
        let badge = format_status(&item);
        assert_eq!(badge.text, "Blocked (1)");
    }

    #[test]
    fn issue_assigned_active_unknown_blockers_completeness() {
        let mut item = base_item(ItemKind::Issue);
        item.reasons = vec!["assigned".into()];
        item.issue = Some(IssueDetails {
            assignees: vec!["alice".into()],
            labels: Vec::new(),
            recorded_blockers: RecordedBlockers {
                availability: BlockerAvailability::Unknown,
                items: Vec::new(),
            },
        });
        let a = evaluate_assessment(&item, Some("alice"));
        assert_eq!(a.turn.action, "work_on_issue");
        assert_eq!(a.blockers_completeness, BlockersCompleteness::Unknown);
    }

    #[test]
    fn issue_created_unassigned() {
        let mut item = base_item(ItemKind::Issue);
        item.reasons = vec!["created".into()];
        item.issue = Some(IssueDetails {
            assignees: Vec::new(),
            labels: Vec::new(),
            recorded_blockers: RecordedBlockers::default(),
        });
        let a = evaluate_assessment(&item, Some("alice"));
        assert_eq!(a.turn.action, "triage_or_assign_issue");
    }

    #[test]
    fn issue_created_assigned_other() {
        let mut item = base_item(ItemKind::Issue);
        item.reasons = vec!["created".into()];
        item.issue = Some(IssueDetails {
            assignees: vec!["bob".into()],
            labels: Vec::new(),
            recorded_blockers: RecordedBlockers::default(),
        });
        let a = evaluate_assessment(&item, Some("alice"));
        assert_eq!(a.turn.action, "wait_for_assignee");
    }

    #[test]
    fn issue_mentioned_unknown_owner() {
        let mut item = base_item(ItemKind::Issue);
        item.reasons = vec!["mentioned".into()];
        item.issue = Some(IssueDetails {
            assignees: Vec::new(),
            labels: Vec::new(),
            recorded_blockers: RecordedBlockers::default(),
        });
        let a = evaluate_assessment(&item, Some("alice"));
        assert_eq!(a.turn.owner, TurnOwner::Unknown);
    }

    #[test]
    fn format_reasons_maps_and_dedupes() {
        let reasons = vec![
            "authored".into(),
            "review_requested_direct".into(),
            "review_requested_team:acme/platform".into(),
            "authored".into(),
        ];
        assert_eq!(
            format_reasons(&reasons),
            "Author, Review req, Team: platform"
        );
    }

    #[test]
    fn format_status_ci_failed_count() {
        let mut item = base_item(ItemKind::PullRequest);
        item.pr = Some({
            let mut pr = default_pr();
            pr.ci.state = CiState::Failure;
            pr.ci.failing = vec!["a".into(), "b".into()];
            pr.ci.total_contexts = Some(5);
            pr
        });
        let badge = format_status(&item);
        assert_eq!(badge.text, "CI 2/5 failed");
    }

    #[test]
    fn review_direct_non_author_assigned() {
        let mut item = base_item(ItemKind::PullRequest);
        item.reasons = vec!["assigned".into(), "review_requested_direct".into()];
        item.author = Some("carol".into());
        item.pr = Some({
            let mut pr = default_pr();
            pr.reviews.pending_for_me_direct = true;
            pr
        });
        let a = evaluate_assessment(&item, Some("bob"));
        assert_eq!(a.turn.rule_ids[0], "PR_REVIEW_DIRECT_NON_AUTHOR");
    }

    #[test]
    fn partial_blockers_ci_truncated() {
        let mut item = base_item(ItemKind::PullRequest);
        item.pr = Some({
            let mut pr = default_pr();
            pr.ci.contexts_truncated = true;
            pr.merge.conflicts = MergeConflicts::None;
            pr.merge.readiness = MergeReadiness::Clean;
            pr
        });
        let a = evaluate_assessment(&item, None);
        assert_eq!(a.blockers_completeness, BlockersCompleteness::Partial);
    }

    #[test]
    fn is_queued_or_merging_merge_queue() {
        let mut item = base_item(ItemKind::PullRequest);
        item.pr = Some({
            let mut pr = default_pr();
            pr.merge.queue_status.in_queue = Some(true);
            pr
        });
        assert!(is_queued_or_merging(&item));
    }

    #[test]
    fn is_queued_or_merging_auto_merge() {
        let mut item = base_item(ItemKind::PullRequest);
        item.pr = Some({
            let mut pr = default_pr();
            pr.merge.auto_merge_enabled = true;
            pr
        });
        assert!(is_queued_or_merging(&item));
    }

    #[test]
    fn is_queued_or_merging_normal_pr() {
        let mut item = base_item(ItemKind::PullRequest);
        item.pr = Some(default_pr());
        assert!(!is_queued_or_merging(&item));
    }

    #[test]
    fn is_queued_or_merging_issue() {
        let item = base_item(ItemKind::Issue);
        assert!(!is_queued_or_merging(&item));
    }

    #[test]
    fn auto_merge_format_clean_success() {
        let mut item = base_item(ItemKind::PullRequest);
        item.pr = Some({
            let mut pr = default_pr();
            pr.merge.auto_merge_enabled = true;
            pr.merge.readiness = MergeReadiness::Clean;
            pr.ci.state = CiState::Success;
            pr.ci.total_contexts = Some(4);
            pr
        });
        let badge = format_status(&item);
        assert_eq!(badge.text, "Auto-merge · CI 4/4");
        assert_eq!(badge.tone, StatusTone::Info);
    }

    #[test]
    fn auto_merge_format_ci_pending() {
        let mut item = base_item(ItemKind::PullRequest);
        item.pr = Some({
            let mut pr = pr_with_ci(CiState::Pending, 2, 5, &["lint"]);
            pr.merge.auto_merge_enabled = true;
            pr.merge.readiness = MergeReadiness::Clean;
            pr
        });
        let badge = format_status(&item);
        assert_eq!(badge.text, "Auto-merge · CI 2/5 running");
        assert_eq!(badge.tone, StatusTone::Info);
    }

    #[test]
    fn auto_merge_failing_ci_shows_failure_not_auto_merge() {
        let mut item = base_item(ItemKind::PullRequest);
        item.pr = Some({
            let mut pr = default_pr();
            pr.merge.auto_merge_enabled = true;
            pr.ci.state = CiState::Failure;
            pr.ci.failing = vec!["unit".into()];
            pr.ci.total_contexts = Some(3);
            pr
        });
        let badge = format_status(&item);
        assert_eq!(badge.text, "CI 1/3 failed");
        assert_eq!(badge.tone, StatusTone::Danger);
    }

    #[test]
    fn auto_merge_turn_wait_clean() {
        let mut item = base_item(ItemKind::PullRequest);
        item.reasons = vec!["authored".into()];
        item.pr = Some({
            let mut pr = default_pr();
            pr.merge.auto_merge_enabled = true;
            pr.merge.readiness = MergeReadiness::Clean;
            pr.ci.state = CiState::Success;
            pr.ci.total_contexts = Some(4);
            pr
        });
        let a = evaluate_assessment(&item, Some("alice"));
        assert_eq!(a.turn.rule_ids[0], "PR_AUTO_MERGE");
        assert_eq!(a.turn.action, "wait_for_auto_merge");
        assert_eq!(a.turn.owner, TurnOwner::None);
    }

    #[test]
    fn auto_merge_turn_wait_ci_pending() {
        let mut item = base_item(ItemKind::PullRequest);
        item.reasons = vec!["authored".into()];
        item.pr = Some({
            let mut pr = pr_with_ci(CiState::Pending, 1, 3, &["build"]);
            pr.merge.auto_merge_enabled = true;
            pr.merge.readiness = MergeReadiness::Clean;
            pr
        });
        let a = evaluate_assessment(&item, Some("alice"));
        assert_eq!(a.turn.rule_ids[0], "PR_AUTO_MERGE");
        assert_eq!(a.turn.action, "wait_for_auto_merge");
        assert_eq!(a.turn.owner, TurnOwner::None);
    }

    #[test]
    fn is_created_only_issue_cases() {
        let mut issue = base_item(ItemKind::Issue);
        issue.reasons = vec!["created".into()];
        assert!(is_created_only_issue(&issue));

        issue.reasons = vec!["created".into(), "commented".into()];
        assert!(!is_created_only_issue(&issue));

        issue.reasons = vec!["created".into(), "assigned".into()];
        assert!(!is_created_only_issue(&issue));

        issue.reasons = vec!["mentioned".into()];
        assert!(!is_created_only_issue(&issue));

        let mut pr = base_item(ItemKind::PullRequest);
        pr.reasons = vec!["created".into()];
        assert!(!is_created_only_issue(&pr));

        pr.reasons = vec!["authored".into()];
        assert!(!is_created_only_issue(&pr));
    }

    #[test]
    fn is_within_days_cases() {
        let now = Utc::now();
        let mut item = base_item(ItemKind::Issue);
        item.updated_at = now - chrono::Duration::days(5);
        assert!(is_within_days(&item, 7, now));

        item.updated_at = now - chrono::Duration::days(10);
        assert!(!is_within_days(&item, 7, now));

        let days = 7_i64;
        let cutoff = now - chrono::Duration::days(days);
        item.updated_at = cutoff;
        assert!(is_within_days(&item, 7, now));
    }

    #[test]
    fn auto_merge_turn_failing_ci_still_fix() {
        let mut item = base_item(ItemKind::PullRequest);
        item.reasons = vec!["authored".into()];
        item.pr = Some({
            let mut pr = default_pr();
            pr.merge.auto_merge_enabled = true;
            pr.ci.state = CiState::Failure;
            pr.ci.failing = vec!["unit".into()];
            pr
        });
        let a = evaluate_assessment(&item, Some("alice"));
        assert_eq!(a.turn.rule_ids[0], "PR_MY_FIX_CI");
        assert_eq!(a.turn.action, "fix_failing_ci");
        assert_eq!(a.turn.owner, TurnOwner::Me);
    }
}
