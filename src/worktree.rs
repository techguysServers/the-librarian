//! `librarian worktree`: create, list and remove writable git worktrees from cached git sources.

use anyhow::{Context, Result, bail};
use serde::Serialize;
use std::env;
use std::fs;
use std::path::{Path, PathBuf};

use crate::config::{ArtifactKind, Config, SourceConfig};
use crate::git;
use crate::lock::{LockedArtifact, Lockfile};
use crate::paths::{LibrarianPaths, canonicalize};

#[derive(Debug, Clone, Serialize)]
pub struct WorktreeCreated {
    pub source: String,
    pub repo: String,
    pub branch: String,
    pub base: String,
    pub path: PathBuf,
    pub head: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub item_kind: Option<ArtifactKind>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub item_name: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub item_path: Option<PathBuf>,
}

#[derive(Debug, Clone, Serialize)]
pub struct WorktreeRecord {
    pub source: String,
    pub repo: String,
    pub path: PathBuf,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub branch: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub head: Option<String>,
    pub prunable: bool,
}

#[derive(Debug, Clone, Serialize)]
pub struct WorktreeRemoved {
    pub source: String,
    pub path: PathBuf,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub branch: Option<String>,
}

/// Turn a git branch name (e.g. `papercut/fix-review`) into a safe single directory component.
pub fn sanitize_branch_dir(branch: &str) -> String {
    let mut out = String::with_capacity(branch.len());
    let mut prev_dash = false;
    for ch in branch.chars() {
        if ch.is_ascii_alphanumeric() || ch == '_' {
            out.push(ch);
            prev_dash = false;
        } else if (ch == '-' || ch == '.') && !out.is_empty() && !prev_dash {
            out.push(ch);
            prev_dash = ch == '-';
        } else if !prev_dash && !out.is_empty() {
            out.push('-');
            prev_dash = true;
        }
    }
    let trimmed = out.trim_matches(|c| c == '-' || c == '.');
    if trimmed.is_empty() || trimmed == "." || trimmed == ".." {
        "branch".to_string()
    } else {
        trimmed.to_string()
    }
}

fn resolve_cli_path(paths: &LibrarianPaths, raw: &str) -> Result<PathBuf> {
    let trimmed = raw.trim();
    if trimmed == "~" || trimmed.starts_with("~/") || trimmed.starts_with("~\\") {
        return Ok(paths.resolve_user_path(trimmed));
    }
    let p = PathBuf::from(trimmed);
    if p.is_absolute() {
        Ok(p)
    } else {
        Ok(env::current_dir()
            .context("Could not determine current directory")?
            .join(p))
    }
}

