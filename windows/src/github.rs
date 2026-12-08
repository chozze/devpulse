//! The user's open PRs and review requests, with one GraphQL request.

use crate::model::{AuthorKind, CheckState, Comment, Date, PullRequest, ReviewDecision};
use crate::net::{self, FetchError};
use crate::platform::{self, secrets};
use serde_json::Value;
use std::collections::HashSet;
use std::sync::Mutex;
use std::time::Duration;

pub struct GitHubResult {
    pub viewer_login: String,
    pub mine: Vec<PullRequest>,
    pub review_requests: Vec<PullRequest>,
    pub warnings: Vec<String>,
}

/// The GitHub token: a token saved in Settings, else the `gh` CLI login (Windows first, then
/// WSL). Read once and kept in memory; a 401 forces a new read.
pub struct TokenProvider {
    cached: Mutex<Option<String>>,
}

impl TokenProvider {
    pub fn new() -> Self {
        TokenProvider { cached: Mutex::new(None) }
    }

    pub fn forget(&self) {
        *self.cached.lock().unwrap() = None;
    }

    pub fn token(&self, force_refresh: bool, wsl_distro: &str) -> Result<String, FetchError> {
        if !force_refresh {
            if let Some(token) = self.cached.lock().unwrap().clone() {
                return Ok(token);
            }
        }
        *self.cached.lock().unwrap() = None;
        let token = Self::read(wsl_distro).ok_or(FetchError::NoGitHubToken)?;
        *self.cached.lock().unwrap() = Some(token.clone());
        Ok(token)
    }

    fn read(wsl_distro: &str) -> Option<String> {
        if let Some(token) = secrets::read(secrets::GITHUB) {
            return Some(token);
        }
        if let Some(token) = Self::from_windows_gh() {
            return Some(token);
        }
        Self::from_wsl_gh(wsl_distro)
    }

    fn from_windows_gh() -> Option<String> {
        let gh = platform::find_on_path("gh.exe").or_else(|| {
            let candidate = std::path::PathBuf::from(r"C:\Program Files\GitHub CLI\gh.exe");
            candidate.is_file().then_some(candidate)
        });
        if let Some(gh) = gh {
            let out = platform::run_hidden(&gh.to_string_lossy(), &["auth", "token"], None, Duration::from_secs(8));
            if let Some(out) = out.filter(|o| o.success) {
                let token = String::from_utf8_lossy(&out.stdout).trim().to_string();
                if !token.is_empty() {
                    return Some(token);
                }
            }
        }
        // An older gh keeps the token in its hosts file.
        let appdata = std::env::var_os("APPDATA")?;
        let hosts = std::path::PathBuf::from(appdata).join("GitHub CLI").join("hosts.yml");
        token_from_hosts(&std::fs::read_to_string(hosts).ok()?)
    }

    /// `gh auth token` in WSL, or the token in an older gh's hosts file there.
    fn from_wsl_gh(distro: &str) -> Option<String> {
        const SCRIPT: &str = "t=$(gh auth token 2>/dev/null) || t=$(sed -n 's/^ *oauth_token: *//p' \"$HOME/.config/gh/hosts.yml\" 2>/dev/null | head -n 1)\nprintf 'DEVPULSE-TOKEN %s\\n' \"$t\"\n";
        let mut args: Vec<&str> = Vec::new();
        if !distro.is_empty() {
            args.extend(["-d", distro]);
        }
        args.extend(["-e", "sh", "-l", "-s"]);
        let out = platform::run_hidden("wsl.exe", &args, Some(SCRIPT), Duration::from_secs(20))?;
        let text = String::from_utf8_lossy(&out.stdout);
        text.lines()
            .filter_map(|line| line.trim().strip_prefix("DEVPULSE-TOKEN "))
            .map(|t| t.trim().to_string())
            .find(|t| !t.is_empty())
    }
}

fn token_from_hosts(text: &str) -> Option<String> {
    text.lines()
        .filter_map(|line| line.trim().strip_prefix("oauth_token:"))
        .map(|t| t.trim().trim_matches('"').to_string())
        .find(|t| !t.is_empty())
}

