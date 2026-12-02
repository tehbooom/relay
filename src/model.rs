use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};

pub const SCHEMA_VERSION: &str = "1.0";

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct Snapshot {
    pub schema_version: String,
    pub collected_at: DateTime<Utc>,
    pub orgs: Vec<OrgSnapshotMeta>,
    pub warnings: Vec<String>,
    pub items: Vec<WorkItem>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct OrgSnapshotMeta {
    pub host: String,
    pub org: String,
    pub viewer_login: Option<String>,
    pub viewer_teams: Vec<String>,
    pub capabilities: Capabilities,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq, Eq)]
pub struct Capabilities {
    pub private_repo_verified: bool,
    pub issue_dependencies: bool,
    pub merge_queue: bool,
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum ItemKind {
    Issue,
    PullRequest,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct WorkItem {
    pub node_id: String,
    pub kind: ItemKind,
    pub host: String,
    pub org: String,
    pub repo: String,
    pub repo_short: String,
    pub is_private: bool,
    pub number: u64,
    pub title: String,
    pub url: String,
    pub author: Option<String>,
    pub created_at: DateTime<Utc>,
    pub updated_at: DateTime<Utc>,
    pub reasons: Vec<String>,
    pub issue: Option<IssueDetails>,
    pub pr: Option<PrDetails>,
    pub assessment: Assessment,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct IssueDetails {
    pub assignees: Vec<String>,
    pub labels: Vec<String>,
    pub recorded_blockers: RecordedBlockers,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct RecordedBlockers {
    pub availability: BlockerAvailability,
    pub items: Vec<BlockingIssue>,
}

impl Default for RecordedBlockers {
    fn default() -> Self {
        Self {
            availability: BlockerAvailability::Unknown,
            items: Vec::new(),
        }
    }
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum BlockerAvailability {
    Available,
    Truncated,
    Unknown,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct BlockingIssue {
    pub repo: String,
    pub number: u64,
    pub title: String,
    pub state: String,
    pub url: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct PrDetails {
    pub is_draft: bool,
    pub assignees: Vec<String>,
    pub labels: Vec<String>,
    pub head_oid: Option<String>,
    pub reviews: PrReviews,
    pub ci: CiSummary,
    pub merge: MergeInfo,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct PrReviews {
    pub decision: ReviewDecision,
    pub pending_users: Vec<String>,
    pub pending_teams: Vec<String>,
    pub pending_for_me_direct: bool,
    pub pending_for_me_teams: Vec<String>,
    pub my_last_review: Option<MyLastReview>,
    pub unresolved_threads_count: Option<u64>,
    pub unresolved_threads_truncated: bool,
}

impl Default for PrReviews {
    fn default() -> Self {
        Self {
            decision: ReviewDecision::Unknown,
            pending_users: Vec::new(),
            pending_teams: Vec::new(),
            pending_for_me_direct: false,
            pending_for_me_teams: Vec::new(),
            my_last_review: None,
            unresolved_threads_count: None,
            unresolved_threads_truncated: false,
        }
    }
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
pub enum ReviewDecision {
    #[serde(rename = "APPROVED")]
    Approved,
    #[serde(rename = "CHANGES_REQUESTED")]
    ChangesRequested,
    #[serde(rename = "REVIEW_REQUIRED")]
    ReviewRequired,
    #[serde(rename = "unknown")]
    Unknown,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct MyLastReview {
    pub state: String,
    pub submitted_at: DateTime<Utc>,
    pub commit_oid: Option<String>,
    pub is_on_head: Option<bool>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct CiSummary {
    pub state: CiState,
    pub passed_count: u64,
    pub failing: Vec<String>,
    pub pending: Vec<String>,
    pub total_contexts: Option<u64>,
    pub contexts_truncated: bool,
}

impl Default for CiSummary {
    fn default() -> Self {
        Self {
            state: CiState::Unknown,
            passed_count: 0,
            failing: Vec::new(),
            pending: Vec::new(),
            total_contexts: None,
            contexts_truncated: false,
        }
    }
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum CiState {
    Success,
    Pending,
    Failure,
    None,
    Unknown,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct MergeInfo {
    pub conflicts: MergeConflicts,
    pub readiness: MergeReadiness,
    pub queue_status: MergeQueueStatus,
    #[serde(default)]
    pub auto_merge_enabled: bool,
}

impl Default for MergeInfo {
    fn default() -> Self {
        Self {
            conflicts: MergeConflicts::Unknown,
            readiness: MergeReadiness::Unknown,
            queue_status: MergeQueueStatus::default(),
            auto_merge_enabled: false,
        }
    }
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum MergeConflicts {
    None,
    Conflicting,
    Unknown,
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum MergeReadiness {
    Clean,
    Blocked,
    Behind,
    Dirty,
    Draft,
    HasHooks,
    Unstable,
    Unknown,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct MergeQueueStatus {
    pub availability: QueueAvailability,
    pub in_queue: Option<bool>,
    pub state: Option<String>,
    pub position: Option<u64>,
    pub estimated_time_to_merge: Option<u64>,
}

impl Default for MergeQueueStatus {
    fn default() -> Self {
        Self {
            availability: QueueAvailability::Unknown,
            in_queue: None,
            state: None,
            position: None,
            estimated_time_to_merge: None,
        }
    }
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum QueueAvailability {
    Available,
    Unknown,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct Assessment {
    pub turn: Turn,
    pub blockers: Vec<Blocker>,
    pub blockers_completeness: BlockersCompleteness,
}

impl Default for Assessment {
    fn default() -> Self {
        Self {
            turn: Turn::default(),
            blockers: Vec::new(),
            blockers_completeness: BlockersCompleteness::Unknown,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct Turn {
    pub owner: TurnOwner,
    pub action: String,
    pub confidence: TurnConfidence,
    pub rule_ids: Vec<String>,
    pub explanation: String,
}

impl Default for Turn {
    fn default() -> Self {
        Self {
            owner: TurnOwner::Unknown,
            action: String::new(),
            confidence: TurnConfidence::Unknown,
            rule_ids: Vec::new(),
            explanation: String::new(),
        }
    }
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum TurnOwner {
    Me,
    Others,
    None,
    Unknown,
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum TurnConfidence {
    High,
    SharedWithTeam,
    Unknown,
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum BlockersCompleteness {
    Complete,
    Partial,
    Unknown,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct Blocker {
    pub code: String,
    pub detail: String,
    pub source: String,
}
