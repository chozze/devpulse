//! The core thread: fetches GitHub and Jira on a timer, takes Claude Code session reports,
//! combines everything into one `Snapshot` and decides on notifications. A failing source keeps
//! its previous data and only changes its status.

use crate::github::{self, TokenProvider};
use crate::jira::{Credentials, JiraSource};
use crate::model::{ClaudeSession, PullRequest, Snapshot, SourceState, SourceStatus, Ticket};
use crate::net::FetchError;
use crate::notify::{self, Event, SeenState};
use crate::platform::{self, secrets};
use crate::settings::{Settings, Source};
use chrono::Utc;
use std::collections::{HashMap, HashSet};
use std::sync::mpsc::{Receiver, RecvTimeoutError};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

pub enum CoreMsg {
    Refresh,
    Settings(Settings),
    /// Saved tokens changed: read them again.
    SecretsChanged,
    Sessions(Result<Vec<ClaudeSession>, String>),
    /// A PR was merged from the popup: take it off the lists now, and keep it off while
    /// GitHub's search may still return it.
    Merged(String),
}

pub enum CoreEvent {
    Snapshot(Box<Snapshot>),
    Refreshing(bool),
    Notify(Vec<Event>),
}

pub struct Core {
    snapshot: Snapshot,
    settings: Settings,
    seen: SeenState,
    seen_saved: SeenState,
    seen_saved_at: Instant,
    github_login: Option<String>,
    jira_account: Option<String>,
    tokens: TokenProvider,
    /// PRs merged from the popup, by id, with when.
    merged: HashMap<String, Instant>,
    jira: Option<Arc<JiraSource>>,
    last_attempt: Option<Instant>,
    emit: Box<dyn Fn(CoreEvent) + Send>,
}

impl Core {
    pub fn new(settings: Settings, emit: Box<dyn Fn(CoreEvent) + Send>) -> Self {
        let seen = SeenState::load();
        Core {
            snapshot: Snapshot::initial(settings.enabled(Source::Claude)),
            settings,
            seen_saved: seen.clone(),
            seen,
            seen_saved_at: Instant::now(),
            github_login: None,
            jira_account: None,
            tokens: TokenProvider::new(),
            merged: HashMap::new(),
            jira: None,
            last_attempt: None,
            emit,
        }
    }

    pub fn run(mut self, rx: Receiver<CoreMsg>) {
        (self.emit)(CoreEvent::Snapshot(Box::new(self.snapshot.clone())));
        loop {
            let interval = Duration::from_secs(self.settings.refresh_interval);
            let wait = match self.last_attempt {
                None => Duration::ZERO,
                Some(at) => interval.saturating_sub(at.elapsed()),
            };
            match rx.recv_timeout(wait) {
                Ok(CoreMsg::Refresh) => self.refresh(),
                Ok(CoreMsg::Settings(settings)) => {
                    self.settings = settings;
                    self.refresh();
                }
                Ok(CoreMsg::SecretsChanged) => {
                    self.tokens.forget();
                    self.jira = None;
                    self.refresh();
                }
                Ok(CoreMsg::Sessions(report)) => self.apply_sessions(report),
                Ok(CoreMsg::Merged(id)) => {
                    self.merged.insert(id, Instant::now());
                    let mut next = self.snapshot.clone();
                    self.drop_merged(&mut next);
                    self.publish(next);
                }
                Err(RecvTimeoutError::Timeout) => self.refresh(),
                Err(RecvTimeoutError::Disconnected) => break,
            }
        }
    }

    fn credentials(&self) -> Option<Credentials> {
        let s = &self.settings;
        if s.jira_site.is_empty() || s.jira_email.is_empty() {
            return None;
        }
        let token = secrets::read(secrets::JIRA)?;
        Some(Credentials { site: s.jira_site.clone(), email: s.jira_email.clone(), token })
    }

    fn jira_source(&mut self, credentials: Credentials) -> Arc<JiraSource> {
        if let Some(source) = &self.jira {
            if source.credentials == credentials {
                return source.clone();
            }
        }
        let source = Arc::new(JiraSource::new(credentials));
        self.jira = Some(source.clone());
        source
    }

