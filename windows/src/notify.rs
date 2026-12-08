//! Which notifications a new snapshot warrants, and what was already seen (persisted, so a
//! restart does not replay old notifications).

use crate::jira;
use crate::model::{AuthorKind, CheckState, Comment, Date, SessionStatus, Snapshot, SourceState};
use crate::settings::{Settings, Source, Trigger};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};

#[derive(Serialize, Deserialize, Default, Clone, PartialEq, Debug)]
#[serde(rename_all = "camelCase", default)]
pub struct SeenState {
    pub baselined: BTreeSet<Source>,
    pub review_requests: BTreeSet<String>,
    pub comments: BTreeSet<String>,
    /// `<prId>@<headOid>:<state>`.
    pub ci_notified: BTreeSet<String>,
    pub last_checked: BTreeMap<Source, Date>,
    /// `<key>:<status, lower-cased>`.
    pub created_tickets: BTreeSet<String>,
    pub created_ticket_statuses: Option<Vec<String>>,
}

impl SeenState {
    fn path() -> std::path::PathBuf {
        crate::platform::data_dir().join("seen.json")
    }

    pub fn load() -> SeenState {
        std::fs::read(Self::path()).ok().and_then(|d| serde_json::from_slice(&d).ok()).unwrap_or_default()
    }

    pub fn save(&self) {
        if let Ok(data) = serde_json::to_vec(self) {
            let tmp = Self::path().with_extension("json.tmp");
            if std::fs::write(&tmp, data).is_ok() {
                let _ = std::fs::rename(&tmp, Self::path());
            }
        }
    }
}

/// What a notification says and opens.
#[derive(Clone, Debug)]
pub struct Event {
    pub trigger: Trigger,
    pub title: String,
    pub body: String,
    pub target: Target,
}

#[derive(Clone, Debug)]
pub enum Target {
    Url(String),
    Session,
}

/// Slack for clock skew between GitHub/Jira and this machine, in seconds.
const SLACK: i64 = 600;

fn is_fresh(comment: &Comment, last_checked: Option<&Date>) -> bool {
    last_checked.is_none_or(|t| comment.created_at > *t - chrono::Duration::seconds(SLACK))
}

fn who(comment: &Comment) -> &str {
    comment.author_name.as_deref().unwrap_or(&comment.author)
}

pub fn events(
    old: Option<&Snapshot>,
    new: &Snapshot,
    github_login: Option<&str>,
    jira_account: Option<&str>,
    settings: &Settings,
    seen: &mut SeenState,
) -> Vec<Event> {
    let mut events = Vec::new();
    github(new, github_login, seen, &mut events);
    jira_events(new, jira_account, seen, &mut events);
    claude(old, new, seen, &mut events);
    for (source, status) in [(Source::Github, &new.sources.github), (Source::Jira, &new.sources.jira), (Source::Claude, &new.sources.claude)] {
        if matches!(status.state, SourceState::Disabled | SourceState::Unconfigured) {
            seen.baselined.remove(&source);
        }
    }
    events.retain(|e| settings.trigger_on(e.trigger));
    events
}

fn github(new: &Snapshot, login: Option<&str>, seen: &mut SeenState, events: &mut Vec<Event>) {
    let Some(login) = login else { return };
    if new.sources.github.state != SourceState::Ok {
        return;
    }
    let baseline = !seen.baselined.contains(&Source::Github);
    let last_checked = seen.last_checked.get(&Source::Github).copied();

    let mut request_keys = BTreeSet::new();
    for pr in &new.review_requests {
        let key = format!("{}{}", pr.id, if pr.requested_directly { ":direct" } else { ":team" });
        request_keys.insert(key.clone());
        if seen.review_requests.insert(key) && !baseline {
            events.push(Event {
                trigger: if pr.requested_directly { Trigger::DirectReviewRequest } else { Trigger::TeamReviewRequest },
                title: "Review requested".into(),
                body: format!("{}#{} {}", pr.repo, pr.number, pr.title),
                target: Target::Url(pr.url.clone()),
            });
        }
    }
    let mut comment_keys = BTreeSet::new();
    for pr in &new.my_pull_requests {
        for comment in &pr.recent_comments {
            let key = format!("github:{}", comment.id);
            comment_keys.insert(key.clone());
            if seen.comments.insert(key) && !baseline && comment.author != login && is_fresh(comment, last_checked.as_ref()) {
                events.push(Event {
                    trigger: match comment.author_kind {
                        AuthorKind::Human => Trigger::PrHumanComment,
                        AuthorKind::Copilot => Trigger::PrCopilotComment,
                        AuthorKind::Bot => Trigger::PrBotComment,
                    },
                    title: format!("New comment on #{}", pr.number),
                    body: format!("{}: {}", who(comment), pr.title),
                    target: Target::Url(pr.url.clone()),
                });
            }
        }
        if matches!(pr.checks, CheckState::Success | CheckState::Failure | CheckState::Error) {
            let key = format!("{}@{}:{}", pr.id, pr.head_oid, pr.checks.as_str());
            if seen.ci_notified.insert(key) && !baseline {
                let title = match pr.checks {
                    CheckState::Success => format!("CI passed on #{}", pr.number),
                    CheckState::Failure => format!("CI failed on #{}", pr.number),
                    _ => format!("CI error on #{}", pr.number),
                };
                events.push(Event {
                    trigger: Trigger::CiFinished,
                    title,
                    body: format!("{} {}", pr.repo, pr.title),
                    target: Target::Url(pr.url.clone()),
                });
            }
        }
    }
    seen.review_requests = seen.review_requests.intersection(&request_keys).cloned().collect();
    seen.comments.retain(|k| !k.starts_with("github:") || comment_keys.contains(k));
    let heads: Vec<String> = new.my_pull_requests.iter().map(|p| format!("{}@{}:", p.id, p.head_oid)).collect();
    seen.ci_notified.retain(|k| heads.iter().any(|h| k.starts_with(h)));
    seen.baselined.insert(Source::Github);
    seen.last_checked.insert(Source::Github, new.sources.github.last_success.unwrap_or(new.generated_at));
}