const PR_FIELDS: &str = r#"
    id number title url state headRefName headRefOid updatedAt baseRefName isDraft mergeable
    repository { nameWithOwner rebaseMergeAllowed }
    headRepository { nameWithOwner }
    reviewDecision
    commits(last: 1) { nodes { commit { statusCheckRollup { state } } } }
    latestOpinionatedReviews(first: 50) { nodes { state submittedAt author { login } } }
    reviewRequests(first: 30) { totalCount nodes { requestedReviewer { ... on User { login } } } }
    timelineItems(itemTypes: [REVIEW_REQUESTED_EVENT], last: 30) { nodes { ... on ReviewRequestedEvent { createdAt requestedReviewer { ... on User { login } } } } }
    comments(last: 10) { totalCount nodes { id createdAt author { login __typename ... on User { name } } } }
    reviews(last: 10) { totalCount nodes { id submittedAt createdAt author { login __typename ... on User { name } } } }
"#;

/// Whether `text` is a plain `owner/name`.
pub fn is_repo(text: &str) -> bool {
    let mut parts = text.split('/');
    let ok = |p: Option<&str>| {
        p.is_some_and(|p| !p.is_empty() && p.chars().all(|c| c.is_ascii_alphanumeric() || "-_.".contains(c)))
    };
    ok(parts.next()) && ok(parts.next()) && parts.next().is_none()
}

/// GitHub's search accepts queries of at most 256 characters; longer repository lists are
/// filtered here instead.
const MAX_SEARCH_LENGTH: usize = 250;

/// The search text: `base`, narrowed to the tracked repositories when they fit.
fn terms(base: &str, repos: &[String]) -> String {
    if repos.is_empty() {
        return base.to_string();
    }
    let narrowed = std::iter::once(base.to_string()).chain(repos.iter().map(|r| format!("repo:{r}"))).collect::<Vec<_>>().join(" ");
    if narrowed.len() <= MAX_SEARCH_LENGTH { narrowed } else { base.to_string() }
}

fn query(include_team: bool, repos: &[String]) -> String {
    let search = |alias: &str, base: &str| {
        let terms = terms(base, repos);
        format!("{alias}: search(query: \"{terms}\", type: ISSUE, first: 50) {{ nodes {{ ... on PullRequest {{ {PR_FIELDS} }} }} }}")
    };
    let mut searches = vec![
        search("mine", "is:open is:pr author:@me archived:false"),
        search("direct", "is:open is:pr user-review-requested:@me"),
    ];
    if include_team {
        searches.push(search("team", "is:open is:pr review-requested:@me"));
    }
    format!("query {{ viewer {{ login }} {} }}", searches.join("\n"))
}

/// Posts a GraphQL request; a 401 reads the token again once.
fn graphql(tokens: &TokenProvider, wsl_distro: &str, body: &str) -> Result<String, FetchError> {
    let post = |token: &str| {
        let auth = format!("Bearer {token}");
        net::send(
            "POST",
            "https://api.github.com/graphql",
            &[("Authorization", &auth), ("Content-Type", "application/json")],
            Some(body),
        )
    };
    let mut response = post(&tokens.token(false, wsl_distro)?)?;
    if response.0 == 401 {
        response = post(&tokens.token(true, wsl_distro)?)?;
    }
    let (status, text) = response;
    match status {
        200..=299 => Ok(text),
        401 => Err(FetchError::Unauthorized("GitHub token")),
        code => Err(FetchError::Http(code)),
    }
}

/// My open PRs and review requests; with `tracked` repositories, only theirs.
pub fn fetch(tokens: &TokenProvider, include_team: bool, tracked: &[String], wsl_distro: &str) -> Result<GitHubResult, FetchError> {
    let repos: Vec<String> = tracked.iter().filter(|r| is_repo(r)).cloned().collect();
    let body = serde_json::json!({ "query": query(include_team, &repos) }).to_string();
    let text = graphql(tokens, wsl_distro, &body)?;
    let mut result = map(&text, include_team)?;
    if !repos.is_empty() {
        let wanted: HashSet<String> = repos.iter().map(|r| r.to_ascii_lowercase()).collect();
        result.mine.retain(|pr| wanted.contains(&pr.repo.to_ascii_lowercase()));
        result.review_requests.retain(|pr| wanted.contains(&pr.repo.to_ascii_lowercase()));
    }
    // How far behind its base each branch is: a second request, which may fail on its own.
    let mut prs: Vec<&mut PullRequest> = result.mine.iter_mut().chain(result.review_requests.iter_mut()).collect();
    if let Err(e) = fill_behind_by(tokens, wsl_distro, &mut prs) {
        crate::platform::log(format!("Branch comparison: {}", e.message()));
    }
    Ok(result)
}

