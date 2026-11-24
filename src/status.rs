use anyhow::Result;
use serde::Serialize;
use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::Path;

use crate::claude_plugins::ClaudePluginIndex;
use crate::config::{ArtifactKind, Config, Target};
use crate::frontmatter::parse_markdown;
use crate::git;
use crate::hash::{hash_dir, hash_file, short_hash};
use crate::lock::Lockfile;
use crate::paths::LibrarianPaths;
use crate::state::MachineState;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "kebab-case")]
pub enum CellState {
    Synced,
    Outdated,
    Drifted,
    Missing,
    Unmanaged,
    Duplicate,
    Plugin,
    PluginDiff,
    NotTargeted,
}

#[derive(Debug, Clone, Serialize)]
pub struct TargetCell {
    pub state: CellState,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub detail: Option<String>,
}

#[derive(Debug, Clone, Serialize)]
pub struct SourceSummary {
    pub name: String,
    pub repo: String,
    pub locked_commit: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub remote_commit: Option<String>,
    pub upstream_outdated: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub remote_error: Option<String>,
}

#[derive(Debug, Clone, Serialize)]
pub struct ArtifactRow {
    pub kind: ArtifactKind,
    pub name: String,
    pub source: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub plugin: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub version: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub commit: Option<String>,
    pub cells: BTreeMap<Target, TargetCell>,
}

#[derive(Debug, Clone, Serialize)]
pub struct UnmanagedSummary {
    pub target: Target,
    pub skills: Vec<String>,
    pub commands: Vec<String>,
}

#[derive(Debug, Clone, Serialize)]
pub struct StatusReport {
    pub targets: Vec<Target>,
    pub sources: Vec<SourceSummary>,
    pub rows: Vec<ArtifactRow>,
    pub unmanaged: Vec<UnmanagedSummary>,
}

