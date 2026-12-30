//! Only pseudonyms and validated labels cross the parser boundary. In
//! particular, neither a working directory nor a free-form agent name is
//! carried into the cursor, ledger or exported data.
use super::history::fingerprint;
use serde::{Deserialize, Serialize};
use std::borrow::Cow;

pub(super) const UNKNOWN: &str = "unknown";
pub(super) const SOURCES: [&str; 5] = ["kimi", "claude", "codex", "opencode", "zcode"];
pub(super) const MASKED_OWNER: &str = "account:";

pub(super) fn source(value: &str) -> &str {
    if SOURCES.contains(&value) {
        value
    } else {
        UNKNOWN
    }
}

pub(super) fn account(value: &str) -> Cow<'_, str> {
    if value.len() <= 128 && safe_label(value) {
        Cow::Borrowed(value)
    } else {
        // ':' is outside safe_label, so even a ledger value spelling a
        // pseudonym literally cannot impersonate the masked account.
        Cow::Owned(format!("{MASKED_OWNER}{}", fingerprint(value)))
    }
}

// Gaps store the fingerprint of the original account. Rehashing a public
// pseudonym would make the deletion invisible to that account's filter.
pub(super) fn owner_digest(key: &str) -> String {
    match key.strip_prefix(MASKED_OWNER) {
        Some(digest) if digest.len() == 64 && digest.bytes().all(|b| b.is_ascii_hexdigit()) => {
            digest.to_owned()
        }
        _ => fingerprint(key),
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub(super) struct Project {
    pub id: String,
    pub name: Option<String>,
}

impl Project {
    pub fn directory(raw: &str) -> Option<Self> {
        let raw = raw.trim();
        if raw.is_empty() || raw.len() > 4096 || raw.chars().any(char::is_control) {
            return None;
        }
        let windows = (raw.as_bytes().first()?.is_ascii_alphabetic()
            && matches!(raw.as_bytes().get(1..3), Some(b":\\" | b":/")))
            || raw.starts_with("\\\\");
        let path = if windows {
            raw.replace('\\', "/").to_lowercase()
        } else if raw.starts_with('/') {
            raw.to_owned()
        } else {
            return None;
        };
        let path = path.trim_end_matches('/');
        let name = raw
            .trim_end_matches(['/', '\\'])
            .rsplit(['/', '\\'])
            .next()?;
        if path.split('/').any(|p| matches!(p, "." | "..")) || !path.contains('/') {
            return None;
        }
        let parent = path.rsplit_once('/')?.0;
        let label = (safe_label(name)
            && !matches!(
                name.to_ascii_lowercase().as_str(),
                "users" | "home" | "desktop" | "documents"
            )
            && !matches!(parent, "/home" | "/Users" | "/users")
            && !parent.ends_with(":/users"))
        .then(|| name.to_owned());
        Some(Self {
            id: fingerprint(&("cwd", path)),
            name: label,
        })
    }

    pub fn opaque(scope: &str, key: &str) -> Self {
        Self {
            id: fingerprint(&(scope, key)),
            name: None,
        }
    }
}

pub(super) fn sensitive(value: &str) -> bool {
    let lower = value.to_ascii_lowercase();
    lower.split(['/', ' ', ':']).any(|part| {
        [
            "sk-",
            "sk_",
            "ghp_",
            "github_pat_",
            "eyj",
            "glpat-",
            "xoxb-",
            "akia",
            "bearer",
        ]
        .iter()
        .any(|prefix| part.starts_with(prefix))
    }) || ["api_key", "apikey", "secret", "password", "token="]
        .iter()
        .any(|marker| lower.contains(marker))
        || value
            .split(|c: char| !c.is_ascii_alphanumeric())
            .any(|s| s.len() >= 32)
}

pub(super) fn safe_label(value: &str) -> bool {
    value.chars().next().is_some_and(char::is_alphanumeric)
        && value.chars().count() <= 40
        && value
            .chars()
            .all(|c| c.is_alphanumeric() || "-_ .".contains(c))
        && !sensitive(value)
}

pub(super) fn agent_id(source: &str, id: &str) -> Option<String> {
    let id = id.trim();
    if matches!(
        id.to_ascii_lowercase().as_str(),
        "" | "unknown" | "null" | "undefined" | "n/a"
    ) {
        return None;
    }
    Some(format!("agent-{}", &fingerprint(&(source, id))[..16]))
}

pub(super) fn role(source: &str, value: &str) -> Option<String> {
    match value.trim().to_ascii_lowercase().as_str() {
        name @ ("build" | "plan" | "explore" | "general" | "review" | "worker" | "explorer"
        | "default" | "main" | "subagent" | "reviewer" | "orchestrator") => Some(name.to_owned()),
        _ => agent_id(source, value),
    }
}