fn resolve_target<'a>(
    paths: &LibrarianPaths,
    config: &'a Config,
    lock: &'a Lockfile,
    target: &str,
) -> Result<(&'a SourceConfig, Option<&'a LockedArtifact>)> {
    let trimmed = target.trim();
    if let Some(src) = config.sources.iter().find(|s| s.name == trimmed) {
        if src.is_local() {
            bail!(
                "Source '{}' is a local directory ({}); edit it directly instead of creating a worktree",
                src.name,
                paths.source_dir(src).display()
            );
        }
        return Ok((src, None));
    }

    let wants_command = trimmed.starts_with('/');
    let stripped = trimmed.strip_prefix('/').unwrap_or(trimmed);
    let (qualifier, name) = match stripped.split_once(':') {
        Some((q, n)) => (Some(q), n),
        None => (None, stripped),
    };

    let mut matches: Vec<(&SourceConfig, &LockedArtifact)> = Vec::new();
    for src in &config.sources {
        let Some(locked) = lock.sources.get(&src.name) else {
            continue;
        };
        for art in &locked.artifacts {
            if art.name != name {
                continue;
            }
            if let Some(q) = qualifier
                && src.name != q
                && art.plugin.as_deref() != Some(q)
            {
                continue;
            }
            matches.push((src, art));
        }
    }

    if matches.is_empty() {
        bail!(
            "No source or locked item named '{target}'. Run `librarian status` to see configured sources and items."
        );
    }

    if wants_command {
        let cmd_matches: Vec<_> = matches
            .iter()
            .copied()
            .filter(|(_, a)| a.kind == ArtifactKind::Command)
            .collect();
        if !cmd_matches.is_empty() {
            matches = cmd_matches;
        }
    }

    let mut distinct_sources: Vec<&str> = matches.iter().map(|(s, _)| s.name.as_str()).collect();
    distinct_sources.sort_unstable();
    distinct_sources.dedup();
    if distinct_sources.len() > 1 {
        let choices: Vec<String> = distinct_sources
            .iter()
            .map(|s| format!("{s}:{name}"))
            .collect();
        bail!(
            "'{target}' matches multiple sources; qualify it as one of: {}",
            choices.join(", ")
        );
    }

    matches.sort_by_key(|(_, a)| a.kind);
    let (src, art) = matches[0];
    if src.is_local() {
        let local_path = if art.rel_path == "." {
            paths.source_dir(src)
        } else {
            paths.source_dir(src).join(&art.rel_path)
        };
        bail!(
            "{} '{}' comes from local source '{}'; edit {} directly",
            art.kind,
            art.name,
            src.name,
            local_path.display()
        );
    }

    Ok((src, Some(art)))
}

pub fn add_worktree(
    paths: &LibrarianPaths,
    config: &Config,
    lock: &Lockfile,
    target: &str,
    branch: &str,
    base: Option<&str>,
    custom_path: Option<&str>,
) -> Result<WorktreeCreated> {
    let (src, item) = resolve_target(paths, config, lock, target)?;
    git::validate_branch_name(branch)?;

    if src.is_milestone() {
        bail!(
            "Source '{}' comes from Milestone, not from a git repo, so it has no worktrees; edit the skill in the repo the team keeps it in",
            src.name
        );
    }
    let repo_dir = paths.source_dir(src);
    git::ensure_cloned(&src.repo, &repo_dir)?;
    git::fetch_origin(&repo_dir)?;

    let base_ref = git::resolve_latest_ref(&repo_dir, base.or(src.git_ref.as_deref()));

    let dest = match custom_path {
        Some(raw) => resolve_cli_path(paths, raw)?,
        None => paths.worktree_dir(&src.name, &sanitize_branch_dir(branch)),
    };
    if dest.exists() {
        bail!(
            "Worktree destination already exists: {} (pass --path to choose another folder, or remove it with `librarian worktree remove`)",
            dest.display()
        );
    }

    let head = git::worktree_add(&repo_dir, &dest, branch, &base_ref)?;
    let canon_dest = canonicalize(&dest).unwrap_or(dest);

    let (item_kind, item_name, item_path) = match item {
        Some(art) => {
            let p = if art.rel_path == "." {
                canon_dest.clone()
            } else {
                canon_dest.join(&art.rel_path)
            };
            (Some(art.kind), Some(art.name.clone()), Some(p))
        }
        None => (None, None, None),
    };

    Ok(WorktreeCreated {
        source: src.name.clone(),
        repo: src.origin(),
        branch: branch.to_string(),
        base: base_ref,
        path: canon_dest,
        head,
        item_kind,
        item_name,
        item_path,
    })
}

fn paths_equal(a: &Path, b: &Path) -> bool {
    match (canonicalize(a), canonicalize(b)) {
        (Ok(ca), Ok(cb)) => ca == cb,
        _ => a == b,
    }
}

