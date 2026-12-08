//! The user's open Jira Cloud tickets and their recent comments (REST v3).

use crate::model::{AuthorKind, Comment, Date, RelatedTicket, StatusCategory, Ticket};
use crate::net::{self, FetchError};
use base64::Engine;
use serde_json::{Value, json};
use std::collections::HashMap;
use std::sync::Mutex;

const JQL: &str = "assignee = currentUser() AND statusCategory != Done ORDER BY updated DESC";
const FIELDS: [&str; 6] = ["summary", "status", "priority", "updated", "comment", "issuelinks"];
const LINKED_FIELDS: [&str; 5] = ["summary", "status", "priority", "updated", "issuelinks"];
pub const MAX_RESULTS: usize = 50;
const RECENT_COMMENT_LIMIT: usize = 10;

#[derive(Clone, PartialEq, Debug)]
pub struct Credentials {
    pub site: String,
    pub email: String,
    pub token: String,
}

pub struct JiraResult {
    pub my_account_id: String,
    pub tickets: Vec<Ticket>,
}

pub struct JiraSource {
    pub credentials: Credentials,
    account_id: Mutex<Option<String>>,
    /// Newest comments of tickets whose search result was truncated, by key, with the
    /// `updated` stamp they were fetched at.
    newest_comments: Mutex<HashMap<String, (String, Vec<Comment>)>>,
}

impl JiraSource {
    pub fn new(credentials: Credentials) -> Self {
        JiraSource { credentials, account_id: Mutex::new(None), newest_comments: Mutex::new(HashMap::new()) }
    }

    fn send(&self, method: &str, path: &str, body: Option<Value>) -> Result<Value, FetchError> {
        let c = &self.credentials;
        let login = base64::engine::general_purpose::STANDARD.encode(format!("{}:{}", c.email, c.token));
        let auth = format!("Basic {login}");
        let mut headers = vec![("Authorization", auth.as_str()), ("Accept", "application/json")];
        if body.is_some() {
            headers.push(("Content-Type", "application/json"));
        }
        let body_text = body.map(|b| b.to_string());
        let (status, text) = net::send(method, &format!("{}{}", c.site, path), &headers, body_text.as_deref())?;
        match status {
            200..=299 => serde_json::from_str(&text).map_err(|e| FetchError::Decoding(e.to_string())),
            401 | 403 => Err(FetchError::Unauthorized("Jira credentials")),
            code => Err(FetchError::Http(code)),
        }
    }

    fn my_account_id(&self) -> Result<String, FetchError> {
        if let Some(id) = self.account_id.lock().unwrap().clone() {
            return Ok(id);
        }
        let me = self.send("GET", "/rest/api/3/myself", None)?;
        let id = me["accountId"].as_str().ok_or(FetchError::Decoding("no accountId".into()))?.to_string();
        *self.account_id.lock().unwrap() = Some(id.clone());
        Ok(id)
    }

    fn search(&self, jql: &str, fields: &[&str], max: usize) -> Result<Vec<Value>, FetchError> {
        let answer =
            self.send("POST", "/rest/api/3/search/jql", Some(json!({ "jql": jql, "fields": fields, "maxResults": max })))?;
        Ok(answer["issues"].as_array().cloned().unwrap_or_default())
    }

    pub fn fetch(&self) -> Result<JiraResult, FetchError> {
        let me = self.my_account_id()?;
        let issues = self.search(JQL, &FIELDS, MAX_RESULTS)?;
        let mut tickets = Vec::new();
        for issue in &issues {
            let mut ticket = self.ticket(issue)?;
            if comments_truncated(issue) {
                if let Some(comments) = self.comments_of(issue) {
                    ticket.last_comment_at = comments.first().map(|c| c.created_at);
                    ticket.recent_comments = comments;
                }
            }
            tickets.push(ticket);
        }
        let keys: Vec<String> = tickets.iter().map(|t| t.key.clone()).collect();
        self.newest_comments.lock().unwrap().retain(|k, _| keys.contains(k));
        Ok(JiraResult { my_account_id: me, tickets })
    }