fn jira_events(new: &Snapshot, account: Option<&str>, seen: &mut SeenState, events: &mut Vec<Event>) {
    let Some(account) = account else { return };
    if new.sources.jira.state != SourceState::Ok {
        return;
    }
    let baseline = !seen.baselined.contains(&Source::Jira);
    let last_checked = seen.last_checked.get(&Source::Jira).copied();
    let mut comment_keys = BTreeSet::new();
    for ticket in &new.tickets {
        for comment in &ticket.recent_comments {
            let key = format!("jira:{}", comment.id);
            comment_keys.insert(key.clone());
            if seen.comments.insert(key) && !baseline && comment.author != account && is_fresh(comment, last_checked.as_ref()) {
                events.push(Event {
                    trigger: if comment.author_kind == AuthorKind::Human {
                        Trigger::JiraHumanComment
                    } else {
                        Trigger::JiraAutomationComment
                    },
                    title: format!("New comment on {}", ticket.key),
                    body: format!("{}: {}", who(comment), ticket.summary),
                    target: Target::Url(ticket.url.clone()),
                });
            }
        }
    }
    seen.comments.retain(|k| !k.starts_with("jira:") || comment_keys.contains(k));

    // Tickets I created that reached a watched status.
    if new.created_tickets_error.is_none() {
        let statuses = &new.created_ticket_statuses;
        let quiet = baseline || seen.created_ticket_statuses.as_ref().unwrap_or(&vec![]) != statuses;
        let mut keys = BTreeSet::new();
        for ticket in &new.created_tickets {
            let key = format!("{}:{}", ticket.key, ticket.status.to_lowercase());
            keys.insert(key.clone());
            let fresh = last_checked.is_none_or(|t| ticket.updated_at > t - chrono::Duration::seconds(SLACK));
            if !seen.created_tickets.contains(&key) && !quiet && fresh {
                events.push(Event {
                    trigger: Trigger::JiraCreatedTicketStatus,
                    title: format!("{} is {}", ticket.key, ticket.status),
                    body: ticket.summary.clone(),
                    target: Target::Url(ticket.url.clone()),
                });
            }
        }
        let full_page = new.created_tickets.len() >= jira::MAX_RESULTS;
        seen.created_tickets = if full_page && !quiet { seen.created_tickets.union(&keys).cloned().collect() } else { keys };
        seen.created_ticket_statuses = if statuses.is_empty() { None } else { Some(statuses.clone()) };
    }
    seen.baselined.insert(Source::Jira);
    seen.last_checked.insert(Source::Jira, new.sources.jira.last_success.unwrap_or(new.generated_at));
}

fn claude(old: Option<&Snapshot>, new: &Snapshot, seen: &mut SeenState, events: &mut Vec<Event>) {
    if new.sources.claude.state != SourceState::Ok {
        return;
    }
    seen.baselined.insert(Source::Claude);
    let Some(old) = old.filter(|o| o.sources.claude.state == SourceState::Ok) else { return };
    let before: BTreeMap<i64, SessionStatus> = old.sessions.iter().map(|s| (s.pid, s.status)).collect();
    for session in &new.sessions {
        let Some(previous) = before.get(&session.pid) else { continue };
        match (previous, session.status) {
            (SessionStatus::Waiting, SessionStatus::Waiting) => {}
            (_, SessionStatus::Waiting) => events.push(Event {
                trigger: Trigger::ClaudeWaiting,
                title: "Claude is waiting".into(),
                body: format!("{} — {}", session.display_name(), session.waiting_for.as_deref().unwrap_or("needs your input")),
                target: Target::Session,
            }),
            (SessionStatus::Busy, SessionStatus::Idle) => events.push(Event {
                trigger: Trigger::ClaudeFinished,
                title: "Claude finished".into(),
                body: session.display_name().to_string(),
                target: Target::Session,
            }),
            _ => {}
        }
    }
}
