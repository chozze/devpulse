//! The shared data model, the same shape as the macOS app's `Snapshot` (camelCase JSON,
//! ISO 8601 dates), so the popup can render it directly.

use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};

pub type Date = DateTime<Utc>;

#[derive(Serialize, Deserialize, Clone, Copy, Debug, PartialEq, Eq, Default)]
#[serde(rename_all = "lowercase")]
pub enum CheckState {
    #[default]
    None,
    Pending,
    Success,
    Failure,
    Error,
}

impl CheckState {
    pub fn from_github(raw: &str) -> Self {
        match raw.to_ascii_lowercase().as_str() {
            "pending" | "expected" => CheckState::Pending,
            "success" => CheckState::Success,
            "failure" => CheckState::Failure,
            "error" => CheckState::Error,
            _ => CheckState::None,
        }
    }

    pub fn as_str(self) -> &'static str {
        match self {
            CheckState::None => "none",
            CheckState::Pending => "pending",
            CheckState::Success => "success",
            CheckState::Failure => "failure",
            CheckState::Error => "error",
        }
    }
}

#[derive(Serialize, Deserialize, Clone, Copy, Debug, PartialEq, Eq, Default)]
#[serde(rename_all = "camelCase")]
pub enum ReviewDecision {
    #[default]
    None,
    ReviewRequired,
    Approved,
    ChangesRequested,
}

#[derive(Serialize, Deserialize, Clone, Copy, Debug, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
pub enum SourceState {
    Ok,
    Fetching,
    Error,
    Disabled,
    Unconfigured,
}

#[derive(Serialize, Deserialize, Clone, Copy, Debug, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub enum StatusCategory {
    Todo,
    InProgress,
    Done,
}

#[derive(Serialize, Deserialize, Clone, Copy, Debug, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
pub enum AuthorKind {
    Human,
    Bot,
    Copilot,
}

#[derive(Serialize, Deserialize, Clone, Copy, Debug, PartialEq, Eq, Default)]
#[serde(rename_all = "lowercase")]
pub enum SessionStatus {
    Busy,
    Waiting,
    Idle,
    #[default]
    Unknown,
}

impl SessionStatus {
    pub fn parse(raw: &str) -> Self {
        match raw {
            "busy" => SessionStatus::Busy,
            "waiting" => SessionStatus::Waiting,
            "idle" => SessionStatus::Idle,
            _ => SessionStatus::Unknown,
        }
    }

    pub fn sort_rank(self) -> u8 {
        match self {
            SessionStatus::Waiting => 0,
            SessionStatus::Busy => 1,
            SessionStatus::Idle => 2,
            SessionStatus::Unknown => 3,
        }
    }
}

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct SourceStatus {
    pub state: SourceState,
    pub last_success: Option<Date>,
    pub message: Option<String>,
}

