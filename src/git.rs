use anyhow::{Context, Result, bail};
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

fn run_git(args: &[&str], cwd: Option<&Path>) -> Result<String> {
    let mut cmd = Command::new("git");
    cmd.args(args);
    cmd.env("GIT_TERMINAL_PROMPT", "0");
    if let Some(dir) = cwd {
        cmd.current_dir(dir);
    }
    // Name the folder git ran in: its own messages often give paths relative to it
    // (`.git/index.lock`).
    let place = cwd.map(|d| format!(" in {}", d.display())).unwrap_or_default();
    let output = cmd
        .output()
        .with_context(|| format!("Failed to execute `git {}`{place}", args.join(" ")))?;

    if !output.status.success() {
        let stderr = String::from_utf8_lossy(&output.stderr).trim().to_string();
        let stdout = String::from_utf8_lossy(&output.stdout).trim().to_string();
        let detail = if !stderr.is_empty() { stderr } else { stdout };
        bail!("`git {}` failed{place}: {}", redact_credentials(&args.join(" ")), redact_credentials(&detail));
    }

    Ok(String::from_utf8_lossy(&output.stdout).trim().to_string())
}

/// The longest an upstream check may take: `status --warn` runs it in a SessionStart hook, which
/// must never hang on a network that drops packets.
const LS_REMOTE_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(15);

/// `run_git` without a working folder, killed after `timeout`.
fn run_git_timeout(args: &[&str], timeout: std::time::Duration) -> Result<String> {
    let mut child = Command::new("git")
        .args(args)
        .env("GIT_TERMINAL_PROMPT", "0")
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped())
        .spawn()
        .with_context(|| format!("Failed to execute `git {}`", redact_credentials(&args.join(" "))))?;
    let start = std::time::Instant::now();
    while child.try_wait()?.is_none() {
        if start.elapsed() > timeout {
            let _ = child.kill();
            let _ = child.wait();
            bail!("`git {}` took longer than {}s", redact_credentials(&args.join(" ")), timeout.as_secs());
        }
        std::thread::sleep(std::time::Duration::from_millis(25));
    }
    let output = child.wait_with_output()?;
    if !output.status.success() {
        let stderr = String::from_utf8_lossy(&output.stderr).trim().to_string();
        let stdout = String::from_utf8_lossy(&output.stdout).trim().to_string();
        let detail = if !stderr.is_empty() { stderr } else { stdout };
        bail!("`git {}` failed: {}", redact_credentials(&args.join(" ")), redact_credentials(&detail));
    }
    Ok(String::from_utf8_lossy(&output.stdout).trim().to_string())
}

/// `text` with the user/password part of every `scheme://user:token@host` URL replaced by `***`,
/// so a token in a remote URL never reaches the terminal or an agent's context.
pub fn redact_credentials(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut rest = text;
    while let Some(i) = rest.find("://") {
        let (head, tail) = rest.split_at(i + 3);
        out.push_str(head);
        let host_end = tail
            .find(|c: char| c == '/' || c.is_whitespace() || c == '\'' || c == '"')
            .unwrap_or(tail.len());
        match tail[..host_end].rfind('@') {
            Some(at) => {
                out.push_str("***");
                rest = &tail[at..];
            }
            None => rest = tail,
        }
    }
    out.push_str(rest);
    out
}

/// Run git in `dir` (no terminal prompts) and return its trimmed stdout.
/// `git <args>` outside any repository (e.g. `git config --global`).
pub fn run(args: &[&str]) -> Result<String> {
    run_git(args, None)
}

pub fn run_in(dir: &Path, args: &[&str]) -> Result<String> {
    run_git(args, Some(dir))
}

pub fn is_repo(dir: &Path) -> bool {
    dir.join(".git").exists()
}

/// Plain `git clone <url> <dest>` (for the config repo, which is a normal working copy).
pub fn clone(url: &str, dest: &Path) -> Result<()> {
    let dest_str = dest.to_str().context("Destination path is not valid UTF-8")?;
    run_git(&["clone", "-q", url, dest_str], None).map(|_| ())
}

/// Clone `repo_url` into `dest` unless it is there. True when it cloned, so the copy is current.
pub fn ensure_cloned(repo_url: &str, dest: &Path) -> Result<bool> {
    if dest.join(".git").exists() {
        // Keep origin URL aligned if user changed it in librarian.toml
        let current = run_git(&["remote", "get-url", "origin"], Some(dest)).unwrap_or_default();
        if current != repo_url {
            run_git(&["remote", "set-url", "origin", repo_url], Some(dest))?;
        }
        return Ok(false);
    }
    if let Some(parent) = dest.parent() {
        fs::create_dir_all(parent).with_context(|| format!("Failed to create {}", parent.display()))?;
    }
    let dest_str = dest
        .to_str()
        .with_context(|| format!("Non-UTF8 path: {}", dest.display()))?;
    run_git(&["clone", "--quiet", repo_url, dest_str], None)?;
    Ok(true)
}