pub fn list_worktrees(
    paths: &LibrarianPaths,
    config: &Config,
    source_filter: Option<&str>,
) -> Result<Vec<WorktreeRecord>> {
    if let Some(name) = source_filter {
        let Some(src) = config.sources.iter().find(|s| s.name == name) else {
            bail!("Unknown source '{}' in librarian.toml", name);
        };
        if src.is_local() {
            bail!("Source '{}' is a local directory and has no git worktrees", name);
        }
    }

    let mut out = Vec::new();
    for src in config.sources.iter().filter(|s| !s.is_local()) {
        if let Some(filter) = source_filter
            && src.name != filter
        {
            continue;
        }
        let repo_dir = paths.source_dir(src);
        if !git::is_repo(&repo_dir) {
            continue;
        }
        for entry in git::worktree_list(&repo_dir)? {
            if paths_equal(&entry.path, &repo_dir) {
                continue;
            }
            out.push(WorktreeRecord {
                source: src.name.clone(),
                repo: src.origin(),
                path: canonicalize(&entry.path).unwrap_or(entry.path),
                branch: entry.branch,
                head: entry.head,
                prunable: entry.prunable,
            });
        }
    }
    Ok(out)
}

pub fn remove_worktree(
    paths: &LibrarianPaths,
    config: &Config,
    target: &str,
    force: bool,
) -> Result<WorktreeRemoved> {
    let all = list_worktrees(paths, config, None)?;
    if all.is_empty() {
        bail!("No active worktrees found");
    }

    let trimmed = target.trim();
    let candidate_path = resolve_cli_path(paths, trimmed).ok();

    let mut matches: Vec<&WorktreeRecord> = all
        .iter()
        .filter(|w| {
            candidate_path
                .as_deref()
                .is_some_and(|p| paths_equal(p, &w.path))
                || w.path == Path::new(trimmed)
        })
        .collect();

    if matches.is_empty() {
        let (src_qual, branch_want) = match trimmed.split_once(':') {
            Some((s, b)) => (Some(s), b),
            None => (None, trimmed),
        };
        matches = all
            .iter()
            .filter(|w| {
                src_qual.is_none_or(|s| w.source == s)
                    && w.branch.as_deref() == Some(branch_want)
            })
            .collect();
    }

    if matches.is_empty() {
        bail!(
            "No worktree matching '{target}'. Run `librarian worktree list` to see active worktrees."
        );
    }
    if matches.len() > 1 {
        let choices: Vec<String> = matches
            .iter()
            .map(|w| match &w.branch {
                Some(b) => format!("{}:{b} ({})", w.source, w.path.display()),
                None => w.path.display().to_string(),
            })
            .collect();
        bail!(
            "'{target}' matches multiple worktrees; specify one of: {}",
            choices.join(", ")
        );
    }

    let chosen = matches[0].clone();
    let src = config
        .sources
        .iter()
        .find(|s| s.name == chosen.source)
        .with_context(|| format!("Source '{}' no longer in librarian.toml", chosen.source))?;
    let repo_dir = paths.source_dir(src);

    git::worktree_remove(&repo_dir, &chosen.path, force, chosen.prunable)?;

    // Clean up an empty source folder under ~/.local/share/librarian/worktrees/<source>.
    let source_wt_dir = paths.worktrees_dir().join(&chosen.source);
    if source_wt_dir.is_dir()
        && fs::read_dir(&source_wt_dir)
            .map(|mut d| d.next().is_none())
            .unwrap_or(false)
    {
        let _ = fs::remove_dir(&source_wt_dir);
    }

    Ok(WorktreeRemoved {
        source: chosen.source,
        path: chosen.path,
        branch: chosen.branch,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sanitizes_branch_names_for_directories() {
        assert_eq!(sanitize_branch_dir("papercut/fix-review"), "papercut-fix-review");
        assert_eq!(sanitize_branch_dir("feat/foo/bar"), "feat-foo-bar");
        assert_eq!(sanitize_branch_dir(".."), "branch");
        assert_eq!(sanitize_branch_dir("///"), "branch");
        assert_eq!(sanitize_branch_dir("v1.2.3"), "v1.2.3");
    }
}