impl SourceStatus {
    pub fn new(state: SourceState) -> Self {
        SourceStatus { state, last_success: None, message: None }
    }
}

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
pub struct Sources {
    pub github: SourceStatus,
    pub jira: SourceStatus,
    pub claude: SourceStatus,
}

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct Comment {
    pub id: String,
    /// GitHub login (PRs) or Jira accountId (tickets), so the app can recognise its own comments.
    pub author: String,
    pub author_name: Option<String>,
    pub author_kind: AuthorKind,
    pub created_at: Date,
}

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct PullRequest {
    pub id: String,
    pub repo: String,
    pub head_repo: Option<String>,
    pub number: i64,
    pub title: String,
    pub url: String,
    pub head_branch: String,
    pub head_oid: String,
    pub jira_key: Option<String>,
    pub checks: CheckState,
    pub review_decision: ReviewDecision,
    pub approvals: i64,
    pub pending_reviewers: i64,
    pub comment_count: i64,
    pub last_comment_at: Option<Date>,
    pub requested_directly: bool,
    pub updated_at: Date,
    pub recent_comments: Vec<Comment>,
    /// The branch the PR merges into, usually `main`.
    pub base_branch: String,
    pub is_draft: bool,
    /// GitHub's `mergeable`: `MERGEABLE`, `CONFLICTING` or `UNKNOWN` (still computing).
    pub mergeable: String,
    /// How many commits of the base branch the PR's branch lacks; 0 when it is rebased on the
    /// latest base. Nil when unknown.
    pub behind_by: Option<i64>,
    /// Whether the repository allows "Rebase and merge".
    pub rebase_merge_allowed: bool,
    /// When the newest review still requesting changes was submitted.
    pub changes_requested_at: Option<Date>,
    /// Every reviewer who requested changes was asked to review again: the PR waits for them.
    pub review_rerequested: bool,
    /// When the last of them was asked again.
    pub review_rerequested_at: Option<Date>,
}

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct RelatedTicket {
    pub key: String,
    pub summary: String,
    pub status: String,
    pub status_category: StatusCategory,
    pub relation: String,
}

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct Ticket {
    pub key: String,
    pub summary: String,
    pub status: String,
    pub status_category: StatusCategory,
    pub priority: Option<String>,
    pub url: String,
    pub updated_at: Date,
    pub comment_count: i64,
    pub last_comment_at: Option<Date>,
    pub recent_comments: Vec<Comment>,
    pub related: Vec<RelatedTicket>,
}

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct ClaudeSession {
    pub pid: i64,
    pub name: String,
    pub cwd: String,
    /// `cwd` with `~` for the home folder, for display.
    pub display_cwd: String,
    pub status: SessionStatus,
    pub waiting_for: Option<String>,
    pub jira_key: Option<String>,
    pub updated_at: Date,
    /// Where the session runs: `vscode` (the VS Code extension), `cli` (a terminal), or what
    /// Claude Code calls it.
    pub origin: String,
    /// The conversation's title, as Claude Code shows it in VS Code and `claude --resume`
    /// (a `/rename` wins over the generated one).
    pub title: Option<String>,
    pub session_id: String,
    pub started_at: Option<Date>,
}

impl ClaudeSession {
    /// The title when there is one, else the session's name.
    pub fn display_name(&self) -> &str {
        self.title.as_deref().unwrap_or(&self.name)
    }
}

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct Snapshot {
    pub app_version: String,
    pub generated_at: Date,
    #[serde(rename = "jiraBaseURL")]
    pub jira_base_url: Option<String>,
    pub sources: Sources,
    pub my_pull_requests: Vec<PullRequest>,
    pub review_requests: Vec<PullRequest>,
    pub tickets: Vec<Ticket>,
    pub linked_tickets: Vec<Ticket>,
    pub created_tickets: Vec<Ticket>,
    pub created_ticket_statuses: Vec<String>,
    pub created_tickets_error: Option<String>,
    pub sessions: Vec<ClaudeSession>,
}

impl Snapshot {
    pub fn initial(claude_on: bool) -> Self {
        let fetching = SourceStatus::new(SourceState::Fetching);
        Snapshot {
            app_version: env!("CARGO_PKG_VERSION").to_string(),
            generated_at: Utc::now(),
            jira_base_url: None,
            sources: Sources {
                github: fetching.clone(),
                jira: fetching.clone(),
                claude: if claude_on { fetching } else { SourceStatus::new(SourceState::Disabled) },
            },
            my_pull_requests: vec![],
            review_requests: vec![],
            tickets: vec![],
            linked_tickets: vec![],
            created_tickets: vec![],
            created_ticket_statuses: vec![],
            created_tickets_error: None,
            sessions: vec![],
        }
    }

    /// Equality that ignores `generatedAt`.
    pub fn same_content(&self, other: &Snapshot) -> bool {
        let mut a = self.clone();
        a.generated_at = other.generated_at;
        a == *other
    }
}