pub fn fetch_origin(repo_dir: &Path) -> Result<()> {
    run_git(&["fetch", "--quiet", "--tags", "--prune", "origin"], Some(repo_dir))?;
    Ok(())
}

pub fn head_commit(repo_dir: &Path) -> Result<String> {
    run_git(&["rev-parse", "HEAD"], Some(repo_dir))
}

pub fn checkout_commit(repo_dir: &Path, commit: &str) -> Result<()> {
    if run_git(&["cat-file", "-e", &format!("{commit}^{{commit}}")], Some(repo_dir)).is_err() {
        fetch_origin(repo_dir)?;
    }
    run_git(&["checkout", "--quiet", "--detach", commit], Some(repo_dir))?;
    Ok(())
}

/// Resolve `git_ref` (or the remote's default branch when `None`) against `origin` in `repo_dir`,
/// without changing `HEAD`.
pub fn resolve_latest_ref(repo_dir: &Path, git_ref: Option<&str>) -> String {
    match git_ref {
        Some(r) => {
            // Try origin/<ref> first (branch), fall back to literal ref (tag or commit)
            let remote_branch = format!("origin/{r}");
            if run_git(&["rev-parse", "--verify", &remote_branch], Some(repo_dir)).is_ok() {
                remote_branch
            } else {
                r.to_string()
            }
        }
        None => {
            // Resolve origin/HEAD, falling back to origin/main or origin/master
            if let Ok(sym) =
                run_git(&["symbolic-ref", "--quiet", "refs/remotes/origin/HEAD"], Some(repo_dir))
            {
                sym
            } else if run_git(&["rev-parse", "--verify", "origin/main"], Some(repo_dir)).is_ok() {
                "origin/main".to_string()
            } else if run_git(&["rev-parse", "--verify", "origin/master"], Some(repo_dir)).is_ok() {
                "origin/master".to_string()
            } else {
                "HEAD".to_string()
            }
        }
    }
}

/// Check out the newest commit of `git_ref` that `repo_dir` has already fetched.
pub fn checkout_fetched(repo_dir: &Path, git_ref: Option<&str>) -> Result<String> {
    let target_ref = resolve_latest_ref(repo_dir, git_ref);
    run_git(&["checkout", "--quiet", "--detach", &target_ref], Some(repo_dir))?;
    head_commit(repo_dir)
}

pub fn remote_head_commit(repo_url: &str, git_ref: Option<&str>) -> Result<String> {
    if let Some(r) = git_ref
        && is_full_sha(r)
    {
        // Pinned to a commit: upstream can't move.
        return Ok(r.to_lowercase());
    }
    let ref_spec = git_ref.unwrap_or("HEAD");
    let peeled = format!("{ref_spec}^{{}}");
    let out = run_git_timeout(&["ls-remote", repo_url, ref_spec, &peeled], LS_REMOTE_TIMEOUT)?;
    pick_remote_sha(&out, ref_spec)
        .with_context(|| format!("No remote ref '{ref_spec}' found at {repo_url}"))
}

/// Pick the commit for `wanted` from `git ls-remote` output. Annotated tags list the tag object
/// first; the commit is on the peeled `^{}` line. Exact branch/tag names win over suffix matches
/// (`main` must not resolve to `refs/heads/feature/main`).
fn pick_remote_sha(ls_remote: &str, wanted: &str) -> Option<String> {
    let lines: Vec<(&str, &str)> = ls_remote
        .lines()
        .filter_map(|l| {
            let mut parts = l.split_whitespace();
            Some((parts.next()?, parts.next()?))
        })
        .collect();
    let candidates = [
        format!("refs/tags/{wanted}^{{}}"),
        format!("refs/heads/{wanted}"),
        format!("refs/tags/{wanted}"),
        wanted.to_string(),
    ];
    for want in &candidates {
        if let Some((sha, _)) = lines.iter().find(|(_, name)| name == want) {
            return Some(sha.to_string());
        }
    }
    lines
        .iter()
        .find(|(_, name)| name.ends_with(&format!("/{wanted}^{{}}")))
        .or_else(|| lines.iter().find(|(_, name)| !name.ends_with("^{}")))
        .map(|(sha, _)| sha.to_string())
}

