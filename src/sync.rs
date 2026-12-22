use anyhow::{Context, Result, bail};
use chrono::Utc;
use serde::Serialize;
use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::{Path, PathBuf};

use crate::changes::SourceChanges;
use crate::claude_plugins::ClaudePluginIndex;
use crate::config::{ArtifactKind, Config, LOCAL_COMMIT, SourceConfig, Target};
use crate::discovery::discover_source;
use crate::git;
use crate::hash::{hash_bytes, hash_path};
use crate::lock::{LockedArtifact, LockedSource, Lockfile};
use crate::paths::{LibrarianPaths, RuleDest};
use crate::refs::RefContext;
use crate::rules::{self, BlockRule};
use crate::state::{InstalledRecord, MachineState};
use crate::team_skills;
use crate::translate::{
    RenderedFile, render_rule_file, render_skill_dir, rendered_hash, translate_command,
};

/// State-record name for the managed rules block of a target (Codex AGENTS.md, Gemini GEMINI.md).
pub const RULES_BLOCK: &str = "@rules";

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
    /// What `update` pulled in, per source (empty for plain `sync`).
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub changes: Vec<SourceChanges>,
    /// Set by `sync`, `update` and `save` when Claude Code's settings block librarian or were
    /// never set up for it (`claude_settings::nudge`).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub claude_settings: Option<crate::claude_settings::Nudge>,
}

impl SyncReport {
    pub fn new(dry_run: bool) -> Self {
        Self {
            dry_run,
            actions: Vec::new(),
            warnings: Vec::new(),
            changes: Vec::new(),
            claude_settings: None,
        }
    }

    /// Items left alone because a copy was edited or is not ours (not counted in dry runs).
    pub fn skipped(&self) -> usize {
        if self.dry_run {
            return 0;
        }
        self.actions
            .iter()
            .filter(|a| {
                matches!(
                    a.action,
                    SyncActionKind::SkippedDrifted | SyncActionKind::SkippedUnmanaged | SyncActionKind::SkippedPruneDrifted
                )
            })
            .count()
    }

    pub fn count(&self, kind: SyncActionKind) -> usize {
        self.actions.iter().filter(|a| a.action == kind).count()
    }
}

pub struct DesiredItem<'a> {
    pub source_name: &'a str,
    pub commit: &'a str,
    pub artifact: &'a LockedArtifact,
    pub src_dir: PathBuf,
}

impl DesiredItem<'_> {
    pub fn src_path(&self) -> PathBuf {
        if self.artifact.rel_path == "." {
            self.src_dir.clone()
        } else {
            self.src_dir.join(&self.artifact.rel_path)
        }
    }
}

/// A rule that goes into a target's managed block.
#[derive(Debug, Clone)]
pub struct BlockRuleSource {
    pub name: String,
    pub source: String,
    pub source_hash: String,
    pub path: PathBuf,
}

/// Everything the lockfile says should be installed, per target.
pub struct Plan<'a> {
    pub items: BTreeMap<(Target, ArtifactKind, String), DesiredItem<'a>>,
    pub blocks: BTreeMap<Target, Vec<BlockRuleSource>>,
    /// Items left out of a CLI because another one has their name there, and why.
    pub skipped: BTreeMap<SkippedItem, String>,
}

#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
pub struct SkippedItem {
    pub source: String,
    pub kind: ArtifactKind,
    pub name: String,
    pub rel_path: String,
    pub plugin: Option<String>,
    pub target: Target,
}

impl SkippedItem {
    pub fn new(target: Target, source: &str, artifact: &LockedArtifact) -> Self {
        Self {
            source: source.to_string(),
            kind: artifact.kind,
            name: artifact.name.clone(),
            rel_path: artifact.rel_path.clone(),
            plugin: artifact.plugin.clone(),
            target,
        }
    }
}

