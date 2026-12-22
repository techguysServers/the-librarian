use anyhow::{Result, bail};
use chrono::{Duration, Utc};
use serde::Serialize;
use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::Path;

use crate::claude_plugins::{ClaudePluginIndex, marketplace_repos};
use crate::config::{ArtifactKind, Config, LOCAL_COMMIT, Target, normalize_repo_url};
use crate::frontmatter::parse_markdown;
use crate::git;
use crate::hash::{hash_bytes, hash_path, short_hash};
use crate::lock::Lockfile;
use crate::paths::{LibrarianPaths, RuleDest};
use crate::rules;
use crate::state::MachineState;
use crate::sync::{RULES_BLOCK, SkippedItem, plan_desired};
use crate::team_skills;
use crate::usage::normalize_remote;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "kebab-case")]
pub enum CellState {
    Synced,
    Outdated,
    Drifted,
    Missing,
    /// Present but not installed by the Librarian, on a target the source does not install to.
    Unmanaged,
    /// The source installs here, but an unmanaged copy with different content is in the way.
    Conflict,
    Duplicate,
    Plugin,
    PluginDiff,
    /// The tool has no documented global rules file; paste `librarian rules` output by hand.
    Manual,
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
    pub local: bool,
    pub artifact_count: usize,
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
    /// When Claude's native plugin differs from the lock: is the plugin the newer side?
    #[serde(skip_serializing_if = "Option::is_none")]
    pub plugin_newer: Option<bool>,
    /// The repo Claude's native plugin comes from (`owner/name`), when it is not this row's source:
    /// neither side is ahead of the other, and no librarian command brings them level.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub plugin_repo: Option<String>,
}

#[derive(Debug, Clone, Serialize)]
pub struct UnmanagedSummary {
    pub target: Target,
    pub skills: Vec<String>,
    pub commands: Vec<String>,
    pub rules: Vec<String>,
}

#[derive(Debug, Clone, Serialize)]
pub struct StatusReport {
    pub targets: Vec<Target>,
    pub sources: Vec<SourceSummary>,
    pub rows: Vec<ArtifactRow>,
    pub unmanaged: Vec<UnmanagedSummary>,
}