pub fn build_status(
    paths: &LibrarianPaths,
    config: &Config,
    lock: &Lockfile,
    state: &MachineState,
    check_remote: bool,
    include_unmanaged_rows: bool,
) -> Result<StatusReport> {
    let targets = config.active_targets();
    let claude_plugins = ClaudePluginIndex::scan(&paths.claude_installed_plugins_file());

    // 1. Source summaries (with optional remote check)
    let mut sources = Vec::new();
    for src in &config.sources {
        let locked_commit = lock.sources.get(&src.name).map(|l| l.commit.clone());
        let (remote_commit, remote_error) = if check_remote {
            match git::remote_head_commit(&src.repo, src.git_ref.as_deref()) {
                Ok(sha) => (Some(sha), None),
                Err(e) => (None, Some(e.to_string())),
            }
        } else {
            (None, None)
        };
        let upstream_outdated = match (&locked_commit, &remote_commit) {
            (Some(l), Some(r)) => l != r,
            (None, Some(_)) => true,
            _ => false,
        };
        sources.push(SourceSummary {
            name: src.name.clone(),
            repo: src.repo.clone(),
            locked_commit,
            remote_commit,
            upstream_outdated,
            remote_error,
        });
    }

    // 2. Managed rows from lockfile
    let mut rows = Vec::new();
    let mut known_items: BTreeSet<(ArtifactKind, String)> = BTreeSet::new();

    for src in &config.sources {
        let Some(locked_src) = lock.sources.get(&src.name) else {
            continue;
        };
        let src_targets: BTreeSet<Target> =
            src.effective_targets(&config.defaults).iter().copied().collect();

        for artifact in &locked_src.artifacts {
            known_items.insert((artifact.kind, artifact.name.clone()));
            let mut cells = BTreeMap::new();

            for &target in &targets {
                let is_targeted = src_targets.contains(&target)
                    && !(artifact.kind == ArtifactKind::Command
                        && paths.command_install_path(target, &artifact.name).is_none());

                let cell = inspect_cell(
                    paths,
                    target,
                    artifact.kind,
                    &artifact.name,
                    &artifact.source_hash,
                    artifact.version.as_deref(),
                    &locked_src.commit,
                    is_targeted,
                    state,
                    &claude_plugins,
                );
                cells.insert(target, cell);
            }

            rows.push(ArtifactRow {
                kind: artifact.kind,
                name: artifact.name.clone(),
                source: src.name.clone(),
                plugin: artifact.plugin.clone(),
                version: artifact.version.clone(),
                commit: Some(short_hash(&locked_src.commit).to_string()),
                cells,
            });
        }
    }

    // 3. Claude plugin-only artifacts not in any configured source
    for ((kind, name), plugin_art) in &claude_plugins.artifacts {
        if known_items.contains(&(*kind, name.clone())) {
            continue;
        }
        known_items.insert((*kind, name.clone()));
        let mut cells = BTreeMap::new();
        for &target in &targets {
            if target == Target::Claude {
                let fs_exists = target_artifact_path(paths, target, *kind, name)
                    .map(|p| p.exists())
                    .unwrap_or(false);
                if fs_exists {
                    cells.insert(
                        target,
                        TargetCell {
                            state: CellState::Duplicate,
                            detail: Some(format!("plugin {} + local", plugin_art.plugin_id)),
                        },
                    );
                } else {
                    cells.insert(
                        target,
                        TargetCell {
                            state: CellState::Plugin,
                            detail: Some(plugin_art.plugin_id.clone()),
                        },
                    );
                }
            } else {
                let fs_exists = target_artifact_path(paths, target, *kind, name)
                    .map(|p| p.exists())
                    .unwrap_or(false);
                if fs_exists {
                    cells.insert(
                        target,
                        TargetCell {
                            state: CellState::Unmanaged,
                            detail: None,
                        },
                    );
                } else {
                    cells.insert(
                        target,
                        TargetCell {
                            state: CellState::NotTargeted,
                            detail: None,
                        },
                    );
                }
            }
        }
        rows.push(ArtifactRow {
            kind: *kind,
            name: name.clone(),
            source: format!("claude-plugin:{}", plugin_art.plugin_id),
            plugin: None,
            version: plugin_art.version.clone(),
            commit: plugin_art.commit.as_deref().map(|c| short_hash(c).to_string()),
            cells,
        });
    }

    // 4. Scan unmanaged items across targets
    let mut unmanaged = Vec::new();
    let mut unmanaged_index: BTreeMap<(ArtifactKind, String), BTreeSet<Target>> = BTreeMap::new();

    for &target in &targets {
        let mut skills = Vec::new();
        let skills_dir = paths.target_skills_dir(target);
        for name in list_disk_skills(&skills_dir) {
            if !known_items.contains(&(ArtifactKind::Skill, name.clone())) {
                skills.push(name.clone());
                unmanaged_index
                    .entry((ArtifactKind::Skill, name))
                    .or_default()
                    .insert(target);
            }
        }

        let mut commands = Vec::new();
        if let Some(cmd_dir) = paths.target_commands_dir(target) {
            let ext = if target == Target::Gemini { "toml" } else { "md" };
            for name in list_disk_commands(&cmd_dir, ext) {
                if !known_items.contains(&(ArtifactKind::Command, name.clone())) {
                    commands.push(name.clone());
                    unmanaged_index
                        .entry((ArtifactKind::Command, name))
                        .or_default()
                        .insert(target);
                }
            }
        }

        if !skills.is_empty() || !commands.is_empty() {
            unmanaged.push(UnmanagedSummary {
                target,
                skills,
                commands,
            });
        }
    }

    if include_unmanaged_rows {
        for ((kind, name), present_in) in unmanaged_index {
            let mut version = None;
            let mut cells = BTreeMap::new();
            for &target in &targets {
                if present_in.contains(&target) {
                    if version.is_none() && kind == ArtifactKind::Skill {
                        let skill_md = paths.skill_install_path(target, &name).join("SKILL.md");
                        version = fs::read_to_string(&skill_md)
                            .ok()
                            .and_then(|c| parse_markdown(&c).frontmatter.version);
                    }
                    cells.insert(
                        target,
                        TargetCell {
                            state: CellState::Unmanaged,
                            detail: None,
                        },
                    );
                } else {
                    cells.insert(
                        target,
                        TargetCell {
                            state: CellState::NotTargeted,
                            detail: None,
                        },
                    );
                }
            }
            rows.push(ArtifactRow {
                kind,
                name,
                source: "unmanaged".to_string(),
                plugin: None,
                version,
                commit: None,
                cells,
            });
        }
    }

    rows.sort_by(|a, b| {
        a.source
            .cmp(&b.source)
            .then_with(|| a.kind.cmp(&b.kind))
            .then_with(|| a.name.cmp(&b.name))
    });

    Ok(StatusReport {
        targets,
        sources,
        rows,
        unmanaged,
    })
}

