//! Settings, stored as JSON in `%APPDATA%\DevPulse\settings.json`. Secrets live in the
//! Windows Credential Manager, never here.

use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

#[derive(Serialize, Deserialize, Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
#[serde(rename_all = "lowercase")]
pub enum Source {
    Github,
    Jira,
    Claude,
}

#[derive(Serialize, Deserialize, Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
#[serde(rename_all = "camelCase")]
pub enum Trigger {
    DirectReviewRequest,
    TeamReviewRequest,
    PrHumanComment,
    PrCopilotComment,
    PrBotComment,
    CiFinished,
    JiraHumanComment,
    JiraAutomationComment,
    JiraCreatedTicketStatus,
    ClaudeWaiting,
    ClaudeFinished,
}

impl Trigger {
    pub const ALL: [Trigger; 11] = [
        Trigger::DirectReviewRequest,
        Trigger::TeamReviewRequest,
        Trigger::PrHumanComment,
        Trigger::PrCopilotComment,
        Trigger::PrBotComment,
        Trigger::CiFinished,
        Trigger::JiraHumanComment,
        Trigger::JiraAutomationComment,
        Trigger::JiraCreatedTicketStatus,
        Trigger::ClaudeWaiting,
        Trigger::ClaudeFinished,
    ];

    pub fn source(self) -> Source {
        match self {
            Trigger::DirectReviewRequest
            | Trigger::TeamReviewRequest
            | Trigger::PrHumanComment
            | Trigger::PrCopilotComment
            | Trigger::PrBotComment
            | Trigger::CiFinished => Source::Github,
            Trigger::JiraHumanComment | Trigger::JiraAutomationComment | Trigger::JiraCreatedTicketStatus => {
                Source::Jira
            }
            Trigger::ClaudeWaiting | Trigger::ClaudeFinished => Source::Claude,
        }
    }

    pub fn default_enabled(self) -> bool {
        !matches!(self, Trigger::TeamReviewRequest | Trigger::PrBotComment | Trigger::JiraAutomationComment)
    }
}

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
#[serde(rename_all = "camelCase", default)]
pub struct Settings {
    /// Seconds between GitHub and Jira fetches, 60–1800.
    pub refresh_interval: u64,
    pub source_enabled: BTreeMap<Source, bool>,
    pub notifications_enabled: BTreeMap<Source, bool>,
    pub triggers: BTreeMap<Trigger, bool>,
    pub include_team_review_requests: bool,
    /// The repositories (`owner/name`) whose PRs are shown; empty for all of them.
    pub tracked_repos: Vec<String>,
    /// Jira projects (keys like `STORE`) PRs are linked to first.
    pub jira_projects: Vec<String>,
    /// `https://acme.atlassian.net`; empty when not set up.
    pub jira_site: String,
    pub jira_email: String,
    pub shows_created_tickets: bool,
    pub created_ticket_statuses: Vec<String>,
    /// The board's columns, left to right: tickets are listed in this order of their status
    /// (any case); other statuses follow, To Do before In Progress before Done.
    pub jira_status_order: Vec<String>,
    /// The WSL distribution Claude Code runs in; empty for the default one.
    pub wsl_distro: String,
    pub launch_at_login: bool,
    /// Ctrl+Alt+D opens the popup.
    pub hotkey_enabled: bool,
    /// The popup stays open, on top of other windows, until it is closed (× or Esc), instead of
    /// closing when another window is clicked.
    pub keep_open: bool,
}

impl Default for Settings {
    fn default() -> Self {
        let all = |v: bool| [Source::Github, Source::Jira, Source::Claude].into_iter().map(|s| (s, v)).collect();
        Settings {
            refresh_interval: 120,
            source_enabled: all(true),
            notifications_enabled: all(true),
            triggers: Trigger::ALL.into_iter().map(|t| (t, t.default_enabled())).collect(),
            include_team_review_requests: false,
            tracked_repos: vec![],
            jira_projects: vec![],
            jira_site: String::new(),
            jira_email: String::new(),
            shows_created_tickets: true,
            created_ticket_statuses: vec!["In Review".into()],
            jira_status_order: ["To Do", "In Progress", "In Review", "Ready to QA"].map(String::from).to_vec(),
            wsl_distro: String::new(),
            launch_at_login: true,
            hotkey_enabled: true,
            keep_open: false,
        }
    }
}