fn is_full_sha(s: &str) -> bool {
    s.len() == 40 && s.chars().all(|c| c.is_ascii_hexdigit())
}

/// Whether `sha` is a commit present in the local clone.
pub fn has_commit(repo_dir: &Path, sha: &str) -> bool {
    run_git(&["cat-file", "-e", &format!("{sha}^{{commit}}")], Some(repo_dir)).is_ok()
}

/// Whether `ancestor` is an ancestor of `descendant` (None when git cannot tell).
pub fn is_ancestor(repo_dir: &Path, ancestor: &str, descendant: &str) -> Option<bool> {
    let status = Command::new("git")
        .args(["merge-base", "--is-ancestor", ancestor, descendant])
        .current_dir(repo_dir)
        .env("GIT_TERMINAL_PROMPT", "0")
        .output()
        .ok()?
        .status;
    match status.code() {
        Some(0) => Some(true),
        Some(1) => Some(false),
        _ => None,
    }
}

/// Is commit `other` newer than `locked` in this clone's history? A commit the clone has never
/// seen is newer: the clone holds every commit up to the locked one.
pub fn is_newer_commit(repo_dir: &Path, locked: &str, other: &str) -> Option<bool> {
    if !other.chars().all(|c| c.is_ascii_hexdigit()) || other.len() < 7 || locked.starts_with(other) || other.starts_with(locked) {
        return None;
    }
    if !has_commit(repo_dir, other) {
        return Some(true);
    }
    match (is_ancestor(repo_dir, locked, other), is_ancestor(repo_dir, other, locked)) {
        (Some(true), _) => Some(true),
        (_, Some(true)) => Some(false),
        _ => None,
    }
}

/// `git log --format='%h %s' <from>..<to> -- <path>`: one line per commit touching `path`.
pub fn log_subjects(repo_dir: &Path, from: &str, to: &str, path: &str) -> Result<Vec<String>> {
    let range = format!("{from}..{to}");
    let out = run_git(
        &["log", "--format=%h %s", &range, "--", path],
        Some(repo_dir),
    )?;
    Ok(out.lines().map(|l| l.to_string()).filter(|l| !l.is_empty()).collect())
}