    fn refresh(&mut self) {
        self.last_attempt = Some(Instant::now());
        (self.emit)(CoreEvent::Refreshing(true));
        let moment = Utc::now();
        let github_on = self.settings.enabled(Source::Github);
        let jira_on = self.settings.enabled(Source::Jira);
        let credentials = if jira_on { self.credentials() } else { None };
        let jira = credentials.clone().map(|c| self.jira_source(c));
        let include_team = self.settings.include_team_review_requests;
        let tracked = self.settings.tracked_repos.clone();
        let distro = self.settings.wsl_distro.clone();

        let tokens = &self.tokens;
        let (github_result, jira_result) = std::thread::scope(|scope| {
            let gh = scope.spawn(|| github_on.then(|| github::fetch(tokens, include_team, &tracked, &distro)));
            let jr = scope.spawn(|| jira.as_ref().map(|j| j.fetch()));
            (gh.join().unwrap_or(None), jr.join().unwrap_or(None))
        });

        let mut next = self.snapshot.clone();

        // GitHub
        if !github_on {
            next.sources.github = SourceStatus { state: SourceState::Disabled, last_success: next.sources.github.last_success, message: None };
            next.my_pull_requests.clear();
            next.review_requests.clear();
        } else if let Some(result) = github_result {
            match result {
                Ok(result) => {
                    self.github_login = Some(result.viewer_login.clone());
                    next.my_pull_requests = result.mine;
                    next.review_requests = result.review_requests;
                    self.drop_merged(&mut next);
                    next.sources.github = SourceStatus {
                        state: SourceState::Ok,
                        last_success: Some(moment),
                        message: (!result.warnings.is_empty()).then(|| result.warnings.join("; ")),
                    };
                }
                Err(error) => {
                    platform::log(format!("GitHub: {}", error.message()));
                    next.sources.github.state = SourceState::Error;
                    next.sources.github.message = Some(error.message());
                }
            }
        }

        // Jira
        let mut jira_ok = false;
        if !jira_on {
            next.sources.jira = SourceStatus { state: SourceState::Disabled, last_success: next.sources.jira.last_success, message: None };
            next.tickets.clear();
            next.linked_tickets.clear();
            next.jira_base_url = None;
        } else if credentials.is_none() {
            next.sources.jira = SourceStatus { state: SourceState::Unconfigured, last_success: next.sources.jira.last_success, message: None };
            next.tickets.clear();
            next.linked_tickets.clear();
            next.jira_base_url = None;
        } else if let Some(result) = jira_result {
            next.jira_base_url = credentials.as_ref().map(|c| c.site.clone());
            match result {
                Ok(result) => {
                    jira_ok = true;
                    self.jira_account = Some(result.my_account_id);
                    next.tickets = result.tickets;
                    next.sources.jira = SourceStatus { state: SourceState::Ok, last_success: Some(moment), message: None };
                }
                Err(error) => {
                    platform::log(format!("Jira: {}", error.message()));
                    next.sources.jira.state = SourceState::Error;
                    next.sources.jira.message = Some(error.message());
                }
            }
        }
        self.link_tickets(&mut next);

        // Tickets of PRs that are not mine, and the ones I created in watched statuses.
        let statuses = self.settings.watched_created_statuses();
        let jira_usable = jira_on && credentials.is_some();
        if let (Some(jira), true) = (jira.as_ref(), jira_ok) {
            let keys = linked_keys(&next);
            let (linked, created) = std::thread::scope(|scope| {
                let l = scope.spawn(|| jira.fetch_tickets(&keys));
                let c = scope.spawn(|| jira.fetch_created(&statuses));
                (l.join().unwrap_or(Ok(vec![])), c.join().unwrap_or(Ok(vec![])))
            });
            next.linked_tickets = linked.unwrap_or_else(|e| {
                platform::log(format!("Linked tickets: {}", e.message()));
                vec![]
            });
            apply_created(&mut next, Some(created), &statuses, jira_usable);
        } else {
            apply_created(&mut next, None, &statuses, jira_usable);
        }

        // Claude Code switch only; sessions come from the watcher.
        if !self.settings.enabled(Source::Claude) {
            next.sources.claude = SourceStatus { state: SourceState::Disabled, last_success: next.sources.claude.last_success, message: None };
            next.sessions.clear();
        } else if next.sources.claude.state == SourceState::Disabled {
            next.sources.claude = SourceStatus::new(SourceState::Fetching);
        }

        // Like the board: To Do, In Progress, In Review, Ready to QA, then the rest.
        let order = &self.settings.jira_status_order;
        crate::jira::sort_by_columns(&mut next.tickets, order);
        crate::jira::sort_by_columns(&mut next.created_tickets, order);

        self.publish(next);
        (self.emit)(CoreEvent::Refreshing(false));
    }

    /// Leaves out the PRs merged from the popup in the last 10 minutes.
    fn drop_merged(&mut self, snapshot: &mut Snapshot) {
        self.merged.retain(|_, at| at.elapsed() < Duration::from_secs(600));
        let merged = &self.merged;
        snapshot.my_pull_requests.retain(|pr| !merged.contains_key(&pr.id));
        snapshot.review_requests.retain(|pr| !merged.contains_key(&pr.id));
    }

    /// Links each PR to a key of a project I have tickets in, or of a configured project.
    fn link_tickets(&self, snapshot: &mut Snapshot) {
        let mut known: HashSet<String> = snapshot.tickets.iter().map(|t| crate::jira_key::project(&t.key).to_string()).collect();
        known.extend(self.settings.jira_projects.iter().cloned());
        if known.is_empty() {
            return;
        }
        let link = |prs: &mut Vec<PullRequest>| {
            for pr in prs.iter_mut() {
                pr.jira_key = crate::jira_key::find_in_any(&[&pr.title, &pr.head_branch], &known);
            }
        };
        link(&mut snapshot.my_pull_requests);
        link(&mut snapshot.review_requests);
    }