/// Sets `behind_by` of each PR: its base branch compared with its head commit, one aliased
/// `compare` per PR in a single GraphQL request.
fn fill_behind_by(tokens: &TokenProvider, wsl_distro: &str, prs: &mut [&mut PullRequest]) -> Result<(), FetchError> {
    let mut fields = Vec::new();
    for (i, pr) in prs.iter().enumerate().take(100) {
        let (Some((owner, name)), true) = (pr.repo.split_once('/'), pr.head_oid.chars().all(|c| c.is_ascii_hexdigit()) && !pr.head_oid.is_empty())
        else { continue };
        fields.push(format!(
            "p{i}: repository(owner: {}, name: {}) {{ pullRequest(number: {}) {{ baseRef {{ compare(headRef: \"{}\") {{ behindBy }} }} }} }}",
            serde_json::json!(owner), serde_json::json!(name), pr.number, pr.head_oid
        ));
    }
    if fields.is_empty() {
        return Ok(());
    }
    let body = serde_json::json!({ "query": format!("query {{ {} }}", fields.join(" ")) }).to_string();
    let text = graphql(tokens, wsl_distro, &body)?;
    let root: Value = serde_json::from_str(&text).map_err(|e| FetchError::Decoding(e.to_string()))?;
    for (i, pr) in prs.iter_mut().enumerate() {
        pr.behind_by = root["data"][format!("p{i}")]["pullRequest"]["baseRef"]["compare"]["behindBy"].as_i64();
    }
    Ok(())
}

/// What a PR action did, in words for the popup.
pub enum Action {
    /// Rebase the PR's branch on its base (GitHub's "Update branch › Rebase").
    Rebase,
    /// Merge with "Rebase and merge".
    MergeRebase,
}

/// Runs an action on a PR at the head commit the popup showed, so a branch that moved in the
/// meantime is left alone.
pub fn run_action(action: Action, pr_id: &str, head_oid: &str, wsl_distro: &str) -> Result<(), FetchError> {
    let mutation = match action {
        Action::Rebase => "mutation($id: ID!, $oid: GitObjectID!) { updatePullRequestBranch(input: {pullRequestId: $id, expectedHeadOid: $oid, updateMethod: REBASE}) { pullRequest { id } } }",
        Action::MergeRebase => "mutation($id: ID!, $oid: GitObjectID!) { mergePullRequest(input: {pullRequestId: $id, expectedHeadOid: $oid, mergeMethod: REBASE}) { pullRequest { id } } }",
    };
    let body = serde_json::json!({ "query": mutation, "variables": { "id": pr_id, "oid": head_oid } }).to_string();
    let text = graphql(&TokenProvider::new(), wsl_distro, &body)?;
    let root: Value = serde_json::from_str(&text).map_err(|e| FetchError::Decoding(e.to_string()))?;
    let messages: Vec<String> = root["errors"]
        .as_array()
        .map(|e| e.iter().filter_map(|e| e["message"].as_str().map(String::from)).collect())
        .unwrap_or_default();
    if messages.is_empty() { Ok(()) } else { Err(FetchError::GraphQL(messages)) }
}

/// A repository the user can pick in Settings.
#[derive(serde::Serialize, Clone, Debug)]
#[serde(rename_all = "camelCase")]
pub struct RepoInfo {
    pub name: String,
    pub private: bool,
    pub archived: bool,
    pub pushed_at: Option<String>,
}

