use anyhow::{Context, Result, bail};
use chrono::Utc;
use serde::Serialize;
use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::Path;
use walkdir::WalkDir;

use crate::config::{ArtifactKind, Config, SourceConfig, Target};
use crate::discovery::discover_source;
use crate::git;
use crate::hash::{hash_bytes, hash_dir, hash_file, should_ignore_rel};
use crate::lock::{LockedArtifact, LockedSource, Lockfile};
use crate::paths::LibrarianPaths;
use crate::state::{InstalledRecord, MachineState};
use crate::translate::translate_command;

#[derive(Debug, Clone, Copy, Default)]
pub struct SyncOptions {
    pub dry_run: bool,
    pub force: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "kebab-case")]
pub enum SyncActionKind {
    Installed,
    Updated,
    Adopted,
    Pruned,
    UpToDate,
    SkippedDrifted,
    SkippedUnmanaged,
    SkippedPruneDrifted,
}

#[derive(Debug, Clone, Serialize)]
pub struct SyncAction {
    pub action: SyncActionKind,
    pub target: Target,
    pub kind: ArtifactKind,
    pub name: String,
    pub source: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub detail: Option<String>,
}

#[derive(Debug, Clone, Serialize)]
pub struct SyncReport {
    pub dry_run: bool,
    pub actions: Vec<SyncAction>,
    pub warnings: Vec<String>,
}

impl SyncReport {
    pub fn count(&self, kind: SyncActionKind) -> usize {
        self.actions.iter().filter(|a| a.action == kind).count()
    }
}

struct DesiredItem<'a> {
    source_name: &'a str,
    commit: &'a str,
    artifact: &'a LockedArtifact,
    repo_dir: std::path::PathBuf,
}

/// Ensure every configured source is cloned and locked at either its pinned commit (`update_filter = None`)
/// or latest upstream (for sources matching `update_filter`).
pub fn resolve_sources(
    paths: &LibrarianPaths,
    config: &Config,
    lock: &mut Lockfile,
    update_sources: Option<&BTreeSet<String>>,
) -> Result<Vec<String>> {
    let mut warnings = Vec::new();

    // Remove stale lock entries for sources no longer in config
    let active_names: BTreeSet<&str> = config.sources.iter().map(|s| s.name.as_str()).collect();
    lock.sources.retain(|k, _| active_names.contains(k.as_str()));

    for source in &config.sources {
        let repo_dir = paths.source_repo_dir(&source.name);
        git::ensure_cloned(&source.repo, &repo_dir)
            .with_context(|| format!("Failed to clone source '{}'", source.name))?;

        let should_update = match update_sources {
            Some(filter) => filter.is_empty() || filter.contains(&source.name),
            None => !lock.sources.contains_key(&source.name),
        };

        let commit = if should_update {
            git::checkout_latest(&repo_dir, source.git_ref.as_deref())
                .with_context(|| format!("Failed to update source '{}'", source.name))?
        } else {
            let locked = &lock.sources[&source.name];
            git::checkout_commit(&repo_dir, &locked.commit).with_context(|| {
                format!(
                    "Failed to checkout pinned commit {} for '{}'",
                    locked.commit, source.name
                )
            })?;
            locked.commit.clone()
        };

        let discovered = discover_source(&repo_dir, source)?;
        warnings.extend(discovered.warnings);

        lock.sources.insert(
            source.name.clone(),
            LockedSource {
                repo: source.repo.clone(),
                commit,
                resolved_at: Utc::now(),
                artifacts: discovered.artifacts,
            },
        );
    }

    Ok(warnings)
}