impl Plan<'_> {
    /// One line per skipped item, naming the CLIs it is skipped for.
    fn skipped_warnings(&self) -> Vec<String> {
        let mut lines: BTreeMap<(String, &str), Vec<&str>> = BTreeMap::new();
        for (item, reason) in &self.skipped {
            let of = item.plugin.as_deref().unwrap_or(&item.source);
            let what = format!("{} '{}' of '{of}'", item.kind, item.name);
            lines.entry((what, reason)).or_default().push(item.target.as_str());
        }
        lines
            .into_iter()
            .map(|((what, reason), targets)| format!("{what} is not installed for {}: {reason}.", targets.join(", ")))
            .collect()
    }

    /// Hash of the rule sources that make up a target's block, if it has any.
    pub fn block_sources_hash(&self, target: Target) -> Option<String> {
        let rules = self.blocks.get(&target)?;
        Some(rules::sources_hash(
            &rules
                .iter()
                .map(|r| (r.name.clone(), r.source_hash.clone()))
                .collect::<Vec<_>>(),
        ))
    }
}

pub fn plan_desired<'a>(
    paths: &LibrarianPaths,
    config: &'a Config,
    lock: &'a Lockfile,
) -> Result<Plan<'a>> {
    let mut items: BTreeMap<(Target, ArtifactKind, String), DesiredItem<'a>> = BTreeMap::new();
    let mut blocks: BTreeMap<Target, Vec<BlockRuleSource>> = BTreeMap::new();
    let mut skipped = BTreeMap::new();
    // Claude Code loads its native plugins itself: an item one of them already provides gets no
    // copy in ~/.claude, so it loads once. Where the plugin is not installed (Claude Code cloud,
    // where organization plugins do not load), the copy is installed.
    let claude_plugins = ClaudePluginIndex::scan(&paths.claude_installed_plugins_file());

    for source in &config.sources {
        let Some(locked_source) = lock.sources.get(&source.name) else {
            bail!(
                "Source '{}' is missing from librarian.lock. Run `librarian sync` or `librarian update`.",
                source.name
            );
        };
        let src_dir = paths.source_dir(source);
        if !src_dir.exists() {
            bail!(
                "Source '{}' not found at {}",
                source.name,
                src_dir.display()
            );
        }

        for artifact in &locked_source.artifacts {
            for &target in source.effective_targets(&config.defaults) {
                if target == Target::Claude
                    && let Some(plugin) = artifact.plugin.as_deref()
                    && claude_plugins.provides(plugin, artifact.kind, &artifact.name).is_some()
                {
                    continue;
                }
                match artifact.kind {
                    ArtifactKind::Command
                        if paths.command_install_path(target, &artifact.name).is_none() =>
                    {
                        continue;
                    }
                    ArtifactKind::Rule => match paths.rule_dest(target, &artifact.name) {
                        RuleDest::File(_) => {}
                        RuleDest::Block(_) => {
                            let list = blocks.entry(target).or_default();
                            if let Some(existing) = list.iter().find(|r| r.name == artifact.name) {
                                bail!(
                                    "Name collision on {target} rule '{}': provided by both '{}' and '{}'.",
                                    artifact.name,
                                    existing.source,
                                    source.name
                                );
                            }
                            list.push(BlockRuleSource {
                                name: artifact.name.clone(),
                                source: source.name.clone(),
                                source_hash: artifact.source_hash.clone(),
                                path: src_dir.join(&artifact.rel_path),
                            });
                            continue;
                        }
                        RuleDest::Manual | RuleDest::Unsupported => continue,
                    },
                    _ => {}
                }
                // Skills are keyed by the folder that holds them, so `codex` and `agents` share one
                // install in ~/.agents/skills.
                let key_target = if artifact.kind == ArtifactKind::Skill {
                    target.skill_home()
                } else {
                    target
                };
                let key = (key_target, artifact.kind, artifact.name.clone());
                if let Some(existing) = items.get(&key) {
                    if existing.source_name == source.name {
                        // Two plugins of one source: the first one listed wins. (The same item twice
                        // is `codex` and `agents` sharing a folder.)
                        if existing.artifact.rel_path != artifact.rel_path {
                            let winner = existing.artifact.plugin.as_deref().unwrap_or(&source.name);
                            let reason = format!("'{winner}' has a {} with that name", artifact.kind);
                            skipped.insert(SkippedItem::new(key_target, &source.name, artifact), reason);
                        }
                        continue;
                    }
                    bail!(
                        "Name collision on {} {} '{}': provided by both '{}' and '{}'. Filter with `skills` or `targets` in librarian.toml.",
                        target,
                        artifact.kind,
                        artifact.name,
                        existing.source_name,
                        source.name
                    );
                }
                // Cursor gets commands as skills, so a skill and a command with one name would share
                // a folder there. The skill is kept.
                if key_target.command_is_skill() {
                    let other = |kind| (key_target, kind, artifact.name.clone());
                    let reason = || format!("the skill '{}' uses the same folder", artifact.name);
                    match artifact.kind {
                        ArtifactKind::Command if items.contains_key(&other(ArtifactKind::Skill)) => {
                            skipped.insert(SkippedItem::new(key_target, &source.name, artifact), reason());
                            continue;
                        }
                        ArtifactKind::Skill => {
                            if let Some(c) = items.remove(&other(ArtifactKind::Command)) {
                                skipped.insert(SkippedItem::new(key_target, c.source_name, c.artifact), reason());
                            }
                        }
                        _ => {}
                    }
                }
                items.insert(
                    key,
                    DesiredItem {
                        source_name: &source.name,
                        commit: &locked_source.commit,
                        artifact,
                        src_dir: src_dir.clone(),
                    },
                );
            }
        }
    }
    Ok(Plan { items, blocks, skipped })
}