    /// The tickets with these keys (those of PRs that are not mine), in one bulk fetch.
    pub fn fetch_tickets(&self, keys: &[String]) -> Result<Vec<Ticket>, FetchError> {
        let keys: Vec<&String> = keys.iter().take(MAX_RESULTS).collect();
        if keys.is_empty() {
            return Ok(vec![]);
        }
        let answer = self.send(
            "POST",
            "/rest/api/3/issue/bulkfetch",
            Some(json!({ "issueIdsOrKeys": keys, "fields": LINKED_FIELDS })),
        )?;
        answer["issues"].as_array().map(|a| a.iter().map(|i| self.ticket(i)).collect()).unwrap_or(Ok(vec![]))
    }

    /// The tickets I created that are in one of these statuses.
    pub fn fetch_created(&self, statuses: &[String]) -> Result<Vec<Ticket>, FetchError> {
        if statuses.is_empty() {
            return Ok(vec![]);
        }
        let quoted: Vec<String> = statuses.iter().map(|s| jql_string(s)).collect();
        let jql = format!("reporter = currentUser() AND status in ({}) ORDER BY updated DESC", quoted.join(", "));
        self.search(&jql, &LINKED_FIELDS, MAX_RESULTS)?.iter().map(|i| self.ticket(i)).collect()
    }

    fn comments_of(&self, issue: &Value) -> Option<Vec<Comment>> {
        let key = issue["key"].as_str()?;
        let updated = issue["fields"]["updated"].as_str().unwrap_or_default().to_string();
        if let Some((stamp, comments)) = self.newest_comments.lock().unwrap().get(key) {
            if *stamp == updated {
                return Some(comments.clone());
            }
        }
        let path = format!("/rest/api/3/issue/{}/comment?orderBy=-created&maxResults={RECENT_COMMENT_LIMIT}", net::encode(key));
        let page = self.send("GET", &path, None).ok()?;
        let comments = newest_first(page["comments"].as_array()?).ok()?;
        self.newest_comments.lock().unwrap().insert(key.to_string(), (updated, comments.clone()));
        Some(comments)
    }

    fn ticket(&self, issue: &Value) -> Result<Ticket, FetchError> {
        let key = issue["key"].as_str().ok_or(FetchError::Decoding("issue without key".into()))?.to_string();
        let f = &issue["fields"];
        let nodes = f["comment"]["comments"].as_array().cloned().unwrap_or_default();
        let recent = newest_first(&nodes)?;
        Ok(Ticket {
            url: format!("{}/browse/{}", self.credentials.site, key),
            summary: f["summary"].as_str().unwrap_or_default().to_string(),
            status: f["status"]["name"].as_str().unwrap_or_default().to_string(),
            status_category: category(f["status"]["statusCategory"]["key"].as_str().unwrap_or("")),
            priority: f["priority"]["name"].as_str().map(String::from),
            updated_at: parse_date(f["updated"].as_str().unwrap_or_default())?,
            comment_count: f["comment"]["total"].as_i64().unwrap_or(nodes.len() as i64),
            last_comment_at: recent.first().map(|c| c.created_at),
            recent_comments: recent,
            related: f["issuelinks"].as_array().map(|links| links.iter().filter_map(related).collect()).unwrap_or_default(),
            key,
        })
    }
}

fn comments_truncated(issue: &Value) -> bool {
    let c = &issue["fields"]["comment"];
    match (c["total"].as_u64(), c["comments"].as_array()) {
        (Some(total), Some(list)) => total as usize > list.len(),
        _ => false,
    }
}

fn related(link: &Value) -> Option<RelatedTicket> {
    let (other, relation) = if link["outwardIssue"].is_object() {
        (&link["outwardIssue"], link["type"]["outward"].as_str())
    } else {
        (&link["inwardIssue"], link["type"]["inward"].as_str())
    };
    let key = other["key"].as_str()?;
    let status = &other["fields"]["status"];
    Some(RelatedTicket {
        key: key.to_string(),
        summary: other["fields"]["summary"].as_str().unwrap_or_default().to_string(),
        status: status["name"].as_str().unwrap_or_default().to_string(),
        status_category: status["statusCategory"]["key"].as_str().map(category).unwrap_or(StatusCategory::Todo),
        relation: relation.or(link["type"]["name"].as_str()).unwrap_or_default().to_string(),
    })
}

fn category(key: &str) -> StatusCategory {
    match key {
        "new" => StatusCategory::Todo,
        "done" => StatusCategory::Done,
        _ => StatusCategory::InProgress,
    }
}