/// `git diff <from> <to> -- <path>`.
pub fn diff_path(repo_dir: &Path, from: &str, to: &str, path: &str) -> Result<String> {
    run_git(&["diff", from, to, "--", path], Some(repo_dir))
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WorktreeEntry {
    pub path: PathBuf,
    pub head: Option<String>,
    pub branch: Option<String>,
    pub prunable: bool,
}

/// Validate that `branch` is a legal git branch name and does not look like a flag.
pub fn validate_branch_name(branch: &str) -> Result<()> {
    let trimmed = branch.trim();
    if trimmed.is_empty() || trimmed != branch || trimmed.starts_with('-') {
        bail!("Invalid branch name '{branch}'");
    }
    run_git(&["check-ref-format", "--branch", trimmed], None)
        .map_err(|_| anyhow::anyhow!("Invalid branch name '{branch}'"))?;
    Ok(())
}

pub fn local_branch_exists(repo_dir: &Path, branch: &str) -> bool {
    let full = format!("refs/heads/{branch}");
    run_git(&["show-ref", "--verify", "--quiet", &full], Some(repo_dir)).is_ok()
}

/// Create a git worktree at `dest` on `branch` (checking it out if it already exists locally,
/// otherwise creating it from `base_ref`). Returns the new worktree's HEAD commit SHA.
pub fn worktree_add(
    repo_dir: &Path,
    dest: &Path,
    branch: &str,
    base_ref: &str,
) -> Result<String> {
    if let Some(parent) = dest.parent() {
        fs::create_dir_all(parent)?;
    }
    let dest_str = dest
        .to_str()
        .with_context(|| format!("Non-UTF8 path: {}", dest.display()))?;
    if local_branch_exists(repo_dir, branch) {
        run_git(&["worktree", "add", dest_str, branch], Some(repo_dir))?;
    } else {
        run_git(
            &["worktree", "add", "-b", branch, dest_str, base_ref],
            Some(repo_dir),
        )?;
    }
    head_commit(dest)
}

pub fn worktree_list(repo_dir: &Path) -> Result<Vec<WorktreeEntry>> {
    let out = run_git(&["worktree", "list", "--porcelain"], Some(repo_dir))?;
    Ok(parse_worktree_porcelain(&out))
}

pub fn worktree_remove(repo_dir: &Path, dest: &Path, force: bool, prunable: bool) -> Result<()> {
    if prunable || !dest.exists() {
        run_git(&["worktree", "prune"], Some(repo_dir))?;
        return Ok(());
    }
    let dest_str = dest
        .to_str()
        .with_context(|| format!("Non-UTF8 path: {}", dest.display()))?;
    if force {
        run_git(&["worktree", "remove", "--force", dest_str], Some(repo_dir))?;
    } else {
        run_git(&["worktree", "remove", dest_str], Some(repo_dir))?;
    }
    Ok(())
}

fn parse_worktree_porcelain(raw: &str) -> Vec<WorktreeEntry> {
    let mut entries = Vec::new();
    let mut current: Option<WorktreeEntry> = None;

    for line in raw.lines() {
        if line.is_empty() {
            if let Some(entry) = current.take() {
                entries.push(entry);
            }
            continue;
        }
        if let Some(path) = line.strip_prefix("worktree ") {
            if let Some(entry) = current.take() {
                entries.push(entry);
            }
            current = Some(WorktreeEntry {
                path: PathBuf::from(path),
                head: None,
                branch: None,
                prunable: false,
            });
        } else if let Some(entry) = current.as_mut() {
            if let Some(head) = line.strip_prefix("HEAD ") {
                entry.head = Some(head.to_string());
            } else if let Some(branch) = line.strip_prefix("branch ") {
                entry.branch = Some(
                    branch
                        .strip_prefix("refs/heads/")
                        .unwrap_or(branch)
                        .to_string(),
                );
            } else if line == "prunable" || line.starts_with("prunable ") {
                entry.prunable = true;
            }
        }
    }
    if let Some(entry) = current {
        entries.push(entry);
    }
    entries
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn redacts_credentials_in_urls() {
        assert_eq!(
            redact_credentials("clone https://x-access-token:ghp_abc@github.com/o/r.git into 'https://u@h/x'"),
            "clone https://***@github.com/o/r.git into 'https://***@h/x'"
        );
        assert_eq!(redact_credentials("git@github.com:o/r.git and https://github.com/o/r"), "git@github.com:o/r.git and https://github.com/o/r");
        assert_eq!(redact_credentials("https://github.com/a@b"), "https://github.com/a@b");
    }

    #[test]
    fn parses_worktree_porcelain() {
        let raw = "\
worktree /tmp/cache/techguys
HEAD 1111111111111111111111111111111111111111
detached

worktree /tmp/worktrees/techguys/papercut-fix
HEAD 2222222222222222222222222222222222222222
branch refs/heads/papercut/fix

worktree /tmp/worktrees/techguys/gone
HEAD 3333333333333333333333333333333333333333
branch refs/heads/old
prunable gitdir file points to non-existent location
";
        let list = parse_worktree_porcelain(raw);
        assert_eq!(list.len(), 3);
        assert_eq!(list[0].branch, None);
        assert!(!list[0].prunable);
        assert_eq!(list[1].path, PathBuf::from("/tmp/worktrees/techguys/papercut-fix"));
        assert_eq!(list[1].branch.as_deref(), Some("papercut/fix"));
        assert_eq!(list[2].branch.as_deref(), Some("old"));
        assert!(list[2].prunable);
    }

    #[test]
    fn prefers_peeled_commit_for_annotated_tags() {
        let out = "af7fad62eda7867e9a62f30d0b821bca28ce6a23\trefs/tags/v1.0\n\
                   bf17bb6f8aea0872bf849848d102afb654ce5121\trefs/tags/v1.0^{}\n";
        assert_eq!(
            pick_remote_sha(out, "v1.0").as_deref(),
            Some("bf17bb6f8aea0872bf849848d102afb654ce5121")
        );
    }

    #[test]
    fn prefers_exact_branch_over_suffix_match() {
        let out = "1111111111111111111111111111111111111111\trefs/heads/feature/main\n\
                   2222222222222222222222222222222222222222\trefs/heads/main\n";
        assert_eq!(
            pick_remote_sha(out, "main").as_deref(),
            Some("2222222222222222222222222222222222222222")
        );
    }

    #[test]
    fn resolves_head_and_lightweight_tags() {
        assert_eq!(
            pick_remote_sha("abc\tHEAD\n", "HEAD").as_deref(),
            Some("abc")
        );
        assert_eq!(
            pick_remote_sha("def\trefs/tags/v2\n", "v2").as_deref(),
            Some("def")
        );
    }
}