/// Ensure every configured source is available and locked, either at its pinned commit
/// (`update_sources = None`) or at the latest upstream commit (sources matching the filter; an
/// empty filter means all). Local `path` sources are always re-read.
pub fn resolve_sources(
    paths: &LibrarianPaths,
    config: &Config,
    lock: &mut Lockfile,
    update_sources: Option<&BTreeSet<String>>,
) -> Result<Vec<String>> {
    let mut warnings = Vec::new();

    let active_names: BTreeSet<&str> = config.sources.iter().map(|s| s.name.as_str()).collect();
    lock.sources.retain(|k, _| active_names.contains(k.as_str()));

    for source in &config.sources {
        let src_dir = paths.source_dir(source);
        let commit = if source.is_local() {
            if !src_dir.is_dir() {
                bail!(
                    "Local source '{}' not found at {}",
                    source.name,
                    src_dir.display()
                );
            }
            // A folder that is there but cannot be listed (macOS guards ~/Documents) must not
            // read as an empty source, whose installed copies would be removed.
            std::fs::read_dir(&src_dir)
                .with_context(|| format!("Local source '{}' at {} cannot be read", source.name, src_dir.display()))?;
            LOCAL_COMMIT.to_string()
        } else if source.is_milestone() {
            let locked = lock.sources.get(&source.name).map(|l| l.commit.as_str());
            let locked = locked.filter(|_| !wants_update(source, lock, update_sources));
            team_skills::resolve(paths, &config.usage, &src_dir, locked)
                .with_context(|| format!("Failed to get source '{}' from Milestone", source.name))?
        } else {
            resolve_git_commit(source, &src_dir, lock, update_sources)?
        };

        let discovered = discover_source(&src_dir, source)?;
        warnings.extend(discovered.warnings);

        let origin = source.origin();
        // Keep the timestamp when nothing changed, so a no-op sync leaves librarian.lock
        // byte-identical (it is committed and shared between machines).
        let resolved_at = match lock.sources.get(&source.name) {
            Some(prev)
                if prev.commit == commit
                    && prev.repo == origin
                    && prev.artifacts == discovered.artifacts =>
            {
                prev.resolved_at
            }
            _ => Utc::now(),
        };

        lock.sources.insert(
            source.name.clone(),
            LockedSource {
                repo: origin,
                commit,
                resolved_at,
                artifacts: discovered.artifacts,
            },
        );
    }

    Ok(warnings)
}

/// Move this source to its latest version, instead of the locked one?
fn wants_update(source: &SourceConfig, lock: &Lockfile, update_sources: Option<&BTreeSet<String>>) -> bool {
    match update_sources {
        Some(filter) => filter.is_empty() || filter.contains(&source.name),
        None => !lock.sources.contains_key(&source.name),
    }
}

