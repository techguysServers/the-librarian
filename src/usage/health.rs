//! How a Claude Code cloud session started, reported to Milestone by `librarian cloud session`:
//! the only place a broken environment (an old librarian that cannot update, skills that did not
//! sync, no GitHub token) shows without opening a session in it. Contract:
//! `docs/specs/usage-reporting.md`, "Session health".

use chrono::{DateTime, Utc};
use serde::Serialize;
use serde_json::Value;
use std::collections::BTreeSet;
use std::io::{IsTerminal, Read};
use std::path::{Path, PathBuf};
use std::sync::mpsc;
use std::time::Duration;

use super::{ClientInfo, PROTOCOL_VERSION, RepoResolver, Setup, is_excluded, ser_iso};
use crate::paths::LibrarianPaths;

/// Longest error text sent, and most repos.
const MAX_ERROR: usize = 500;
const MAX_REPOS: usize = 50;

#[derive(Debug, Clone, Serialize)]
pub struct Update {
    /// `current`, `updated`, `failed` or `off` (LIBRARIAN_NO_UPDATE_CHECK).
    pub status: &'static str,
    /// The version before an update.
    pub from: Option<String>,
    pub error: Option<String>,
}

#[derive(Debug, Clone, Serialize)]
pub struct Sync {
    /// `ok`, `skipped` (an edited copy was left alone) or `failed`.
    pub status: &'static str,
    pub error: Option<String>,
}

#[derive(Debug, Clone, Serialize)]
pub struct Health {
    pub v: u32,
    pub client: ClientInfo,
    pub host: String,
    pub remote: bool,
    pub session_id: String,
    #[serde(serialize_with = "ser_iso")]
    pub reported_at: DateTime<Utc>,
    pub repos: Vec<String>,
    pub update: Update,
    pub sync: Sync,
    /// Whether the variable is set. Never its value.
    pub github_token: bool,
}

/// The session a SessionStart hook runs for.
#[derive(Debug, Clone, PartialEq)]
pub struct HookInput {
    pub session_id: String,
    pub cwd: Option<PathBuf>,
}

fn parse_hook(raw: &str) -> Option<HookInput> {
    let v: Value = serde_json::from_str(raw).ok()?;
    let id = v.get("session_id")?.as_str()?.trim();
    if id.is_empty() || id.len() > 200 || !id.chars().all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_') {
        return None;
    }
    Some(HookInput { session_id: id.to_string(), cwd: v.get("cwd").and_then(Value::as_str).map(PathBuf::from) })
}

/// The hook's JSON from stdin. None when run by hand: from a terminal, without it, or with a
/// stdin nobody closes (one second at most, so the command never hangs).
pub fn read_hook() -> Option<HookInput> {
    if std::io::stdin().is_terminal() {
        return None;
    }
    let (tx, rx) = mpsc::channel();
    std::thread::spawn(move || {
        let mut buf = String::new();
        let _ = std::io::stdin().take(1 << 20).read_to_string(&mut buf);
        let _ = tx.send(buf);
    });
    parse_hook(&rx.recv_timeout(Duration::from_secs(1)).ok()?)
}

/// The repos of a session's folder: its own `origin`, else those of the folders in it (a cloud
/// session with several repos starts in their parent). Sorted, as `owner/name`.
pub fn repos_in(dir: &Path) -> Vec<String> {
    let mut resolver = RepoResolver::default();
    let mut repo = |p: &Path| resolver.repo(Some(&p.to_string_lossy()));
    let mut out: BTreeSet<String> = repo(dir).into_iter().collect();
    if out.is_empty()
        && let Ok(entries) = std::fs::read_dir(dir)
    {
        out.extend(entries.flatten().map(|e| e.path()).filter(|p| p.join(".git").exists()).filter_map(|p| repo(&p)));
    }
    let plain = |s: &str| s.chars().all(|c| c.is_ascii_alphanumeric() || "._-/".contains(c));
    out.into_iter().filter(|r| plain(r)).take(MAX_REPOS).collect()
}

/// An error as it is sent: one line, no credentials, `~` for the home folder.
pub fn clean_error(paths: &LibrarianPaths, text: &str) -> String {
    let line = text.split_whitespace().collect::<Vec<_>>().join(" ");
    crate::papercut::clean(paths, &line).chars().take(MAX_ERROR).collect()
}

/// Build the report. None when `[usage] exclude` covers every repo of the session.
pub fn build(setup: &Setup, hook: &HookInput, update: Update, sync: Sync, github_token: bool) -> Option<Health> {
    let cwd = hook.cwd.clone().or_else(|| std::env::current_dir().ok());
    let all = cwd.as_deref().map(repos_in).unwrap_or_default();
    let repos: Vec<String> = all.iter().filter(|r| !is_excluded(Some(r), &setup.config.exclude)).cloned().collect();
    if repos.is_empty() && !all.is_empty() {
        return None;
    }
    let clean = |e: Option<String>| e.map(|e| clean_error(&setup.paths, &e));
    Some(Health {
        v: PROTOCOL_VERSION,
        client: ClientInfo { name: "librarian", version: env!("CARGO_PKG_VERSION") },
        host: setup.host.clone(),
        remote: setup.remote,
        session_id: hook.session_id.clone(),
        reported_at: Utc::now(),
        repos,
        update: Update { error: clean(update.error), ..update },
        sync: Sync { error: clean(sync.error), ..sync },
        github_token,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use tempfile::tempdir;

    #[test]
    fn the_hook_input_needs_a_plain_session_id() {
        let ok = parse_hook(r#"{"session_id":"773d-8a2c","cwd":"/work","source":"startup"}"#).unwrap();
        assert_eq!(ok, HookInput { session_id: "773d-8a2c".into(), cwd: Some("/work".into()) });
        for bad in ["", "{}", r#"{"session_id":""}"#, r#"{"session_id":"a b"}"#] {
            assert_eq!(parse_hook(bad), None, "{bad}");
        }
    }

    #[test]
    fn errors_are_one_line_without_credentials_or_home() {
        let home = tempdir().unwrap();
        let paths = LibrarianPaths::with_home(home.path());
        let text = format!("fatal: 'https://x:ghp_1@github.com/o/r'\n  in {}/repo", home.path().display());
        assert_eq!(clean_error(&paths, &text), "fatal: 'https://***@github.com/o/r' in ~/repo");
        assert_eq!(clean_error(&paths, &"x".repeat(900)).len(), MAX_ERROR);
    }

    #[test]
    fn repos_are_the_folders_own_or_those_inside_it() {
        let dir = tempdir().unwrap();
        let init = |name: &str| {
            let d = dir.path().join(name);
            std::fs::create_dir_all(&d).unwrap();
            crate::git::run_in(&d, &["init", "-q"]).unwrap();
            crate::git::run_in(&d, &["remote", "add", "origin", &format!("https://github.com/Acme/{name}.git")]).unwrap();
            d
        };
        let shop = init("shop");
        init("api");
        std::fs::create_dir_all(dir.path().join("notes")).unwrap();
        assert_eq!(repos_in(&shop), ["acme/shop"]);
        assert_eq!(repos_in(dir.path()), ["acme/api", "acme/shop"]);
    }
}