    fn apply_sessions(&mut self, report: Result<Vec<ClaudeSession>, String>) {
        if !self.settings.enabled(Source::Claude) {
            return;
        }
        let mut next = self.snapshot.clone();
        match report {
            Ok(sessions) => {
                next.sessions = sessions;
                next.sources.claude = SourceStatus { state: SourceState::Ok, last_success: Some(Utc::now()), message: None };
            }
            Err(message) => {
                next.sources.claude.state = SourceState::Error;
                next.sources.claude.message = Some(message);
            }
        }
        // A session report alone, with nothing else changed, only moves `lastSuccess`; keep it quiet.
        let mut probe = next.clone();
        probe.sources.claude.last_success = self.snapshot.sources.claude.last_success;
        if probe.same_content(&self.snapshot) {
            self.snapshot.sources.claude.last_success = next.sources.claude.last_success;
            return;
        }
        self.publish(next);
    }

    fn publish(&mut self, mut next: Snapshot) {
        if next.same_content(&self.snapshot) {
            return;
        }
        next.generated_at = Utc::now();
        let old = std::mem::replace(&mut self.snapshot, next);
        let events = notify::events(
            Some(&old),
            &self.snapshot,
            self.github_login.as_deref(),
            self.jira_account.as_deref(),
            &self.settings,
            &mut self.seen,
        );
        self.save_seen();
        (self.emit)(CoreEvent::Snapshot(Box::new(self.snapshot.clone())));
        if !events.is_empty() {
            (self.emit)(CoreEvent::Notify(events));
        }
    }

    fn save_seen(&mut self) {
        if self.seen == self.seen_saved {
            return;
        }
        let mut same_times = self.seen.clone();
        same_times.last_checked = self.seen_saved.last_checked.clone();
        if same_times != self.seen_saved || self.seen_saved_at.elapsed() >= Duration::from_secs(600) {
            self.seen.save();
            self.seen_saved = self.seen.clone();
            self.seen_saved_at = Instant::now();
        }
    }
}

/// The Jira keys of my PRs, then of my review requests, that are not among my tickets.
fn linked_keys(snapshot: &Snapshot) -> Vec<String> {
    let mine: HashSet<&str> = snapshot.tickets.iter().map(|t| t.key.as_str()).collect();
    let mut seen = HashSet::new();
    snapshot
        .my_pull_requests
        .iter()
        .chain(snapshot.review_requests.iter())
        .filter_map(|pr| pr.jira_key.clone())
        .filter(|k| !mine.contains(k.as_str()) && seen.insert(k.clone()))
        .take(50)
        .collect()
}

fn apply_created(next: &mut Snapshot, result: Option<Result<Vec<Ticket>, FetchError>>, statuses: &[String], jira_on: bool) {
    let previous = next.created_ticket_statuses.clone();
    let same = previous == statuses;
    next.created_ticket_statuses = if jira_on { statuses.to_vec() } else { vec![] };
    if !jira_on || statuses.is_empty() {
        next.created_tickets.clear();
        next.created_tickets_error = None;
        return;
    }
    match result {
        Some(Ok(tickets)) => {
            next.created_tickets = tickets;
            next.created_tickets_error = None;
        }
        Some(Err(error)) => {
            if !same {
                next.created_tickets.clear();
            }
            next.created_tickets_error = Some(if error == FetchError::Http(400) {
                "Jira refused the search; check the statuses in Settings".into()
            } else {
                error.message()
            });
        }
        None => next.created_ticket_statuses = previous,
    }
}

/// Polls WSL for Claude Code sessions every few seconds and reports changes to the core.
pub fn spawn_claude_watcher(settings: Arc<Mutex<Settings>>, tx: std::sync::mpsc::Sender<CoreMsg>) {
    std::thread::spawn(move || {
        let mut watcher = crate::claude::Watcher::new();
        let mut last: Option<Result<Vec<ClaudeSession>, String>> = None;
        loop {
            let (enabled, distro) = {
                let s = settings.lock().unwrap();
                (s.enabled(Source::Claude), s.wsl_distro.clone())
            };
            if enabled {
                let report = watcher.poll(&distro);
                if last.as_ref() != Some(&report) {
                    if let Err(message) = &report {
                        platform::log(format!("Claude sessions: {message}"));
                    }
                    last = Some(report.clone());
                    if tx.send(CoreMsg::Sessions(report)).is_err() {
                        break;
                    }
                }
            } else {
                last = None;
            }
            std::thread::sleep(Duration::from_secs(4));
        }
    });
}