fn resolve_git_commit(
    source: &SourceConfig,
    repo_dir: &Path,
    lock: &Lockfile,
    update_sources: Option<&BTreeSet<String>>,
) -> Result<String> {
    let just_cloned = git::ensure_cloned(&source.repo, repo_dir)
        .with_context(|| format!("Failed to clone source '{}'", source.name))?;

    if wants_update(source, lock, update_sources) {
        return (if just_cloned { Ok(()) } else { git::fetch_origin(repo_dir) })
            .and_then(|()| git::checkout_fetched(repo_dir, source.git_ref.as_deref()))
            .with_context(|| format!("Failed to update source '{}'", source.name));
    }
    let locked = &lock.sources[&source.name];
    git::checkout_commit(repo_dir, &locked.commit).with_context(|| {
        format!(
            "Failed to checkout pinned commit {} for '{}'",
            locked.commit, source.name
        )
    })?;
    Ok(locked.commit.clone())
}

pub fn run_sync(
    paths: &LibrarianPaths,
    config: &Config,
    lock: &Lockfile,
    state: &mut MachineState,
    opts: SyncOptions,
) -> Result<SyncReport> {
    let ctx = RefContext::from_lock(lock);
    let plan = plan_desired(paths, config, lock)?;
    let mut report = SyncReport::new(opts.dry_run);
    report.warnings.extend(plan.skipped_warnings());
    hand_over_folders(&plan, state);

    for ((target, kind, name), item) in &plan.items {
        let action = sync_one(paths, *target, *kind, name, item, &ctx, state, opts)?;
        report.actions.push(action);
    }
    sync_rule_blocks(paths, &plan, &ctx, state, opts, &mut report)?;
    prune(paths, &plan, state, opts, &mut report)?;

    Ok(report)
}

/// Where a skill and a command share a folder, an item that changed from one to the other keeps
/// its record, so the copy we wrote is updated instead of looking unmanaged.
fn hand_over_folders(plan: &Plan<'_>, state: &mut MachineState) {
    for (target, kind, name) in plan.items.keys().filter(|(t, ..)| t.command_is_skill()) {
        let other = match kind {
            ArtifactKind::Skill => ArtifactKind::Command,
            ArtifactKind::Command => ArtifactKind::Skill,
            ArtifactKind::Rule => continue,
        };
        if state.get(*target, *kind, name).is_none()
            && let Some(rec) = state.get(*target, other, name).cloned()
        {
            state.remove(*target, other, name);
            state.upsert(InstalledRecord { kind: *kind, ..rec });
        }
    }
}

enum Payload {
    Dir(Vec<RenderedFile>),
    File(String),
}

impl Payload {
    fn hash(&self) -> String {
        match self {
            Payload::Dir(files) => rendered_hash(files),
            Payload::File(text) => hash_bytes(text.as_bytes()),
        }
    }

    fn write(&self, dest: &Path) -> Result<()> {
        match self {
            Payload::Dir(files) => write_dir_clean(files, dest),
            Payload::File(text) => write_file_clean(dest, text.as_bytes()),
        }
    }
}