/// The repositories I own, collaborate on or can see through my organisations, and those I
/// contributed to: most recently pushed first, at most 500.
pub fn list_repos(tokens: &TokenProvider, wsl_distro: &str) -> Result<Vec<RepoInfo>, FetchError> {
    const FIELDS: &str = "nameWithOwner isPrivate isArchived pushedAt";
    let mut repos: Vec<RepoInfo> = Vec::new();
    let mut seen: HashSet<String> = HashSet::new();
    let mut add = |node: &Value, repos: &mut Vec<RepoInfo>| {
        let Some(name) = node["nameWithOwner"].as_str() else { return };
        if seen.insert(name.to_ascii_lowercase()) {
            repos.push(RepoInfo {
                name: name.to_string(),
                private: node["isPrivate"].as_bool().unwrap_or(false),
                archived: node["isArchived"].as_bool().unwrap_or(false),
                pushed_at: node["pushedAt"].as_str().map(String::from),
            });
        }
    };
    let mut cursor: Option<String> = None;
    for page in 0..5 {
        let after = cursor.as_ref().map(|c| format!(", after: {}", serde_json::json!(c))).unwrap_or_default();
        let contributed = if page == 0 {
            format!("repositoriesContributedTo(first: 100, includeUserRepositories: true, contributionTypes: [COMMIT, PULL_REQUEST, PULL_REQUEST_REVIEW]) {{ nodes {{ {FIELDS} }} }}")
        } else {
            String::new()
        };
        let q = format!(
            "query {{ viewer {{ repositories(first: 100{after}, affiliations: [OWNER, COLLABORATOR, ORGANIZATION_MEMBER], orderBy: {{field: PUSHED_AT, direction: DESC}}) {{ pageInfo {{ hasNextPage endCursor }} nodes {{ {FIELDS} }} }} {contributed} }} }}"
        );
        let text = graphql(tokens, wsl_distro, &serde_json::json!({ "query": q }).to_string())?;
        let root: Value = serde_json::from_str(&text).map_err(|e| FetchError::Decoding(e.to_string()))?;
        let viewer = &root["data"]["viewer"];
        if !viewer.is_object() {
            let messages = root["errors"]
                .as_array()
                .map(|e| e.iter().filter_map(|e| e["message"].as_str().map(String::from)).collect())
                .unwrap_or_default();
            return Err(FetchError::GraphQL(messages));
        }
        for node in viewer["repositoriesContributedTo"]["nodes"].as_array().into_iter().flatten() {
            add(node, &mut repos);
        }
        let list = &viewer["repositories"];
        for node in list["nodes"].as_array().into_iter().flatten() {
            add(node, &mut repos);
        }
        if list["pageInfo"]["hasNextPage"].as_bool() != Some(true) {
            break;
        }
        cursor = list["pageInfo"]["endCursor"].as_str().map(String::from);
    }
    repos.sort_by(|a, b| b.pushed_at.cmp(&a.pushed_at));
    Ok(repos)
}

fn map(text: &str, include_team: bool) -> Result<GitHubResult, FetchError> {
    let root: Value = serde_json::from_str(text).map_err(|e| FetchError::Decoding(e.to_string()))?;
    let messages: Vec<String> = root["errors"]
        .as_array()
        .map(|errors| errors.iter().filter_map(|e| e["message"].as_str().map(String::from)).collect())
        .unwrap_or_default();
    let data = &root["data"];
    if !data.is_object() {
        return Err(if messages.is_empty() { FetchError::Decoding("no data".into()) } else { FetchError::GraphQL(messages) });
    }
    let viewer_login = data["viewer"]["login"].as_str().ok_or(FetchError::Decoding("no viewer".into()))?.to_string();
    let prs = |alias: &str, direct: bool| -> Result<Vec<PullRequest>, FetchError> {
        let mut out = Vec::new();
        if let Some(nodes) = data[alias]["nodes"].as_array() {
            for node in nodes {
                if let Some(pr) = pull_request(node, direct)? {
                    out.push(pr);
                }
            }
        }
        Ok(out)
    };
    let mine = prs("mine", true)?;
    let mut requests = prs("direct", true)?;
    if include_team {
        let known: HashSet<String> = requests.iter().map(|p| p.id.clone()).collect();
        requests.extend(prs("team", false)?.into_iter().filter(|p| !known.contains(&p.id)));
    }
    Ok(GitHubResult { viewer_login, mine, review_requests: requests, warnings: messages })
}

fn parse_date(text: &str) -> Result<Date, FetchError> {
    chrono::DateTime::parse_from_rfc3339(text)
        .map(|d| d.with_timezone(&chrono::Utc))
        .map_err(|_| FetchError::Decoding(format!("bad date: {text}")))
}

fn comment(node: &Value) -> Result<Comment, FetchError> {
    let id = node["id"].as_str().unwrap_or_default().to_string();
    let stamp = node["submittedAt"].as_str().or(node["createdAt"].as_str()).ok_or(FetchError::Decoding("comment without date".into()))?;
    let author = &node["author"];
    let login = author["login"].as_str().unwrap_or("ghost").to_string();
    let typename = author["__typename"].as_str().unwrap_or("");
    let kind = if typename != "User" && login.to_lowercase().contains("copilot") {
        AuthorKind::Copilot
    } else if typename == "Bot" {
        AuthorKind::Bot
    } else {
        AuthorKind::Human
    };
    Ok(Comment {
        id,
        author: login,
        author_name: author["name"].as_str().filter(|n| !n.is_empty()).map(String::from),
        author_kind: kind,
        created_at: parse_date(stamp)?,
    })
}