pub fn run_sync(
    paths: &LibrarianPaths,
    config: &Config,
    lock: &Lockfile,
    state: &mut MachineState,
    opts: SyncOptions,
) -> Result<SyncReport> {
    let mut report = SyncReport {
        dry_run: opts.dry_run,
        actions: Vec::new(),
        warnings: Vec::new(),
    };

    // Build desired map keyed by (Target, ArtifactKind, Name) and detect collisions
    let mut desired: BTreeMap<(Target, ArtifactKind, String), DesiredItem<'_>> = BTreeMap::new();

    for source in &config.sources {
        let Some(locked_source) = lock.sources.get(&source.name) else {
            bail!(
                "Source '{}' is missing from librarian.lock. Run `librarian sync` or `librarian update`.",
                source.name
            );
        };
        let repo_dir = paths.source_repo_dir(&source.name);
        if !repo_dir.exists() {
            bail!(
                "Cached clone missing for '{}' at {}",
                source.name,
                repo_dir.display()
            );
        }

        let targets = source.effective_targets(&config.defaults);
        for artifact in &locked_source.artifacts {
            for &target in targets {
                if artifact.kind == ArtifactKind::Command
                    && paths.command_install_path(target, &artifact.name).is_none()
                {
                    continue;
                }
                let key = (target, artifact.kind, artifact.name.clone());
                if let Some(existing) = desired.get(&key) {
                    bail!(
                        "Name collision on {} {} '{}': provided by both '{}' and '{}'. Filter with `skills` or `targets` in librarian.toml.",
                        target,
                        artifact.kind,
                        artifact.name,
                        existing.source_name,
                        source.name
                    );
                }
                desired.insert(
                    key,
                    DesiredItem {
                        source_name: &source.name,
                        commit: &locked_source.commit,
                        artifact,
                        repo_dir: repo_dir.clone(),
                    },
                );
            }
        }
    }

    // 1. Install / update desired items
    for ((target, kind, name), item) in &desired {
        let action = sync_one(paths, *target, *kind, name, item, state, opts)?;
        report.actions.push(action);
    }

    // 2. Prune Librarian-owned items no longer in desired set
    let existing_keys: Vec<(Target, ArtifactKind, String, String, String)> = state
        .installed
        .values()
        .filter(|rec| !desired.contains_key(&(rec.target, rec.kind, rec.name.clone())))
        .map(|rec| {
            (
                rec.target,
                rec.kind,
                rec.name.clone(),
                rec.source.clone(),
                rec.installed_hash.clone(),
            )
        })
        .collect();

    for (target, kind, name, source_name, expected_hash) in existing_keys {
        let dest = match kind {
            ArtifactKind::Skill => Some(paths.skill_install_path(target, &name)),
            ArtifactKind::Command => paths.command_install_path(target, &name),
        };
        let Some(dest_path) = dest else {
            if !opts.dry_run {
                state.remove(target, kind, &name);
            }
            continue;
        };

        if !dest_path.exists() {
            if !opts.dry_run {
                state.remove(target, kind, &name);
            }
            continue;
        }

        let disk_hash = hash_installed(kind, &dest_path)?;
        if disk_hash != expected_hash && !opts.force {
            report.actions.push(SyncAction {
                action: SyncActionKind::SkippedPruneDrifted,
                target,
                kind,
                name,
                source: source_name,
                detail: Some("locally edited; pass --force to remove".to_string()),
            });
            continue;
        }

        if !opts.dry_run {
            remove_path(&dest_path)?;
            state.remove(target, kind, &name);
        }
        report.actions.push(SyncAction {
            action: SyncActionKind::Pruned,
            target,
            kind,
            name,
            source: source_name,
            detail: None,
        });
    }

    Ok(report)
}