#[derive(Debug, PartialEq, Eq)]
enum Decision {
    UpToDate,
    SkipDrifted,
    SkipUnmanaged,
    Adopt,
    Write(SyncActionKind, Option<&'static str>),
}

/// The one install decision shared by skills, commands, file rules and rule blocks.
///
/// * `disk`: hash of what is installed now (None when nothing is there)
/// * `expected`: hash of what we would install
/// * `raw_hash`: hash of the untranslated source, so an exact copy made by hand is adopted
fn decide(
    disk: Option<&str>,
    rec: Option<&InstalledRecord>,
    expected: &str,
    source_hash: &str,
    raw_hash: Option<&str>,
    force: bool,
) -> Decision {
    let Some(disk) = disk else {
        return Decision::Write(SyncActionKind::Installed, None);
    };
    match rec {
        Some(rec) => {
            if disk == expected {
                if rec.installed_hash == expected && rec.source_hash == source_hash {
                    Decision::UpToDate
                } else {
                    Decision::Adopt
                }
            } else if disk != rec.installed_hash && !force {
                Decision::SkipDrifted
            } else {
                Decision::Write(SyncActionKind::Updated, None)
            }
        }
        None => {
            if disk == expected {
                Decision::Adopt
            } else if raw_hash == Some(disk) {
                Decision::Write(
                    SyncActionKind::Updated,
                    Some("adopted identical copy and translated its references"),
                )
            } else if !force {
                Decision::SkipUnmanaged
            } else {
                Decision::Write(SyncActionKind::Updated, Some("overwrote unmanaged with --force"))
            }
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn sync_one(
    paths: &LibrarianPaths,
    target: Target,
    kind: ArtifactKind,
    name: &str,
    item: &DesiredItem<'_>,
    ctx: &RefContext,
    state: &mut MachineState,
    opts: SyncOptions,
) -> Result<SyncAction> {
    let src = item.src_path();
    let read = |p: &Path| {
        fs::read_to_string(p).with_context(|| format!("Failed to read {}", p.display()))
    };
    let (dest, payload, raw_hash) = match kind {
        ArtifactKind::Skill => (
            paths.skill_install_path(target, name),
            Payload::Dir(render_skill_dir(&src, ctx)?),
            Some(item.artifact.source_hash.as_str()),
        ),
        ArtifactKind::Command => {
            let dest = paths
                .command_install_path(target, name)
                .with_context(|| format!("Target {target} does not support commands"))?;
            let rendered = translate_command(name, &read(&src)?, ctx, target)?;
            let payload = if target.command_is_skill() {
                Payload::Dir(vec![RenderedFile {
                    rel: "SKILL.md".to_string(),
                    bytes: rendered.into_bytes(),
                    mode: None,
                }])
            } else {
                Payload::File(rendered)
            };
            (dest, payload, None)
        }
        ArtifactKind::Rule => (
            paths
                .artifact_path(target, kind, name)
                .with_context(|| format!("Target {target} does not install rules as files"))?,
            Payload::File(render_rule_file(&read(&src)?, ctx)),
            None,
        ),
    };

    let expected = payload.hash();
    let disk = installed_hash(&dest);
    let rec = state.get(target, kind, name).cloned();
    let decision = decide(
        disk.as_deref(),
        rec.as_ref(),
        &expected,
        &item.artifact.source_hash,
        raw_hash,
        opts.force,
    );

    let (action, detail, write, record) = match decision {
        Decision::UpToDate => (SyncActionKind::UpToDate, None, false, false),
        Decision::SkipDrifted => (
            SyncActionKind::SkippedDrifted,
            Some("locally modified; pass --force to overwrite"),
            false,
            false,
        ),
        Decision::SkipUnmanaged => (
            SyncActionKind::SkippedUnmanaged,
            Some("an unmanaged copy differs; `librarian adopt` keeps yours, --force overwrites it"),
            false,
            false,
        ),
        Decision::Adopt => (
            SyncActionKind::Adopted,
            Some("identical content adopted"),
            false,
            true,
        ),
        Decision::Write(kind, detail) => (kind, detail, true, true),
    };

    if !opts.dry_run {
        if write {
            payload.write(&dest)?;
        }
        // Clean up legacy command file (e.g. ~/.cursor/commands/<name>.md) once migrated to a skill,
        // as long as the old file was untouched since we wrote it (or --force was passed).
        if kind == ArtifactKind::Command
            && (write || record)
            && let Some(legacy) = paths.legacy_command_path(target, name)
            && fs::symlink_metadata(&legacy).is_ok()
        {
            let matches_old = rec.as_ref().is_some_and(|r| {
                installed_hash(&legacy).as_deref() == Some(r.installed_hash.as_str())
            });
            if matches_old || opts.force {
                remove_path(&legacy)?;
            }
        }
        if record {
            state.upsert(InstalledRecord {
                target,
                kind,
                name: name.to_string(),
                source: item.source_name.to_string(),
                plugin: item.artifact.plugin.clone(),
                commit: item.commit.to_string(),
                version: item.artifact.version.clone(),
                source_hash: item.artifact.source_hash.clone(),
                installed_hash: expected,
                synced_at: Utc::now(),
            });
        }
    }

    Ok(SyncAction {
        action,
        target,
        kind,
        name: name.to_string(),
        source: item.source_name.to_string(),
        detail: detail.map(str::to_string),
    })
}

/// Hash of whatever is installed at `dest`, or None when nothing is there.
fn installed_hash(dest: &Path) -> Option<String> {
    fs::symlink_metadata(dest).ok()?;
    Some(hash_path(dest).unwrap_or_else(|_| "unreadable".to_string()))
}

fn sync_rule_blocks(
    paths: &LibrarianPaths,
    plan: &Plan<'_>,
    ctx: &RefContext,
    state: &mut MachineState,
    opts: SyncOptions,
    report: &mut SyncReport,
) -> Result<()> {
    for target in Target::ALL {
        let RuleDest::Block(file) = paths.rule_dest(target, "") else {
            continue;
        };
        let desired = plan.blocks.get(&target).map(Vec::as_slice).unwrap_or(&[]);
        let rec = state.get(target, ArtifactKind::Rule, RULES_BLOCK).cloned();
        let text = fs::read_to_string(&file).ok();
        let disk_hash = text
            .as_deref()
            .and_then(rules::extract_block)
            .map(|b| hash_bytes(b.as_bytes()));
        let file_label = file.display().to_string();
        let mut push = |action: SyncActionKind, source: String, detail: Option<String>| {
            report.actions.push(SyncAction {
                action,
                target,
                kind: ArtifactKind::Rule,
                name: "block".to_string(),
                source,
                detail,
            });
        };

        if desired.is_empty() {
            let Some(rec) = rec else { continue };
            match (&text, disk_hash) {
                (Some(text), Some(hash)) => {
                    if hash != rec.installed_hash && !opts.force {
                        push(
                            SyncActionKind::SkippedPruneDrifted,
                            rec.source.clone(),
                            Some(format!("block in {file_label} edited locally; pass --force to remove")),
                        );
                        continue;
                    }
                    if !opts.dry_run {
                        let rest = rules::remove_block(text);
                        if rest.trim().is_empty() {
                            fs::remove_file(&file).with_context(|| format!("Failed to remove {file_label}"))?;
                        } else {
                            fs::write(&file, rest).with_context(|| format!("Failed to write {file_label}"))?;
                        }
                        state.remove(target, ArtifactKind::Rule, RULES_BLOCK);
                    }
                    push(SyncActionKind::Pruned, rec.source.clone(), Some(file_label.clone()));
                }
                _ => {
                    if !opts.dry_run {
                        state.remove(target, ArtifactKind::Rule, RULES_BLOCK);
                    }
                }
            }
            continue;
        }

        let mut raws = Vec::with_capacity(desired.len());
        for rule in desired {
            let raw = fs::read_to_string(&rule.path)
                .with_context(|| format!("Failed to read rule {}", rule.path.display()))?;
            raws.push((rule.name.as_str(), raw));
        }
        let block_rules: Vec<BlockRule<'_>> = raws
            .iter()
            .map(|(name, raw)| BlockRule { name, raw })
            .collect();
        let block = rules::render_block(&block_rules, ctx);
        let expected = hash_bytes(block.as_bytes());
        let sources_hash = plan.block_sources_hash(target).unwrap_or_default();
        let source_names: BTreeSet<&str> = desired.iter().map(|r| r.source.as_str()).collect();
        let source_label = source_names.into_iter().collect::<Vec<_>>().join(",");

        let decision = decide(
            disk_hash.as_deref(),
            rec.as_ref(),
            &expected,
            &sources_hash,
            None,
            opts.force,
        );
        let detail = format!("{} rule(s) in {file_label}", desired.len());
        let (action, write, record) = match decision {
            Decision::UpToDate => (SyncActionKind::UpToDate, false, false),
            Decision::SkipDrifted => (SyncActionKind::SkippedDrifted, false, false),
            Decision::SkipUnmanaged => (SyncActionKind::SkippedUnmanaged, false, false),
            Decision::Adopt => (SyncActionKind::Adopted, false, true),
            Decision::Write(kind, _) => (kind, true, true),
        };
        if !opts.dry_run {
            if write {
                if let Some(parent) = file.parent() {
                    create_dir_all(parent)?;
                }
                fs::write(&file, rules::upsert_block(text.as_deref(), &block))
                    .with_context(|| format!("Failed to write {file_label}"))?;
            }
            if record {
                state.upsert(InstalledRecord {
                    target,
                    kind: ArtifactKind::Rule,
                    name: RULES_BLOCK.to_string(),
                    source: source_label.clone(),
                    plugin: None,
                    commit: String::new(),
                    version: None,
                    source_hash: sources_hash,
                    installed_hash: expected,
                    synced_at: Utc::now(),
                });
            }
        }
        let detail = match action {
            SyncActionKind::SkippedDrifted => {
                format!("{detail}: block edited locally; pass --force to overwrite")
            }
            SyncActionKind::SkippedUnmanaged => {
                format!("{detail}: an unrecorded block differs; pass --force to overwrite")
            }
            _ => detail,
        };
        push(action, source_label, Some(detail));
    }
    Ok(())
}

fn prune(
    paths: &LibrarianPaths,
    plan: &Plan<'_>,
    state: &mut MachineState,
    opts: SyncOptions,
    report: &mut SyncReport,
) -> Result<()> {
    let stale: Vec<InstalledRecord> = state
        .installed
        .values()
        .filter(|r| {
            r.name != RULES_BLOCK && !plan.items.contains_key(&(r.target, r.kind, r.name.clone()))
        })
        .cloned()
        .collect();

    for rec in stale {
        let dest = paths
            .record_path(rec.target, rec.kind, &rec.name)
            .filter(|d| fs::symlink_metadata(d).is_ok())
            .or_else(|| {
                (rec.kind == ArtifactKind::Command)
                    .then(|| paths.legacy_command_path(rec.target, &rec.name))
                    .flatten()
                    .filter(|d| fs::symlink_metadata(d).is_ok())
            });
        let Some(dest) = dest else {
            if !opts.dry_run {
                state.remove(rec.target, rec.kind, &rec.name);
            }
            continue;
        };

        if installed_hash(&dest).as_deref() != Some(rec.installed_hash.as_str()) && !opts.force {
            report.actions.push(SyncAction {
                action: SyncActionKind::SkippedPruneDrifted,
                target: rec.target,
                kind: rec.kind,
                name: rec.name,
                source: rec.source,
                detail: Some("locally edited; pass --force to remove".to_string()),
            });
            continue;
        }

        if !opts.dry_run {
            remove_path(&dest)?;
            state.remove(rec.target, rec.kind, &rec.name);
        }
        report.actions.push(SyncAction {
            action: SyncActionKind::Pruned,
            target: rec.target,
            kind: rec.kind,
            name: rec.name,
            source: rec.source,
            detail: None,
        });
    }
    Ok(())
}

pub fn remove_path(path: &Path) -> Result<()> {
    let meta = fs::symlink_metadata(path).with_context(|| format!("Failed to read {}", path.display()))?;
    if meta.is_dir() {
        fs::remove_dir_all(path)
    } else {
        fs::remove_file(path)
    }
    .with_context(|| format!("Failed to remove {}", path.display()))
}

/// `fs::create_dir_all` whose error names the folder.
fn create_dir_all(dir: &Path) -> Result<()> {
    fs::create_dir_all(dir).with_context(|| format!("Failed to create {}", dir.display()))
}

fn write_file_clean(dest: &Path, bytes: &[u8]) -> Result<()> {
    if let Some(parent) = dest.parent() {
        create_dir_all(parent)?;
    }
    if fs::symlink_metadata(dest).is_ok() {
        remove_path(dest)?;
    }
    fs::write(dest, bytes).with_context(|| format!("Failed to write {}", dest.display()))?;
    Ok(())
}

/// Write a rendered skill into a staging dir next to `dest`, then swap it in.
fn write_dir_clean(files: &[RenderedFile], dest: &Path) -> Result<()> {
    let parent = dest
        .parent()
        .with_context(|| format!("No parent dir for {}", dest.display()))?;
    create_dir_all(parent)?;

    let name = dest
        .file_name()
        .map(|n| n.to_string_lossy().to_string())
        .unwrap_or_else(|| "skill".to_string());
    let staging = parent.join(format!(".librarian-tmp-{name}-{}", std::process::id()));
    if staging.exists() {
        remove_path(&staging)?;
    }
    create_dir_all(&staging)?;

    let result: Result<()> = (|| {
        for file in files {
            let out = staging.join(&file.rel);
            if let Some(p) = out.parent() {
                create_dir_all(p)?;
            }
            fs::write(&out, &file.bytes).with_context(|| format!("Failed to write {}", out.display()))?;
            set_mode(&out, file.mode)?;
        }
        Ok(())
    })();
    if let Err(err) = result {
        let _ = fs::remove_dir_all(&staging);
        return Err(err);
    }

    // On Windows an editor, indexer or antivirus can hold a file for a moment: retry briefly.
    let mut attempt = 0;
    loop {
        let result = (|| -> Result<()> {
            if fs::symlink_metadata(dest).is_ok() {
                remove_path(dest)?;
            }
            fs::rename(&staging, dest).with_context(|| {
                format!("Failed to install {} -> {}", staging.display(), dest.display())
            })?;
            Ok(())
        })();
        match result {
            Ok(()) => return Ok(()),
            Err(_) if attempt < 4 => {
                attempt += 1;
                std::thread::sleep(std::time::Duration::from_millis(150 * attempt));
            }
            Err(err) => {
                let _ = fs::remove_dir_all(&staging);
                return Err(err.context("a file may be open in another program (close it and run `librarian sync` again)"));
            }
        }
    }
}

#[cfg(unix)]
fn set_mode(path: &Path, mode: Option<u32>) -> Result<()> {
    use std::os::unix::fs::PermissionsExt;
    if let Some(mode) = mode {
        fs::set_permissions(path, fs::Permissions::from_mode(mode))
            .with_context(|| format!("Failed to set permissions on {}", path.display()))?;
    }
    Ok(())
}

#[cfg(not(unix))]
fn set_mode(_path: &Path, _mode: Option<u32>) -> Result<()> {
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

#[cfg(test)]
mod tests {
    use super::*;

    fn rec(installed: &str, source: &str) -> InstalledRecord {
        InstalledRecord {
            target: Target::Cursor,
            kind: ArtifactKind::Skill,
            name: "x".into(),
            source: "s".into(),
            plugin: None,
            commit: "c".into(),
            version: None,
            source_hash: source.into(),
            installed_hash: installed.into(),
            synced_at: Utc::now(),
        }
    }

    #[test]
    fn decide_covers_install_states() {
        use Decision::*;
        assert_eq!(
            decide(None, None, "e", "s", None, false),
            Write(SyncActionKind::Installed, None)
        );
        // Managed and current
        assert_eq!(decide(Some("e"), Some(&rec("e", "s")), "e", "s", None, false), UpToDate);
        // Managed, untouched, new expected content (upstream change or new translation)
        assert_eq!(
            decide(Some("old"), Some(&rec("old", "s")), "e", "s", None, false),
            Write(SyncActionKind::Updated, None)
        );
        // Edited locally
        assert_eq!(decide(Some("mine"), Some(&rec("old", "s")), "e", "s", None, false), SkipDrifted);
        // Unmanaged identical, unmanaged raw copy, unmanaged different
        assert_eq!(decide(Some("e"), None, "e", "s", None, false), Adopt);
        assert!(matches!(decide(Some("raw"), None, "e", "s", Some("raw"), false), Write(SyncActionKind::Updated, Some(_))));
        assert_eq!(decide(Some("other"), None, "e", "s", Some("raw"), false), SkipUnmanaged);
    }
}
