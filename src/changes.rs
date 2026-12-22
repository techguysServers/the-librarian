//! What changed between two lockfiles: per artifact, added / removed / changed, with the upstream
//! commits that touched it. Shown by `update` and `diff` so prompt changes are reviewed before
//! (or right after) they reach every CLI.

use serde::Serialize;
use std::collections::{BTreeMap, BTreeSet};

use crate::config::{ArtifactKind, Config};
use crate::git;
use crate::lock::{LockedArtifact, Lockfile};
use crate::paths::LibrarianPaths;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum ChangeKind {
    Added,
    Removed,
    Changed,
}

#[derive(Debug, Clone, Serialize)]
pub struct ArtifactChange {
    pub change: ChangeKind,
    pub kind: ArtifactKind,
    pub name: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub plugin: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub from_version: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub to_version: Option<String>,
    /// `<short sha> <subject>` of upstream commits touching this artifact (none from Milestone,
    /// which sends each version without its history).
    pub commits: Vec<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub patch: Option<String>,
}

#[derive(Debug, Clone, Serialize)]
pub struct SourceChanges {
    pub source: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub from: Option<String>,
    pub to: String,
    pub items: Vec<ArtifactChange>,
}

pub fn compare_locks(
    paths: &LibrarianPaths,
    config: &Config,
    old: &Lockfile,
    new: &Lockfile,
    with_patch: bool,
) -> Vec<SourceChanges> {
    let mut out = Vec::new();
    for source in &config.sources {
        let Some(new_src) = new.sources.get(&source.name) else {
            continue;
        };
        let old_src = old.sources.get(&source.name);
        if let Some(o) = old_src
            && o.commit == new_src.commit
            && o.artifacts == new_src.artifacts
        {
            continue;
        }

        let repo_dir = paths.source_dir(source);
        let git_range = match old_src {
            Some(o) if !source.is_local() && o.commit != new_src.commit => {
                Some((o.commit.clone(), new_src.commit.clone()))
            }
            _ => None,
        };

        let index = |arts: &[LockedArtifact]| -> BTreeMap<(ArtifactKind, String), LockedArtifact> {
            arts.iter().map(|a| ((a.kind, a.name.clone()), a.clone())).collect()
        };
        let before = old_src.map(|o| index(&o.artifacts)).unwrap_or_default();
        let after = index(&new_src.artifacts);
        let keys: BTreeSet<&(ArtifactKind, String)> = before.keys().chain(after.keys()).collect();

        let mut items = Vec::new();
        for key in keys {
            let (b, a) = (before.get(key), after.get(key));
            let change = match (b, a) {
                (None, Some(_)) => ChangeKind::Added,
                (Some(_), None) => ChangeKind::Removed,
                (Some(b), Some(a)) if b.source_hash != a.source_hash => ChangeKind::Changed,
                _ => continue,
            };
            let mut rel_paths: Vec<&str> = Vec::new();
            for art in [b, a].into_iter().flatten() {
                if !rel_paths.contains(&art.rel_path.as_str()) {
                    rel_paths.push(&art.rel_path);
                }
            }
            let mut commits = Vec::new();
            let mut patch = None;
            if let Some((from, to)) = &git_range {
                for rel in rel_paths.iter().filter(|_| !source.is_milestone()) {
                    for line in git::log_subjects(&repo_dir, from, to, rel).unwrap_or_default() {
                        if !commits.contains(&line) {
                            commits.push(line);
                        }
                    }
                }
                if with_patch {
                    let diffs: Vec<String> = rel_paths
                        .iter()
                        .filter_map(|rel| git::diff_path(&repo_dir, from, to, rel).ok())
                        .filter(|d| !d.is_empty())
                        .collect();
                    if !diffs.is_empty() {
                        patch = Some(diffs.join("\n"));
                    }
                }
            }
            let any = a.or(b).expect("one side exists");
            items.push(ArtifactChange {
                change,
                kind: key.0,
                name: key.1.clone(),
                plugin: any.plugin.clone(),
                from_version: b.and_then(|x| x.version.clone()),
                to_version: a.and_then(|x| x.version.clone()),
                commits,
                patch,
            });
        }

        if !items.is_empty() || old_src.is_none_or(|o| o.commit != new_src.commit) {
            out.push(SourceChanges {
                source: source.name.clone(),
                from: old_src.map(|o| o.commit.clone()),
                to: new_src.commit.clone(),
                items,
            });
        }
    }
    out
}