impl StatusReport {
    /// Things a person should act on. Used by `status --check` (non-zero exit when not empty).
    pub fn problems(&self) -> Vec<String> {
        let mut out = Vec::new();
        for s in &self.sources {
            if s.upstream_outdated {
                out.push(format!("source '{}' has upstream updates (`librarian update`)", s.name));
            }
            if let Some(err) = &s.remote_error {
                out.push(format!("source '{}': remote check failed: {err}", s.name));
            }
            if s.locked_commit.is_some() && s.artifact_count == 0 {
                out.push(format!("source '{}' provides nothing to install", s.name));
            }
        }
        for row in &self.rows {
            for (target, cell) in &row.cells {
                let what = match cell.state {
                    CellState::Drifted => "edited locally (sync will not overwrite it)",
                    CellState::Missing => "missing (run `librarian sync`)",
                    CellState::Outdated => "outdated (run `librarian sync`)",
                    CellState::Conflict => "blocked by an unmanaged copy (`librarian adopt` or `sync --force`)",
                    CellState::Duplicate => "loaded twice (native plugin and a local copy)",
                    // Two repos, each up to date with its own: nothing to act on.
                    CellState::PluginDiff if row.plugin_repo.is_some() => continue,
                    CellState::PluginDiff => match row.plugin_newer {
                        Some(true) => "Claude's native plugin is newer than librarian.lock (run `librarian update`)",
                        Some(false) => "Claude's native plugin is older than librarian.lock (update it in Claude Code with /plugin)",
                        None => "differs between Claude's native plugin and librarian.lock",
                    },
                    _ => continue,
                };
                out.push(format!("{} '{}' on {target}: {what}", row.kind, row.name));
            }
        }
        out
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RemoteCheck {
    Off,
    Always,
    Ttl(Duration),
}

/// Parse a short human duration (`30s`, `15m`, `4h`, `1d`, or `0`).
pub fn parse_duration(raw: &str) -> Result<Duration> {
    let s = raw.trim();
    if s.is_empty() {
        bail!("invalid duration '{raw}': expected a number followed by s, m, h, or d (e.g. 30m, 4h, 1d)");
    }
    if s == "0" {
        return Ok(Duration::zero());
    }
    let split = s.len().saturating_sub(1);
    let (num_str, unit) = s.split_at(split);
    let n: i64 = num_str.parse().map_err(|_| {
        anyhow::anyhow!(
            "invalid duration '{raw}': expected a number followed by s, m, h, or d (e.g. 30m, 4h, 1d)"
        )
    })?;
    if n < 0 {
        bail!("invalid duration '{raw}': duration must not be negative");
    }
    match unit {
        "s" | "S" => Duration::try_seconds(n),
        "m" | "M" => Duration::try_minutes(n),
        "h" | "H" => Duration::try_hours(n),
        "d" | "D" => Duration::try_days(n),
        _ => bail!(
            "invalid duration '{raw}': unknown unit '{unit}' (use s, m, h, or d, e.g. 30m, 4h, 1d)"
        ),
    }
    .ok_or_else(|| anyhow::anyhow!("invalid duration '{raw}': value out of range"))
}

pub fn build_status(
    paths: &LibrarianPaths,
    config: &Config,
    lock: &Lockfile,
    state: &MachineState,
    check_remote: bool,
    include_unmanaged_rows: bool,
) -> Result<StatusReport> {
    let mut state_copy = state.clone();
    let mode = if check_remote { RemoteCheck::Always } else { RemoteCheck::Off };
    let (report, _) =
        build_status_with_remote(paths, config, lock, &mut state_copy, mode, include_unmanaged_rows)?;
    Ok(report)
}

pub fn build_status_with_remote(
    paths: &LibrarianPaths,
    config: &Config,
    lock: &Lockfile,
    state: &mut MachineState,
    remote: RemoteCheck,
    include_unmanaged_rows: bool,
) -> Result<(StatusReport, bool)> {
    let mut targets = config.active_targets();
    if !targets.contains(&Target::Agents) && paths.target_skills_dir(Target::Agents).is_dir() {
        // ~/.agents/skills is read by Codex and Gemini CLI, so show it even when unconfigured.
        targets.push(Target::Agents);
    }
    let plan = plan_desired(paths, config, lock).ok();
    let claude_plugins = ClaudePluginIndex::scan(&paths.claude_installed_plugins_file());
    let now = Utc::now();
    let mut cache_dirty = false;

    // 1. Source summaries (with optional remote check or TTL cache)
    let mut sources = Vec::new();
    for src in &config.sources {
        let locked = lock.sources.get(&src.name);
        let locked_commit = locked.map(|l| l.commit.clone());
        let artifact_count = locked.map(|l| l.artifacts.len()).unwrap_or(0);
        let (remote_commit, remote_error) = if remote != RemoteCheck::Off && !src.is_local() {
            let cached = match remote {
                RemoteCheck::Ttl(ttl) => state
                    .fresh_remote_commit(&src.name, &src.repo, src.git_ref.as_deref(), ttl, now)
                    .map(str::to_string)
                    .filter(|c| match locked_commit.as_deref() {
                        // If the lockfile moved ahead of the cached remote commit, refresh instead
                        // of falsely reporting an upstream update.
                        Some(l) if l != c => {
                            // Milestone's versions have no history to compare.
                            !src.is_milestone() && git::is_newer_commit(&paths.source_dir(src), c, l) != Some(true)
                        }
                        _ => true,
                    }),
                _ => None,
            };
            if let Some(sha) = cached {
                (Some(sha), None)
            } else {
                let latest = if src.is_milestone() {
                    team_skills::current_version(paths, &config.usage)
                } else {
                    git::remote_head_commit(&src.repo, src.git_ref.as_deref())
                };
                match latest {
                    Ok(sha) => {
                        state.set_remote_commit(
                            &src.name,
                            &src.repo,
                            src.git_ref.as_deref(),
                            &sha,
                            now,
                        );
                        cache_dirty = true;
                        (Some(sha), None)
                    }
                    Err(e) => (None, Some(e.to_string())),
                }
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
            repo: src.origin(),
            local: src.is_local(),
            artifact_count,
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
                // A skill is available to a CLI when any target of the source installs into the
                // folder that CLI's skills live in (codex and agents share ~/.agents/skills).
                let home = if artifact.kind == ArtifactKind::Skill {
                    target.skill_home()
                } else {
                    target
                };
                let is_targeted = if artifact.kind == ArtifactKind::Skill {
                    src_targets.iter().any(|t| t.skill_home() == home)
                } else {
                    src_targets.contains(&target)
                        && !(artifact.kind == ArtifactKind::Command
                            && paths.command_install_path(target, &artifact.name).is_none())
                };
                // `sync` installs no Claude copy of an item Claude's native plugin provides.
                let is_targeted = is_targeted
                    && !(target == Target::Claude
                        && artifact.plugin.as_deref().is_some_and(|p| {
                            claude_plugins.provides(p, artifact.kind, &artifact.name).is_some()
                        }));

                if artifact.kind == ArtifactKind::Rule {
                    let cell = match paths.rule_dest(target, &artifact.name) {
                        _ if !is_targeted => not_targeted(),
                        RuleDest::Block(file) => inspect_block_rule(
                            &file,
                            target,
                            &artifact.name,
                            plan.as_ref().and_then(|p| p.block_sources_hash(target)),
                            state,
                        ),
                        RuleDest::Manual => TargetCell {
                            state: CellState::Manual,
                            detail: Some(format!("librarian rules --target {target}")),
                        },
                        RuleDest::Unsupported => not_targeted(),
                        RuleDest::File(_) => inspect_cell(
                            paths,
                            target,
                            artifact.kind,
                            &artifact.name,
                            &artifact.source_hash,
                            artifact.version.as_deref(),
                            &locked_src.commit,
                            true,
                            state,
                            &claude_plugins,
                        ),
                    };
                    cells.insert(target, cell);
                    continue;
                }

                let reason = plan
                    .as_ref()
                    .and_then(|p| p.skipped.get(&SkippedItem::new(home, &src.name, artifact)));
                if is_targeted && let Some(reason) = reason {
                    cells.insert(target, TargetCell { detail: Some(reason.clone()), ..not_targeted() });
                    continue;
                }

                let cell = inspect_cell(
                    paths,
                    home,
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
                commit: (locked_src.commit != LOCAL_COMMIT)
                    .then(|| short_hash(&locked_src.commit).to_string()),
                cells,
                plugin_newer: None,
                plugin_repo: None,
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
                let fs_exists = paths
                    .artifact_path(target, *kind, name)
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
                let fs_exists = paths
                    .artifact_path(target, *kind, name)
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
            plugin_newer: None,
            plugin_repo: None,
        });
    }

    // 4. Scan unmanaged items across targets
    let mut unmanaged = Vec::new();
    let mut unmanaged_index: BTreeMap<(ArtifactKind, String), BTreeSet<Target>> = BTreeMap::new();

    for &target in &targets {
        let mut skills = Vec::new();
        let mut disk_skills: Vec<String> = paths
            .skill_dirs(target)
            .iter()
            .flat_map(|d| list_disk_skills(d))
            .collect();
        disk_skills.sort();
        disk_skills.dedup();
        for name in disk_skills {
            if !known_items.contains(&(ArtifactKind::Skill, name.clone()))
                && !(target.command_is_skill()
                    && known_items.contains(&(ArtifactKind::Command, name.clone())))
            {
                skills.push(name.clone());
                unmanaged_index
                    .entry((ArtifactKind::Skill, name))
                    .or_default()
                    .insert(target);
            }
        }

        let mut commands = Vec::new();
        let cmd_dir = paths
            .target_commands_dir(target)
            .or_else(|| paths.legacy_commands_dir(target));
        if let Some(cmd_dir) = cmd_dir {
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

        let mut rules = Vec::new();
        if let Some(rules_dir) = paths.target_rules_dir(target) {
            for name in list_disk_commands(&rules_dir, "md") {
                if !known_items.contains(&(ArtifactKind::Rule, name.clone())) {
                    rules.push(name.clone());
                    unmanaged_index
                        .entry((ArtifactKind::Rule, name))
                        .or_default()
                        .insert(target);
                }
            }
        }

        if !skills.is_empty() || !commands.is_empty() || !rules.is_empty() {
            unmanaged.push(UnmanagedSummary {
                target,
                skills,
                commands,
                rules,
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
                plugin_newer: None,
                plugin_repo: None,
            });
        }
    }

    describe_plugin_differences(paths, config, lock, &claude_plugins, &mut rows);

    rows.sort_by(|a, b| {
        a.source
            .cmp(&b.source)
            .then_with(|| a.kind.cmp(&b.kind))
            .then_with(|| a.name.cmp(&b.name))
    });

    Ok((
        StatusReport {
            targets,
            sources,
            rows,
            unmanaged,
        },
        cache_dirty,
    ))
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
    let dest = paths.artifact_path(target, kind, name);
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

    let disk_hash = hash_path(&dest_path).ok();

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
        None => TargetCell {
            state: CellState::Conflict,
            detail: Some("unmanaged copy".to_string()),
        },
    }
}

/// For each Claude `plugin!` cell, work out which side is newer from the source's git history and
/// say it in plain words: "newer: 0.10.2 vs 0.10.1", "older: 0.20.0 vs 0.21.0",
/// "newer: 0.21.0, content differs" (same version number, different text).
/// A plugin from another repo than the source has no side: "from acme/other".
fn describe_plugin_differences(
    paths: &LibrarianPaths,
    config: &Config,
    lock: &Lockfile,
    plugins: &ClaudePluginIndex,
    rows: &mut [ArtifactRow],
) {
    let mut cache: BTreeMap<(String, String), Option<bool>> = BTreeMap::new();
    let marketplaces = marketplace_repos(&paths.claude_known_marketplaces_file());
    for row in rows.iter_mut() {
        if row.cells.get(&Target::Claude).map(|c| c.state) != Some(CellState::PluginDiff) {
            continue;
        }
        let (Some(src), Some(plugin_art)) = (
            config.sources.iter().find(|s| s.name == row.source),
            plugins.get(row.kind, &row.name),
        ) else {
            continue;
        };
        let Some(locked) = lock.sources.get(&src.name) else { continue };
        // A commit this source's clone has never seen is newer only if it comes from the same repo.
        // Milestone serves the marketplace's own skills, so a copy that differs is behind: a problem.
        let marketplace = plugin_art.plugin_id.split_once('@').and_then(|(_, m)| marketplaces.get(m));
        if let Some(repo) = marketplace
            && !src.is_local()
            && !src.is_milestone()
            && normalize_remote(&normalize_repo_url(&src.repo)).as_ref() != Some(repo)
            && !plugin_art.commit.as_deref().is_some_and(|c| git::has_commit(&paths.source_dir(src), c))
        {
            if let Some(cell) = row.cells.get_mut(&Target::Claude) {
                cell.detail = Some(format!("from {repo}"));
            }
            row.plugin_repo = Some(repo.clone());
            continue;
        }
        let newer = match plugin_art.commit.as_deref() {
            // A plugin's commit is its repo's; Milestone's versions are not in that history.
            Some(pc) if !src.is_local() && !src.is_milestone() => *cache
                .entry((src.name.clone(), pc.to_string()))
                .or_insert_with(|| git::is_newer_commit(&paths.source_dir(src), &locked.commit, pc)),
            _ => None,
        };
        let what = match (plugin_art.version.as_deref(), row.version.as_deref()) {
            (Some(p), Some(l)) if p != l => format!("{p} vs {l}"),
            (Some(p), Some(_)) => format!("{p}, content differs"),
            _ => format!(
                "{} vs {}",
                plugin_art.commit.as_deref().map(short_hash).unwrap_or("?"),
                short_hash(&locked.commit)
            ),
        };
        let detail = match newer {
            Some(true) => format!("newer: {what}"),
            Some(false) => format!("older: {what}"),
            None => what,
        };
        row.plugin_newer = newer;
        if let Some(cell) = row.cells.get_mut(&Target::Claude) {
            cell.detail = Some(detail);
        }
    }
}

fn not_targeted() -> TargetCell {
    TargetCell {
        state: CellState::NotTargeted,
        detail: None,
    }
}

fn inspect_block_rule(
    file: &Path,
    target: Target,
    name: &str,
    expected_sources_hash: Option<String>,
    state: &MachineState,
) -> TargetCell {
    let text = fs::read_to_string(file).ok();
    let block = text.as_deref().and_then(rules::extract_block);
    let rec = state.get(target, ArtifactKind::Rule, RULES_BLOCK);
    let cell = |state: CellState, detail: Option<&str>| TargetCell {
        state,
        detail: detail.map(str::to_string),
    };
    match (block, rec) {
        (None, _) => cell(CellState::Missing, None),
        (Some(_), None) => cell(CellState::Conflict, Some("unrecorded block")),
        (Some(block), Some(rec)) => {
            if hash_bytes(block.as_bytes()) != rec.installed_hash {
                cell(CellState::Drifted, Some("block edited locally"))
            } else if !block.contains(&rules::rule_marker(name))
                || expected_sources_hash.as_deref() != Some(rec.source_hash.as_str())
            {
                cell(CellState::Outdated, None)
            } else {
                cell(CellState::Synced, None)
            }
        }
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_human_durations() {
        assert_eq!(parse_duration("0").unwrap(), Duration::zero());
        assert_eq!(parse_duration("0s").unwrap(), Duration::zero());
        assert_eq!(parse_duration("30s").unwrap(), Duration::seconds(30));
        assert_eq!(parse_duration("15m").unwrap(), Duration::minutes(15));
        assert_eq!(parse_duration("4h").unwrap(), Duration::hours(4));
        assert_eq!(parse_duration("1d").unwrap(), Duration::days(1));
        assert!(parse_duration("").is_err());
        assert!(parse_duration("-5m").is_err());
        assert!(parse_duration("4w").is_err());
        assert!(parse_duration("abc").is_err());
    }
}