fn pull_request(node: &Value, requested_directly: bool) -> Result<Option<PullRequest>, FetchError> {
    let (Some(id), Some(number)) = (node["id"].as_str(), node["number"].as_i64()) else { return Ok(None) };
    // GitHub's search index lags behind: a PR merged or closed a moment ago is still found by
    // `is:open`, but its own fields are current.
    if node["state"].as_str().is_some_and(|state| state != "OPEN") {
        return Ok(None);
    }
    let s = |key: &str| node[key].as_str().unwrap_or_default().to_string();
    let checks = node["commits"]["nodes"]
        .as_array()
        .and_then(|n| n.last())
        .and_then(|c| c["commit"]["statusCheckRollup"]["state"].as_str())
        .map(CheckState::from_github)
        .unwrap_or_default();
    let mut recent = Vec::new();
    for list in ["comments", "reviews"] {
        if let Some(nodes) = node[list]["nodes"].as_array() {
            for c in nodes {
                recent.push(comment(c)?);
            }
        }
    }
    recent.sort_by(|a, b| b.created_at.cmp(&a.created_at));
    let decision = match node["reviewDecision"].as_str() {
        Some("APPROVED") => ReviewDecision::Approved,
        Some("CHANGES_REQUESTED") => ReviewDecision::ChangesRequested,
        Some("REVIEW_REQUIRED") => ReviewDecision::ReviewRequired,
        _ => ReviewDecision::None,
    };
    let approvals = node["latestOpinionatedReviews"]["nodes"]
        .as_array()
        .map(|n| n.iter().filter(|r| r["state"] == "APPROVED").count() as i64)
        .unwrap_or(0);
    let changes = changes_requested_state(node);
    let title = s("title");
    let head_branch = s("headRefName");
    Ok(Some(PullRequest {
        id: id.to_string(),
        repo: node["repository"]["nameWithOwner"].as_str().unwrap_or_default().to_string(),
        head_repo: node["headRepository"]["nameWithOwner"].as_str().map(String::from),
        number,
        jira_key: crate::jira_key::find_in_any(&[&title, &head_branch], &HashSet::new()),
        title,
        url: s("url"),
        head_branch,
        head_oid: s("headRefOid"),
        checks,
        review_decision: decision,
        approvals,
        pending_reviewers: node["reviewRequests"]["totalCount"].as_i64().unwrap_or(0),
        comment_count: node["comments"]["totalCount"].as_i64().unwrap_or(0)
            + node["reviews"]["totalCount"].as_i64().unwrap_or(0),
        last_comment_at: recent.first().map(|c| c.created_at),
        requested_directly,
        updated_at: parse_date(node["updatedAt"].as_str().unwrap_or_default())?,
        recent_comments: recent,
        base_branch: s("baseRefName"),
        is_draft: node["isDraft"].as_bool().unwrap_or(false),
        mergeable: node["mergeable"].as_str().unwrap_or("UNKNOWN").to_string(),
        behind_by: None,
        rebase_merge_allowed: node["repository"]["rebaseMergeAllowed"].as_bool().unwrap_or(false),
        changes_requested_at: changes.requested_at,
        review_rerequested: changes.rerequested,
        review_rerequested_at: changes.rerequested_at,
    }))
}

/// Where a PR stands after a "changes requested" review.
#[derive(Default, Debug, PartialEq)]
struct ChangesState {
    /// When the newest review that still requests changes was submitted.
    requested_at: Option<Date>,
    /// Whether every reviewer who requested changes has been asked to review again (they are
    /// pending reviewers once more), so the PR waits for a review rather than for its author.
    rerequested: bool,
    /// When the last of those reviewers was asked again.
    rerequested_at: Option<Date>,
}

