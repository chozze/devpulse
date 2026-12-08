//! Running Claude Code sessions in WSL: `~/.claude/sessions/<pid>.json` of processes that are
//! still alive, read through `wsl.exe` every few seconds.

use crate::model::{ClaudeSession, SessionStatus};
use crate::platform;
use serde::Deserialize;
use std::collections::HashMap;
use std::time::{Duration, Instant};

const SCRIPT: &str = r#"printf 'HOME\t%s\n' "$HOME"
for f in "$HOME"/.claude/sessions/*.json; do
  [ -f "$f" ] || continue
  p=${f##*/}; p=${p%.json}
  case "$p" in ''|*[!0-9]*) continue;; esac
  e=$(readlink "/proc/$p/exe" 2>/dev/null) || continue
  printf 'S\t%s\t%s\t' "$p" "$e"
  tr -d '\n\r' < "$f"
  printf '\n'
done
"#;

/// The newest title of each listed session: a `/rename` (`customTitle`) wins over Claude
/// Code's generated one (`aiTitle`). Reads `~/.claude/projects/*/<id>.jsonl`.
const TITLE_SCRIPT: &str = r#"for id in "$@"; do
  f=$(ls "$HOME"/.claude/projects/*/"$id".jsonl 2>/dev/null | head -n 1)
  [ -n "$f" ] || continue
  t=$(grep -o '"customTitle":"[^"]*"' "$f" | tail -n 1)
  [ -n "$t" ] || t=$(grep -o '"aiTitle":"[^"]*"' "$f" | tail -n 1)
  printf 'T\t%s\t%s\n' "$id" "$t"
done
"#;

/// How long a session's title is trusted before it is read again.
const TITLE_MAX_AGE: Duration = Duration::from_secs(60);

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct File {
    pid: i64,
    session_id: Option<String>,
    entrypoint: Option<String>,
    started_at: Option<f64>,
    name: Option<String>,
    cwd: Option<String>,
    status: Option<String>,
    waiting_for: Option<String>,
    kind: Option<String>,
    updated_at: Option<f64>,
    status_updated_at: Option<f64>,
}

/// Whether the kernel's executable path is Claude Code: `.../claude`, or a version file under
/// `.../claude/versions/`.
fn is_claude_executable(path: &str) -> bool {
    let path = path.strip_suffix(" (deleted)").unwrap_or(path);
    let parts: Vec<&str> = path.split('/').filter(|p| !p.is_empty()).collect();
    match parts.as_slice() {
        [.., last] if *last == "claude" => true,
        [.., a, b, _] => *a == "claude" && *b == "versions",
        _ => false,
    }
}

/// The distribution's state from `wsl.exe -l -v`: (name, running). `wanted` empty means the
/// default distribution.
fn distro_state(wanted: &str) -> Option<(String, bool)> {
    let out = platform::run_hidden("wsl.exe", &["-l", "-v"], None, Duration::from_secs(10))?;
    let units: Vec<u16> = out.stdout.chunks_exact(2).map(|c| u16::from_le_bytes([c[0], c[1]])).collect();
    let text = String::from_utf16_lossy(&units).replace('\0', "");
    for line in text.lines().skip(1) {
        let is_default = line.trim_start().starts_with('*');
        let cols: Vec<&str> = line.trim_start().trim_start_matches('*').split_whitespace().collect();
        if cols.len() < 2 {
            continue;
        }
        let matches = if wanted.is_empty() { is_default } else { cols[0].eq_ignore_ascii_case(wanted) };
        if matches {
            return Some((cols[0].to_string(), cols[1].eq_ignore_ascii_case("Running")));
        }
    }
    None
}

pub struct Watcher {
    /// Last good parse of each session file, kept when a file is caught half-written.
    previous: HashMap<i64, ClaudeSession>,
    /// Titles by session id, with when they were read.
    titles: HashMap<String, (Option<String>, Instant)>,
}

/// A session id as Claude Code writes it (a UUID), safe to hand to the shell.
fn is_session_id(id: &str) -> bool {
    !id.is_empty() && id.len() <= 64 && id.chars().all(|c| c.is_ascii_hexdigit() || c == '-')
}

/// `"aiTitle":"Code review"` → `Code review`.
fn parse_title(field: &str) -> Option<String> {
    let value = field.split_once(':')?.1;
    serde_json::from_str::<String>(value).ok().map(|t| t.trim().to_string()).filter(|t| !t.is_empty())
}

impl Watcher {
    pub fn new() -> Self {
        Watcher { previous: HashMap::new(), titles: HashMap::new() }
    }

    /// Reads the titles of sessions that have none yet or an old one, in one `wsl.exe` run.
    fn refresh_titles(&mut self, distro: &str, ids: &[String]) {
        let stale: Vec<&String> = ids
            .iter()
            .filter(|id| is_session_id(id))
            .filter(|id| self.titles.get(*id).is_none_or(|(_, at)| at.elapsed() > TITLE_MAX_AGE))
            .collect();
        if stale.is_empty() {
            return;
        }
        let mut args: Vec<&str> = vec!["-d", distro, "-e", "sh", "-s", "--"];
        args.extend(stale.iter().map(|s| s.as_str()));
        let Some(out) = platform::run_hidden("wsl.exe", &args, Some(TITLE_SCRIPT), Duration::from_secs(15)) else { return };
        let mut found: HashMap<String, Option<String>> = HashMap::new();
        for line in String::from_utf8_lossy(&out.stdout).lines() {
            let mut parts = line.splitn(3, '\t');
            if let (Some("T"), Some(id), Some(field)) = (parts.next(), parts.next(), parts.next()) {
                found.insert(id.to_string(), parse_title(field));
            }
        }
        let now = Instant::now();
        for id in stale {
            let title = found.remove(id).flatten();
            self.titles.insert(id.clone(), (title, now));
        }
    }

    /// The live interactive sessions, waiting first, then busy, idle, unknown; by name within a status.
    pub fn poll(&mut self, distro: &str) -> Result<Vec<ClaudeSession>, String> {
        let Some((name, running)) = distro_state(distro) else {
            return Err(if distro.is_empty() {
                "WSL not found".to_string()
            } else {
                format!("WSL distribution “{distro}” not found")
            });
        };
        if !running {
            self.previous.clear();
            return Ok(vec![]);
        }
        let out = platform::run_hidden("wsl.exe", &["-d", &name, "-e", "sh", "-s"], Some(SCRIPT), Duration::from_secs(15))
            .ok_or_else(|| "WSL did not respond".to_string())?;
        let text = String::from_utf8_lossy(&out.stdout);
        let mut home = String::new();
        let mut sessions: HashMap<i64, ClaudeSession> = HashMap::new();
        for line in text.lines() {
            let mut parts = line.splitn(4, '\t');
            match parts.next() {
                Some("HOME") => home = parts.next().unwrap_or_default().to_string(),
                Some("S") => {
                    let (Some(pid), Some(exe), Some(json)) = (parts.next(), parts.next(), parts.next()) else { continue };
                    let Ok(pid) = pid.parse::<i64>() else { continue };
                    if !is_claude_executable(exe) {
                        continue;
                    }
                    match serde_json::from_str::<File>(json) {
                        Ok(file) => {
                            if file.kind.as_deref().is_some_and(|k| k != "interactive") {
                                continue;
                            }
                            sessions.insert(pid, session(file, &home));
                        }
                        Err(_) => {
                            if let Some(previous) = self.previous.get(&pid) {
                                sessions.insert(pid, previous.clone());
                            }
                        }
                    }
                }
                _ => {}
            }
        }
        let ids: Vec<String> = sessions.values().map(|s| s.session_id.clone()).collect();
        self.refresh_titles(&name, &ids);
        self.titles.retain(|id, _| ids.contains(id));
        for session in sessions.values_mut() {
            session.title = self.titles.get(&session.session_id).and_then(|(t, _)| t.clone());
        }
        self.previous = sessions.clone();
        let mut list: Vec<ClaudeSession> = sessions.into_values().collect();
        list.sort_by(|a, b| (a.status.sort_rank(), &a.name).cmp(&(b.status.sort_rank(), &b.name)));
        Ok(list)
    }
}

fn session(file: File, home: &str) -> ClaudeSession {
    let cwd = file.cwd.unwrap_or_default();
    let directory = cwd.trim_end_matches('/').rsplit('/').next().unwrap_or_default().to_string();
    let millis = file.status_updated_at.or(file.updated_at).unwrap_or(0.0);
    let display_cwd = if !home.is_empty() && (cwd == home || cwd.starts_with(&format!("{home}/"))) {
        format!("~{}", &cwd[home.len()..])
    } else {
        cwd.clone()
    };
    ClaudeSession {
        pid: file.pid,
        name: file.name.filter(|n| !n.is_empty()).unwrap_or_else(|| directory.clone()),
        display_cwd,
        cwd,
        status: file.status.as_deref().map(SessionStatus::parse).unwrap_or_default(),
        waiting_for: file.waiting_for,
        jira_key: if directory.is_empty() { None } else { crate::jira_key::find(&directory) },
        updated_at: chrono::DateTime::from_timestamp_millis(millis as i64).unwrap_or_default(),
        origin: match file.entrypoint.as_deref() {
            Some("claude-vscode") => "vscode".to_string(),
            Some("cli") | None => "cli".to_string(),
            Some(other) => other.to_string(),
        },
        title: None,
        session_id: file.session_id.unwrap_or_default(),
        started_at: file.started_at.and_then(|ms| chrono::DateTime::from_timestamp_millis(ms as i64)),
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn titles() {
        assert_eq!(super::parse_title(r#""aiTitle":"Code review""#).as_deref(), Some("Code review"));
        assert_eq!(super::parse_title(r#""customTitle":"Opravit výběr řádků""#).as_deref(), Some("Opravit výběr řádků"));
        assert_eq!(super::parse_title("\"aiTitle\":\"\""), None);
        assert_eq!(super::parse_title(""), None);
        assert!(super::is_session_id("758835cc-60a5-4ee1-b59e-70998d851bff"));
        assert!(!super::is_session_id("x; rm -rf ~"));
    }

    #[test]
    fn executables() {
        assert!(super::is_claude_executable("/home/u/.local/share/claude/versions/2.1.3"));
        assert!(super::is_claude_executable("/usr/bin/claude"));
        assert!(super::is_claude_executable("/home/u/.local/share/claude/versions/2.1.3 (deleted)"));
        assert!(!super::is_claude_executable("/usr/bin/node"));
    }
}
