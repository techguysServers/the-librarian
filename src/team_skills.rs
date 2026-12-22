//! `repo = "milestone"`: skills Milestone serves to signed-in machines, so no git host account or
//! token is needed. Milestone sends a git bundle holding one commit with no parent, whose id is
//! the version; it is fetched into the source's folder like any clone, so pinning, `diff` and
//! `status` work as they do for a git source.

use anyhow::{Context, Result, bail};
use std::fs;
use std::path::Path;

use crate::config::{MILESTONE_REPO, UsageConfig};
use crate::git;
use crate::paths::LibrarianPaths;
use crate::usage::milestone::Response;
use crate::usage::{Setup, state};

const FETCHED_REF: &str = "refs/remotes/origin/main";

/// The commit to install. `locked` (when not updating) is used if this machine has it: no
/// network. Milestone serves only its current version, so a machine without the locked one
/// installs the current one.
pub fn resolve(paths: &LibrarianPaths, usage: &UsageConfig, repo_dir: &Path, locked: Option<&str>) -> Result<String> {
    let commit = match locked {
        Some(c) if git::is_repo(repo_dir) && git::has_commit(repo_dir, c) => c.to_string(),
        _ => {
            let version = current_version(paths, usage)?;
            if git::is_repo(repo_dir) && git::has_commit(repo_dir, &version) {
                version
            } else {
                download(paths, usage, repo_dir)?
            }
        }
    };
    git::run_in(repo_dir, &["checkout", "--quiet", "--detach", &commit])?;
    Ok(commit)
}

/// The version Milestone serves now.
pub fn current_version(paths: &LibrarianPaths, usage: &UsageConfig) -> Result<String> {
    let setup = Setup::new(paths, usage);
    let resp = setup.client().skills_version(&token(paths, &setup)?)?;
    if !resp.ok() {
        bail!("{}", refusal(&setup, &resp));
    }
    match resp.body.get("version").and_then(|v| v.as_str()) {
        Some(v) if v.len() == 40 && v.bytes().all(|b| b.is_ascii_hexdigit()) => Ok(v.to_string()),
        _ => bail!("Milestone at {} did not say which version of the skills it has", setup.endpoint.url),
    }
}

fn download(paths: &LibrarianPaths, usage: &UsageConfig, repo_dir: &Path) -> Result<String> {
    let setup = Setup::new(paths, usage);
    let bytes = match setup.client().skills_bundle(&token(paths, &setup)?)? {
        Ok(bytes) => bytes,
        Err(resp) => bail!("{}", refusal(&setup, &resp)),
    };
    fs::create_dir_all(repo_dir).with_context(|| format!("Failed to create {}", repo_dir.display()))?;
    if !git::is_repo(repo_dir) {
        git::run_in(repo_dir, &["init", "-q"])?;
        // Not fetched from: it lets the source be switched to a git URL later.
        git::run_in(repo_dir, &["remote", "add", "origin", MILESTONE_REPO])?;
    }
    let file = repo_dir.join(".git").join(format!("librarian-{}.bundle", std::process::id()));
    fs::write(&file, bytes).with_context(|| format!("Failed to write {}", file.display()))?;
    let fetched = git::run_in(
        repo_dir,
        &["fetch", "--quiet", "--no-tags", &file.to_string_lossy(), &format!("+refs/heads/main:{FETCHED_REF}")],
    );
    let _ = fs::remove_file(&file);
    fetched.context("Milestone sent skills git cannot read")?;
    git::run_in(repo_dir, &["rev-parse", FETCHED_REF])
}

fn token(paths: &LibrarianPaths, setup: &Setup) -> Result<String> {
    match state::find_token(paths) {
        Some(t) => Ok(t.value),
        None => bail!("this machine is not signed in to Milestone: {}", sign_in(setup)),
    }
}

/// How to get a key that reads the skills.
fn sign_in(setup: &Setup) -> String {
    if setup.remote {
        format!("{}. The key must include the team's skills", state::cloud_token_hint(&setup.endpoint.url))
    } else {
        "run `librarian usage connect` and approve it in the browser".to_string()
    }
}

fn refusal(setup: &Setup, resp: &Response) -> String {
    let said = resp.error_message();
    match resp.status {
        401 | 403 => format!("Milestone refused the skills: {said}. If this key is old or only reports usage, {}", sign_in(setup)),
        404 => format!("Milestone at {} does not serve skills yet ({said})", setup.endpoint.url),
        _ => format!("Milestone at {} could not send the skills: {said}", setup.endpoint.url),
    }
}