fn changes_requested_state(node: &Value) -> ChangesState {
    let date = |v: &Value| v.as_str().and_then(|t| parse_date(t).ok());
    // Reviewers whose latest opinion is "changes requested", with when they said so.
    let requesting: Vec<(String, Option<Date>)> = node["latestOpinionatedReviews"]["nodes"]
        .as_array()
        .into_iter()
        .flatten()
        .filter(|r| r["state"] == "CHANGES_REQUESTED")
        .map(|r| (r["author"]["login"].as_str().unwrap_or("").to_lowercase(), date(&r["submittedAt"])))
        .collect();
    if requesting.is_empty() {
        return ChangesState::default();
    }
    let requested_at = requesting.iter().filter_map(|(_, at)| *at).max();
    let pending: HashSet<String> = node["reviewRequests"]["nodes"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|r| r["requestedReviewer"]["login"].as_str().map(|l| l.to_lowercase()))
        .collect();
    let rerequested = requesting.iter().all(|(login, _)| !login.is_empty() && pending.contains(login));
    let rerequested_at = if rerequested {
        node["timelineItems"]["nodes"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(|e| {
                let login = e["requestedReviewer"]["login"].as_str()?.to_lowercase();
                let at = date(&e["createdAt"])?;
                // A request after that reviewer's "changes requested" review.
                let reviewed = requesting.iter().find(|(l, _)| *l == login)?.1;
                reviewed.is_none_or(|r| at > r).then_some(at)
            })
            .max()
    } else {
        None
    };
    ChangesState { requested_at, rerequested, rerequested_at }
}

#[cfg(test)]
mod tests {
    #[test]
    fn rerequested_review() {
        use serde_json::json;
        // A reviewer requested changes, then was asked again.
        let node = json!({
            "latestOpinionatedReviews": { "nodes": [
                { "state": "CHANGES_REQUESTED", "submittedAt": "2026-12-01T13:12:34Z", "author": { "login": "reviewer-a" } },
                { "state": "APPROVED", "submittedAt": "2026-12-02T10:00:00Z", "author": { "login": "reviewer-c" } } ] },
            "reviewRequests": { "nodes": [ { "requestedReviewer": { "login": "reviewer-b" } }, { "requestedReviewer": { "login": "reviewer-a" } } ] },
            "timelineItems": { "nodes": [
                { "createdAt": "2026-12-01T10:29:09Z", "requestedReviewer": { "login": "reviewer-a" } },
                { "createdAt": "2026-12-08T08:16:37Z", "requestedReviewer": { "login": "reviewer-a" } },
                { "createdAt": "2026-12-08T09:00:00Z", "requestedReviewer": { "login": "reviewer-b" } } ] }
        });
        let state = super::changes_requested_state(&node);
        assert!(state.rerequested);
        assert_eq!(state.requested_at.unwrap().to_rfc3339(), "2026-12-01T13:12:34+00:00");
        assert_eq!(state.rerequested_at.unwrap().to_rfc3339(), "2026-12-08T08:16:37+00:00");

        // Not asked again yet.
        let mut waiting = node.clone();
        waiting["reviewRequests"] = json!({ "nodes": [ { "requestedReviewer": { "login": "reviewer-b" } } ] });
        let state = super::changes_requested_state(&waiting);
        assert!(!state.rerequested);
        assert!(state.rerequested_at.is_none());
        assert!(state.requested_at.is_some());

        // No changes requested at all.
        let approved = json!({ "latestOpinionatedReviews": { "nodes": [ { "state": "APPROVED", "author": { "login": "a" } } ] } });
        assert_eq!(super::changes_requested_state(&approved), super::ChangesState::default());
    }

    #[test]
    fn merged_pr_from_a_stale_search_is_left_out() {
        use serde_json::json;
        let node = json!({ "id": "PR_1", "number": 1, "state": "MERGED", "updatedAt": "2026-12-08T10:00:00Z" });
        assert!(super::pull_request(&node, true).unwrap().is_none());
    }

    #[test]
    fn repos() {
        assert!(super::is_repo("jiripisa/devpulse"));
        assert!(!super::is_repo("jiripisa"));
        assert!(!super::is_repo("a/b/c"));
        assert!(!super::is_repo("a b/c"));
        let few = vec!["a/b".to_string()];
        assert_eq!(super::terms("is:pr", &few), "is:pr repo:a/b");
        let many: Vec<String> = (0..20).map(|i| format!("some-org/repository-{i}")).collect();
        assert_eq!(super::terms("is:pr", &many), "is:pr");
    }

    #[test]
    fn hosts_file() {
        let text = "github.com:\n    oauth_token: gho_abc\n    user: me\n";
        assert_eq!(super::token_from_hosts(text).as_deref(), Some("gho_abc"));
    }
}