impl Settings {
    fn path() -> std::path::PathBuf {
        crate::platform::data_dir().join("settings.json")
    }

    pub fn load() -> Settings {
        let settings = std::fs::read(Self::path())
            .ok()
            .and_then(|data| serde_json::from_slice::<Settings>(&data).ok())
            .unwrap_or_default();
        settings.cleaned()
    }

    pub fn save(&self) {
        if let Ok(data) = serde_json::to_vec_pretty(self) {
            let tmp = Self::path().with_extension("json.tmp");
            if std::fs::write(&tmp, data).is_ok() {
                let _ = std::fs::rename(&tmp, Self::path());
            }
        }
    }

    /// Fills in missing map entries and normalises what was typed.
    pub fn cleaned(mut self) -> Settings {
        let defaults = Settings::default();
        for (k, v) in defaults.source_enabled {
            self.source_enabled.entry(k).or_insert(v);
        }
        for (k, v) in defaults.notifications_enabled {
            self.notifications_enabled.entry(k).or_insert(v);
        }
        for (k, v) in defaults.triggers {
            self.triggers.entry(k).or_insert(v);
        }
        self.refresh_interval = self.refresh_interval.clamp(60, 1800);
        self.jira_site = normalize_site(&self.jira_site).unwrap_or_default();
        self.jira_email = self.jira_email.trim().to_string();
        self.wsl_distro = self.wsl_distro.trim().to_string();
        self.jira_projects = clean_list(&self.jira_projects, 10)
            .into_iter()
            .map(|p| p.to_ascii_uppercase())
            .filter(|p| p.chars().next().is_some_and(|c| c.is_ascii_uppercase()))
            .collect();
        self.created_ticket_statuses = clean_list(&self.created_ticket_statuses, 5);
        self.jira_status_order = clean_list(&self.jira_status_order, 20);
        self.tracked_repos = clean_list(&self.tracked_repos, 200)
            .into_iter()
            .filter(|r| crate::github::is_repo(r))
            .collect();
        self
    }

    pub fn enabled(&self, source: Source) -> bool {
        self.source_enabled.get(&source).copied().unwrap_or(true)
    }

    pub fn trigger_on(&self, trigger: Trigger) -> bool {
        self.notifications_enabled.get(&trigger.source()).copied().unwrap_or(true)
            && self.triggers.get(&trigger).copied().unwrap_or(trigger.default_enabled())
    }

    /// The statuses the created-tickets view asks for; empty while it is off.
    pub fn watched_created_statuses(&self) -> Vec<String> {
        if self.shows_created_tickets { self.created_ticket_statuses.clone() } else { vec![] }
    }
}

fn clean_list(items: &[String], max: usize) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    for item in items {
        let item = item.trim();
        if !item.is_empty() && !out.iter().any(|o| o.eq_ignore_ascii_case(item)) {
            out.push(item.to_string());
        }
    }
    out.truncate(max);
    out
}

/// The site as typed, reduced to `https://host[:port]`: `acme.atlassian.net` and a pasted
/// `https://acme.atlassian.net/jira/your-work` both become `https://acme.atlassian.net`.
pub fn normalize_site(text: &str) -> Option<String> {
    let trimmed = text.trim();
    if trimmed.is_empty() {
        return None;
    }
    let rest = match trimmed.find("://") {
        Some(i) => {
            let scheme = trimmed[..i].to_ascii_lowercase();
            if scheme != "https" && scheme != "http" {
                return None;
            }
            &trimmed[i + 3..]
        }
        None => trimmed,
    };
    let authority = rest.split(['/', '?', '#']).next().unwrap_or("");
    let host_port = authority.rsplit('@').next().unwrap_or("");
    if host_port.is_empty() || host_port.contains(' ') {
        return None;
    }
    Some(format!("https://{}", host_port.to_ascii_lowercase()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sites() {
        assert_eq!(normalize_site("acme.atlassian.net").as_deref(), Some("https://acme.atlassian.net"));
        assert_eq!(
            normalize_site("http://Acme.atlassian.net/jira/your-work").as_deref(),
            Some("https://acme.atlassian.net")
        );
        assert_eq!(normalize_site("  "), None);
        assert_eq!(normalize_site("ftp://x"), None);
    }
}