fn newest_first(nodes: &[Value]) -> Result<Vec<Comment>, FetchError> {
    let mut all = Vec::new();
    for node in nodes {
        let author = &node["author"];
        all.push(Comment {
            id: node["id"].as_str().unwrap_or_default().to_string(),
            author: author["accountId"].as_str().unwrap_or_default().to_string(),
            author_name: author["displayName"].as_str().map(String::from),
            author_kind: if author["accountType"] == "atlassian" { AuthorKind::Human } else { AuthorKind::Bot },
            created_at: parse_date(node["created"].as_str().unwrap_or_default())?,
        });
    }
    all.sort_by(|a, b| b.created_at.cmp(&a.created_at));
    all.truncate(RECENT_COMMENT_LIMIT);
    Ok(all)
}

/// Orders tickets like the board's columns: by the position of their status in `order` (any
/// case), then statuses not in it by category (To Do, In Progress, Done); the most recently
/// updated first within a status.
pub fn sort_by_columns(tickets: &mut [Ticket], order: &[String]) {
    let rank = |t: &Ticket| match order.iter().position(|s| s.trim().eq_ignore_ascii_case(t.status.trim())) {
        Some(i) => (i, 0u8),
        None => (
            order.len(),
            match t.status_category {
                StatusCategory::Todo => 0,
                StatusCategory::InProgress => 1,
                StatusCategory::Done => 2,
            },
        ),
    };
    tickets.sort_by(|a, b| rank(a).cmp(&rank(b)).then(b.updated_at.cmp(&a.updated_at)));
}

/// Jira dates: `2026-11-19T10:15:30.123+0100`; also a colon offset, `Z`, no fraction.
pub fn parse_date(text: &str) -> Result<Date, FetchError> {
    if let Ok(d) = chrono::DateTime::parse_from_rfc3339(text) {
        return Ok(d.with_timezone(&chrono::Utc));
    }
    for format in ["%Y-%m-%dT%H:%M:%S%.f%z", "%Y-%m-%dT%H:%M:%S%z"] {
        if let Ok(d) = chrono::DateTime::parse_from_str(text, format) {
            return Ok(d.with_timezone(&chrono::Utc));
        }
    }
    Err(FetchError::Decoding(format!("bad date: {text}")))
}

/// `text` as a JQL string literal.
fn jql_string(text: &str) -> String {
    format!("\"{}\"", text.replace('\\', "\\\\").replace('"', "\\\""))
}

#[cfg(test)]
mod tests {
    use crate::model::{StatusCategory, Ticket};

    fn ticket(key: &str, status: &str, category: StatusCategory, updated: &str) -> Ticket {
        Ticket {
            key: key.into(),
            summary: String::new(),
            status: status.into(),
            status_category: category,
            priority: None,
            url: String::new(),
            updated_at: super::parse_date(updated).unwrap(),
            comment_count: 0,
            last_comment_at: None,
            recent_comments: vec![],
            related: vec![],
        }
    }

    #[test]
    fn board_column_order() {
        use StatusCategory::*;
        let mut tickets = vec![
            ticket("A", "READY TO QA", InProgress, "2026-12-08T10:00:00Z"),
            ticket("B", "In Review", InProgress, "2026-12-01T10:00:00Z"),
            ticket("C", "Blocked", InProgress, "2026-12-08T10:00:00Z"),
            ticket("D", "In Progress", InProgress, "2026-12-02T10:00:00Z"),
            ticket("E", "To Do", Todo, "2026-12-01T10:00:00Z"),
            ticket("F", "In Progress", InProgress, "2026-12-05T10:00:00Z"),
            ticket("G", "Backlog", Todo, "2026-12-08T10:00:00Z"),
        ];
        let order: Vec<String> = ["To Do", "In Progress", "In Review", "Ready to QA"].map(String::from).to_vec();
        super::sort_by_columns(&mut tickets, &order);
        let keys: Vec<&str> = tickets.iter().map(|t| t.key.as_str()).collect();
        assert_eq!(keys, ["E", "F", "D", "B", "A", "G", "C"]);
    }
    #[test]
    fn dates() {
        assert!(super::parse_date("2026-11-19T10:15:30.123+0100").is_ok());
        assert!(super::parse_date("2026-11-19T10:15:30+01:00").is_ok());
        assert!(super::parse_date("2026-11-19T10:15:30Z").is_ok());
    }
}