fn sync_one(
    paths: &LibrarianPaths,
    target: Target,
    kind: ArtifactKind,
    name: &str,
    item: &DesiredItem<'_>,
    state: &mut MachineState,
    opts: SyncOptions,
) -> Result<SyncAction> {
    let src_path = if item.artifact.rel_path == "." {
        item.repo_dir.clone()
    } else {
        item.repo_dir.join(&item.artifact.rel_path)
    };

    match kind {
        ArtifactKind::Skill => {
            let dest_path = paths.skill_install_path(target, name);
            let expected_hash = item.artifact.source_hash.clone();
            let existing_rec = state.get(target, kind, name).cloned();

            if dest_path.exists() {
                let disk_hash = hash_dir(&dest_path)?;
                match existing_rec {
                    Some(rec) => {
                        if disk_hash != rec.installed_hash && !opts.force {
                            return Ok(SyncAction {
                                action: SyncActionKind::SkippedDrifted,
                                target,
                                kind,
                                name: name.to_string(),
                                source: item.source_name.to_string(),
                                detail: Some("locally modified; pass --force to overwrite".into()),
                            });
                        }
                        if disk_hash == expected_hash && rec.source_hash == expected_hash {
                            return Ok(SyncAction {
                                action: SyncActionKind::UpToDate,
                                target,
                                kind,
                                name: name.to_string(),
                                source: item.source_name.to_string(),
                                detail: None,
                            });
                        }
                        if !opts.dry_run {
                            copy_dir_clean(&src_path, &dest_path)?;
                            state.upsert(make_record(
                                target,
                                kind,
                                name,
                                item,
                                expected_hash,
                            ));
                        }
                        Ok(SyncAction {
                            action: SyncActionKind::Updated,
                            target,
                            kind,
                            name: name.to_string(),
                            source: item.source_name.to_string(),
                            detail: None,
                        })
                    }
                    None => {
                        if disk_hash == expected_hash {
                            if !opts.dry_run {
                                state.upsert(make_record(
                                    target,
                                    kind,
                                    name,
                                    item,
                                    expected_hash,
                                ));
                            }
                            return Ok(SyncAction {
                                action: SyncActionKind::Adopted,
                                target,
                                kind,
                                name: name.to_string(),
                                source: item.source_name.to_string(),
                                detail: Some("identical content adopted".into()),
                            });
                        }
                        if !opts.force {
                            return Ok(SyncAction {
                                action: SyncActionKind::SkippedUnmanaged,
                                target,
                                kind,
                                name: name.to_string(),
                                source: item.source_name.to_string(),
                                detail: Some(
                                    "unmanaged files differ; pass --force to overwrite".into(),
                                ),
                            });
                        }
                        if !opts.dry_run {
                            copy_dir_clean(&src_path, &dest_path)?;
                            state.upsert(make_record(
                                target,
                                kind,
                                name,
                                item,
                                expected_hash,
                            ));
                        }
                        Ok(SyncAction {
                            action: SyncActionKind::Updated,
                            target,
                            kind,
                            name: name.to_string(),
                            source: item.source_name.to_string(),
                            detail: Some("overwrote unmanaged with --force".into()),
                        })
                    }
                }
            } else {
                if !opts.dry_run {
                    copy_dir_clean(&src_path, &dest_path)?;
                    state.upsert(make_record(target, kind, name, item, expected_hash));
                }
                Ok(SyncAction {
                    action: SyncActionKind::Installed,
                    target,
                    kind,
                    name: name.to_string(),
                    source: item.source_name.to_string(),
                    detail: None,
                })
            }
        }
        ArtifactKind::Command => {
            let dest_path = paths
                .command_install_path(target, name)
                .with_context(|| format!("Target {target} does not support commands"))?;
            let raw_md = fs::read_to_string(&src_path)
                .with_context(|| format!("Failed to read command {}", src_path.display()))?;
            let rendered = translate_command(&raw_md, item.artifact.plugin.as_deref(), target)?;
            let expected_hash = hash_bytes(rendered.as_bytes());
            let existing_rec = state.get(target, kind, name).cloned();

            if dest_path.exists() {
                let disk_hash = hash_file(&dest_path)?;
                match existing_rec {
                    Some(rec) => {
                        if disk_hash != rec.installed_hash && !opts.force {
                            return Ok(SyncAction {
                                action: SyncActionKind::SkippedDrifted,
                                target,
                                kind,
                                name: name.to_string(),
                                source: item.source_name.to_string(),
                                detail: Some("locally modified; pass --force to overwrite".into()),
                            });
                        }
                        if disk_hash == expected_hash && rec.source_hash == item.artifact.source_hash
                        {
                            return Ok(SyncAction {
                                action: SyncActionKind::UpToDate,
                                target,
                                kind,
                                name: name.to_string(),
                                source: item.source_name.to_string(),
                                detail: None,
                            });
                        }
                        if !opts.dry_run {
                            write_file_clean(&dest_path, rendered.as_bytes())?;
                            state.upsert(make_record(target, kind, name, item, expected_hash));
                        }
                        Ok(SyncAction {
                            action: SyncActionKind::Updated,
                            target,
                            kind,
                            name: name.to_string(),
                            source: item.source_name.to_string(),
                            detail: None,
                        })
                    }
                    None => {
                        if disk_hash == expected_hash {
                            if !opts.dry_run {
                                state.upsert(make_record(target, kind, name, item, expected_hash));
                            }
                            return Ok(SyncAction {
                                action: SyncActionKind::Adopted,
                                target,
                                kind,
                                name: name.to_string(),
                                source: item.source_name.to_string(),
                                detail: Some("identical content adopted".into()),
                            });
                        }
                        if !opts.force {
                            return Ok(SyncAction {
                                action: SyncActionKind::SkippedUnmanaged,
                                target,
                                kind,
                                name: name.to_string(),
                                source: item.source_name.to_string(),
                                detail: Some(
                                    "unmanaged file differs; pass --force to overwrite".into(),
                                ),
                            });
                        }
                        if !opts.dry_run {
                            write_file_clean(&dest_path, rendered.as_bytes())?;
                            state.upsert(make_record(target, kind, name, item, expected_hash));
                        }
                        Ok(SyncAction {
                            action: SyncActionKind::Updated,
                            target,
                            kind,
                            name: name.to_string(),
                            source: item.source_name.to_string(),
                            detail: Some("overwrote unmanaged with --force".into()),
                        })
                    }
                }
            } else {
                if !opts.dry_run {
                    write_file_clean(&dest_path, rendered.as_bytes())?;
                    state.upsert(make_record(target, kind, name, item, expected_hash));
                }
                Ok(SyncAction {
                    action: SyncActionKind::Installed,
                    target,
                    kind,
                    name: name.to_string(),
                    source: item.source_name.to_string(),
                    detail: None,
                })
            }
        }
    }
}

