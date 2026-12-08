//! Finds Jira issue keys (e.g. `STORE-2474`) in free text such as PR titles and branch names.

use std::collections::HashSet;

/// Standard names written like keys (`UTF-8`, `SHA-256`): skipped unless their project is known.
const DENYLIST: [&str; 5] = ["UTF", "SHA", "ISO", "RFC", "HTTP"];

/// All key-shaped candidates: `[A-Z][A-Z0-9]+-\d+`, not glued to other letters or digits.
fn candidates(text: &str) -> Vec<String> {
    let b = text.as_bytes();
    let mut out = Vec::new();
    let mut i = 0;
    while i < b.len() {
        let starts = b[i].is_ascii_uppercase() && (i == 0 || !b[i - 1].is_ascii_alphanumeric());
        if !starts {
            i += 1;
            continue;
        }
        let mut j = i + 1;
        while j < b.len() && (b[j].is_ascii_uppercase() || b[j].is_ascii_digit()) {
            j += 1;
        }
        if j - i >= 2 && j < b.len() && b[j] == b'-' {
            let mut k = j + 1;
            while k < b.len() && b[k].is_ascii_digit() {
                k += 1;
            }
            if k > j + 1 && (k == b.len() || !b[k].is_ascii_alphanumeric()) {
                out.push(text[i..k].to_string());
                i = k;
                continue;
            }
        }
        i += 1;
    }
    out
}

/// `STORE` of `STORE-2474`.
pub fn project(key: &str) -> &str {
    key.rfind('-').map(|i| &key[..i]).unwrap_or(key)
}

/// The Jira key in the texts, in order: the first whose project is known wins; otherwise the
/// first not on the denylist.
pub fn find_in_any(texts: &[&str], known: &HashSet<String>) -> Option<String> {
    let all: Vec<String> = texts.iter().flat_map(|t| candidates(t)).collect();
    if let Some(k) = all.iter().find(|k| known.contains(project(k))) {
        return Some(k.clone());
    }
    all.into_iter().find(|k| !DENYLIST.contains(&project(k)))
}

pub fn find(text: &str) -> Option<String> {
    find_in_any(&[text], &HashSet::new())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn finds_keys() {
        assert_eq!(find("fix/ABC-123-select-all"), Some("ABC-123".into()));
        assert_eq!(find("UTF-8 and STORE-12"), Some("STORE-12".into()));
        assert_eq!(find("xABC-123"), None);
        assert_eq!(find("ABC-123x"), None);
        assert_eq!(find("W-1"), None);
    }
}