#[allow(clippy::too_many_arguments)]
fn inspect_cell(
    paths: &LibrarianPaths,
    target: Target,
    kind: ArtifactKind,
    name: &str,
    locked_source_hash: &str,
    locked_version: Option<&str>,
    locked_commit: &str,
    is_targeted: bool,
    state: &MachineState,
    claude_plugins: &ClaudePluginIndex,
) -> TargetCell {
    let dest = target_artifact_path(paths, target, kind, name);
    let fs_exists = dest.as_ref().map(|p| p.exists()).unwrap_or(false);
    let plugin_match = if target == Target::Claude {
        claude_plugins.get(kind, name)
    } else {
        None
    };

    // Duplicate check for Claude (exists both in ~/.claude/skills|commands and native plugin cache)
    if let Some(plugin_art) = plugin_match {
        if fs_exists {
            return TargetCell {
                state: CellState::Duplicate,
                detail: Some(format!("plugin {} + local copy", plugin_art.plugin_id)),
            };
        }
        if !is_targeted {
            if plugin_art.content_hash == locked_source_hash {
                return TargetCell {
                    state: CellState::Plugin,
                    detail: plugin_art.version.clone(),
                };
            } else {
                let label = plugin_art
                    .version
                    .clone()
                    .or_else(|| plugin_art.commit.as_deref().map(|c| short_hash(c).to_string()))
                    .unwrap_or_else(|| "diff".to_string());
                let detail = if locked_version.is_some() {
                    format!("{label} vs {}", locked_version.unwrap_or(short_hash(locked_commit)))
                } else {
                    label
                };
                return TargetCell {
                    state: CellState::PluginDiff,
                    detail: Some(detail),
                };
            }
        }
    }

    if !is_targeted {
        if fs_exists {
            return TargetCell {
                state: CellState::Unmanaged,
                detail: None,
            };
        }
        return TargetCell {
            state: CellState::NotTargeted,
            detail: None,
        };
    }

    let Some(dest_path) = dest else {
        return TargetCell {
            state: CellState::NotTargeted,
            detail: None,
        };
    };

    if !fs_exists {
        return TargetCell {
            state: CellState::Missing,
            detail: None,
        };
    }

    let disk_hash = match kind {
        ArtifactKind::Skill => hash_dir(&dest_path).ok(),
        ArtifactKind::Command => hash_file(&dest_path).ok(),
    };

    match state.get(target, kind, name) {
        Some(rec) => {
            if disk_hash.as_deref() != Some(rec.installed_hash.as_str()) {
                return TargetCell {
                    state: CellState::Drifted,
                    detail: Some("edited locally".to_string()),
                };
            }
            if rec.source_hash != locked_source_hash {
                let installed_ver = rec
                    .version
                    .clone()
                    .unwrap_or_else(|| short_hash(&rec.commit).to_string());
                return TargetCell {
                    state: CellState::Outdated,
                    detail: Some(installed_ver),
                };
            }
            TargetCell {
                state: CellState::Synced,
                detail: None,
            }
        }
        None => {
            // If unmanaged on disk matches source hash for a skill, still report unmanaged until synced
            TargetCell {
                state: CellState::Unmanaged,
                detail: None,
            }
        }
    }
}

fn target_artifact_path(
    paths: &LibrarianPaths,
    target: Target,
    kind: ArtifactKind,
    name: &str,
) -> Option<std::path::PathBuf> {
    match kind {
        ArtifactKind::Skill => Some(paths.skill_install_path(target, name)),
        ArtifactKind::Command => paths.command_install_path(target, name),
    }
}

fn list_disk_skills(dir: &Path) -> Vec<String> {
    let Ok(entries) = fs::read_dir(dir) else {
        return Vec::new();
    };
    let mut out = Vec::new();
    for entry in entries.flatten() {
        let path = entry.path();
        if !path.is_dir() || !path.join("SKILL.md").is_file() {
            continue;
        }
        if let Some(name) = path.file_name().map(|n| n.to_string_lossy().to_string())
            && !name.starts_with('.')
        {
            out.push(name);
        }
    }
    out.sort();
    out
}

fn list_disk_commands(dir: &Path, ext: &str) -> Vec<String> {
    let Ok(entries) = fs::read_dir(dir) else {
        return Vec::new();
    };
    let mut out = Vec::new();
    for entry in entries.flatten() {
        let path = entry.path();
        if !path.is_file() || path.extension().and_then(|e| e.to_str()) != Some(ext) {
            continue;
        }
        if let Some(stem) = path.file_stem().map(|n| n.to_string_lossy().to_string())
            && !stem.starts_with('.')
        {
            out.push(stem);
        }
    }
    out.sort();
    out
}