fn make_record(
    target: Target,
    kind: ArtifactKind,
    name: &str,
    item: &DesiredItem<'_>,
    installed_hash: String,
) -> InstalledRecord {
    InstalledRecord {
        target,
        kind,
        name: name.to_string(),
        source: item.source_name.to_string(),
        plugin: item.artifact.plugin.clone(),
        commit: item.commit.to_string(),
        version: item.artifact.version.clone(),
        source_hash: item.artifact.source_hash.clone(),
        installed_hash,
        synced_at: Utc::now(),
    }
}

fn hash_installed(kind: ArtifactKind, path: &Path) -> Result<String> {
    match kind {
        ArtifactKind::Skill => hash_dir(path),
        ArtifactKind::Command => hash_file(path),
    }
}

fn remove_path(path: &Path) -> Result<()> {
    let meta = fs::symlink_metadata(path)?;
    if meta.is_dir() {
        fs::remove_dir_all(path)?;
    } else {
        fs::remove_file(path)?;
    }
    Ok(())
}

fn write_file_clean(dest: &Path, bytes: &[u8]) -> Result<()> {
    if let Some(parent) = dest.parent() {
        fs::create_dir_all(parent)?;
    }
    if dest.exists() || fs::symlink_metadata(dest).is_ok() {
        remove_path(dest)?;
    }
    fs::write(dest, bytes).with_context(|| format!("Failed to write {}", dest.display()))?;
    Ok(())
}

fn copy_dir_clean(src: &Path, dest: &Path) -> Result<()> {
    let parent = dest
        .parent()
        .with_context(|| format!("No parent dir for {}", dest.display()))?;
    fs::create_dir_all(parent)?;

    let name = dest
        .file_name()
        .map(|n| n.to_string_lossy().to_string())
        .unwrap_or_else(|| "skill".to_string());
    let staging = parent.join(format!(".librarian-tmp-{name}-{}", std::process::id()));
    if staging.exists() {
        fs::remove_dir_all(&staging)?;
    }
    fs::create_dir_all(&staging)?;

    let copy_result: Result<()> = (|| {
        for entry in WalkDir::new(src).follow_links(false) {
            let entry = entry?;
            let path = entry.path();
            if path == src {
                continue;
            }
            let rel = path.strip_prefix(src)?;
            if should_ignore_rel(rel) {
                continue;
            }
            let out_path = staging.join(rel);
            if entry.file_type().is_dir() {
                fs::create_dir_all(&out_path)?;
            } else if entry.file_type().is_file() {
                if let Some(p) = out_path.parent() {
                    fs::create_dir_all(p)?;
                }
                fs::copy(path, &out_path)?;
            }
        }
        Ok(())
    })();

    if let Err(err) = copy_result {
        let _ = fs::remove_dir_all(&staging);
        return Err(err);
    }

    if dest.exists() || fs::symlink_metadata(dest).is_ok() {
        remove_path(dest)?;
    }
    fs::rename(&staging, dest)
        .with_context(|| format!("Failed to install {} -> {}", staging.display(), dest.display()))?;
    Ok(())
}

/// Remove a source from config and return true if it existed.
pub fn remove_source_from_config(config: &mut Config, name: &str) -> bool {
    let before = config.sources.len();
    config.sources.retain(|s| s.name != name);
    config.sources.len() != before
}

pub fn add_source_to_config(config: &mut Config, source: SourceConfig) -> Result<()> {
    if config.sources.iter().any(|s| s.name == source.name) {
        bail!(
            "Source '{}' already exists in librarian.toml. Pass --name to pick another name.",
            source.name
        );
    }
    config.sources.push(source);
    Ok(())
}
