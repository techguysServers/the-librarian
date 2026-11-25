//! `librarian explain <name>`: everything about one skill, command or rule in one place.

use anyhow::{Result, bail};
use serde::Serialize;
use std::collections::{BTreeMap, BTreeSet};
use std::path::PathBuf;

use crate::claude_plugins::ClaudePluginIndex;
use crate::config::{ArtifactKind, Config, LOCAL_COMMIT, Target};
use crate::doctor::artifact_texts;
use crate::hash::short_hash;
use crate::inventory::{SkillInfo, estimate_tokens};
use crate::lock::Lockfile;
use crate::paths::{LibrarianPaths, RuleDest};
use crate::refs::{RefContext, find_refs};
use crate::state::MachineState;
use crate::stats::{UseCount, base_name, collect_usage, visible_skills};
use crate::status::{CellState, build_status};

#[derive(Debug, Clone, Serialize)]
pub struct Size {
    pub lines: usize,
    pub words: usize,
    pub listing_chars: usize,
    pub est_tokens: usize,
    pub files: usize,
    pub kb: f64,
}

#[derive(Debug, Clone, Serialize)]
pub struct Install {
    pub target: Target,
    pub state: CellState,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub detail: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub path: Option<PathBuf>,
}

#[derive(Debug, Clone, Serialize)]
pub struct Explanation {
    pub kind: ArtifactKind,
    pub name: String,
    pub source: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub plugin: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub version: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub commit: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub source_path: Option<PathBuf>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
    /// The item's page online (GitHub or GitLab, at the locked commit).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub web_url: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub size: Option<Size>,
    pub installs: Vec<Install>,
    /// Names this one references through a plugin namespace.
    pub references: Vec<String>,
    /// References to names no source provides.
    pub unknown_references: Vec<String>,
    pub referenced_by: Vec<String>,
    pub usage_days: u32,
    pub usage: BTreeMap<Target, UseCount>,
}

pub fn explain(
    paths: &LibrarianPaths,
    config: &Config,
    lock: &Lockfile,
    state: &MachineState,
    query: &str,
    days: u32,
) -> Result<Explanation> {
    let wants_command = query.trim().starts_with('/');
    let name = base_name(query);
    let ctx = RefContext::from_lock(lock);
    let plugins = ClaudePluginIndex::scan(&paths.claude_installed_plugins_file());

    // Managed artifacts with this name, commands first when asked for /name.
    let mut matches = Vec::new();
    for src in &config.sources {
        if let Some(locked) = lock.sources.get(&src.name) {
            for a in locked.artifacts.iter().filter(|a| a.name == name) {
                matches.push((src, locked, a));
            }
        }
    }
    matches.sort_by_key(|(_, _, a)| (wants_command != (a.kind == ArtifactKind::Command), a.kind));

    let usage = collect_usage(paths, days).counts();
    let status = build_status(paths, config, lock, state, false, true)?;

    let Some((src, locked, art)) = matches.first() else {
        return explain_unmanaged(paths, &plugins, &status, &name, wants_command, days, usage);
    };

    let dir = paths.source_dir(src);
    let source_path = if art.rel_path == "." { dir.clone() } else { dir.join(&art.rel_path) };
    let texts = artifact_texts(&source_path, art.kind);

    let mut references = BTreeSet::new();
    let mut unknown = BTreeSet::new();
    for r in texts.iter().flat_map(|t| find_refs(t, &ctx)) {
        if ctx.knows(&r.name) {
            references.insert(r.name);
        } else {
            unknown.insert(r.display());
        }
    }

    let mut referenced_by = BTreeSet::new();
    for other_src in &config.sources {
        let Some(other_locked) = lock.sources.get(&other_src.name) else { continue };
        let other_dir = paths.source_dir(other_src);
        for other in &other_locked.artifacts {
            if other.kind == art.kind && other.name == art.name {
                continue;
            }
            let p = if other.rel_path == "." { other_dir.clone() } else { other_dir.join(&other.rel_path) };
            if artifact_texts(&p, other.kind)
                .iter()
                .any(|t| find_refs(t, &ctx).iter().any(|r| r.name == art.name))
            {
                referenced_by.insert(crate::output::display_name(other.kind, &other.name));
            }
        }
    }

    let installs = status
        .rows
        .iter()
        .find(|r| r.kind == art.kind && r.name == art.name && r.source == src.name)
        .map(|row| {
            row.cells
                .iter()
                .filter(|(_, c)| c.state != CellState::NotTargeted)
                .map(|(t, c)| Install {
                    target: *t,
                    state: c.state,
                    detail: c.detail.clone(),
                    path: match (art.kind, paths.rule_dest(*t, &art.name)) {
                        (ArtifactKind::Rule, RuleDest::Block(f)) => Some(f),
                        _ => paths.artifact_path(*t, art.kind, &art.name),
                    }
                    .filter(|p| p.exists()),
                })
                .collect()
        })
        .unwrap_or_default();

    let info = (art.kind == ArtifactKind::Skill).then(|| SkillInfo::read(&source_path)).flatten();
    let description = info.as_ref().and_then(|i| i.description.clone()).or_else(|| {
        texts.first().and_then(|t| crate::frontmatter::parse_markdown(t).frontmatter.description)
    });

    Ok(Explanation {
        kind: art.kind,
        name: art.name.clone(),
        source: src.name.clone(),
        plugin: art.plugin.clone(),
        version: art.version.clone(),
        commit: (locked.commit != LOCAL_COMMIT).then(|| short_hash(&locked.commit).to_string()),
        source_path: Some(source_path),
        description,
        web_url: (!src.is_local()).then(|| blob_url(&src.repo, &locked.commit, &main_file_rel(art))).flatten(),
        size: info.as_ref().map(size_of),
        installs,
        references: references.into_iter().collect(),
        unknown_references: unknown.into_iter().collect(),
        referenced_by: referenced_by.into_iter().collect(),
        usage_days: days,
        usage: usage.get(&(art.kind, art.name.clone())).cloned().unwrap_or_default(),
    })
}

/// Path of the item's main file inside its source (`SKILL.md` for skills).
fn main_file_rel(art: &crate::lock::LockedArtifact) -> String {
    match art.kind {
        ArtifactKind::Skill if art.rel_path == "." => "SKILL.md".to_string(),
        ArtifactKind::Skill => format!("{}/SKILL.md", art.rel_path),
        _ => art.rel_path.clone(),
    }
}

/// `https://github.com/o/r/blob/<commit>/<rel>` (or GitLab's `/-/blob/`) from any clone URL form.
pub fn blob_url(repo: &str, commit: &str, rel: &str) -> Option<String> {
    let r = repo.trim().trim_end_matches('/').trim_end_matches(".git");
    let (host, path) = if let Some(rest) = r.strip_prefix("https://").or_else(|| r.strip_prefix("http://")) {
        rest.split_once('/')?
    } else if let Some(rest) = r.strip_prefix("ssh://") {
        let rest = rest.split_once('@').map_or(rest, |(_, h)| h);
        rest.split_once('/')?
    } else {
        r.strip_prefix("git@")?.split_once(':')?
    };
    let host = host.rsplit('@').next()?.split(':').next()?;
    let rel = rel.replace(' ', "%20");
    if host == "github.com" {
        Some(format!("https://github.com/{path}/blob/{commit}/{rel}"))
    } else if host == "gitlab.com" || host.starts_with("gitlab.") {
        Some(format!("https://{host}/{path}/-/blob/{commit}/{rel}"))
    } else {
        None
    }
}

fn size_of(info: &SkillInfo) -> Size {
    Size {
        lines: info.lines,
        words: info.words,
        listing_chars: info.listing_chars(),
        est_tokens: estimate_tokens(info.listing_chars()),
        files: info.files,
        kb: info.bytes as f64 / 1024.0,
    }
}

type UsageCounts = BTreeMap<(ArtifactKind, String), BTreeMap<Target, UseCount>>;

/// Not from any source: describe the copies the CLIs load (personal or plugin).
fn explain_unmanaged(
    paths: &LibrarianPaths,
    plugins: &ClaudePluginIndex,
    status: &crate::status::StatusReport,
    name: &str,
    wants_command: bool,
    days: u32,
    usage: UsageCounts,
) -> Result<Explanation> {
    let kind_order = if wants_command {
        [ArtifactKind::Command, ArtifactKind::Skill, ArtifactKind::Rule]
    } else {
        [ArtifactKind::Skill, ArtifactKind::Command, ArtifactKind::Rule]
    };
    let row = kind_order
        .iter()
        .find_map(|k| status.rows.iter().find(|r| r.kind == *k && r.name == name));
    let visible = visible_skills(paths, plugins);
    let copies: Vec<(Target, String, SkillInfo)> = visible
        .iter()
        .flat_map(|(t, list)| {
            list.iter()
                .filter(|(_, s, _)| s.name == name)
                .map(|(label, s, _)| (*t, label.clone(), s.clone()))
        })
        .collect();

    let (kind, source, version) = match (row, copies.first()) {
        (Some(r), _) => (r.kind, r.source.clone(), r.version.clone()),
        (None, Some(_)) => (ArtifactKind::Skill, "unmanaged".to_string(), None),
        (None, None) => bail!(
            "'{name}' is not in librarian.lock, a Claude plugin, or any CLI folder. `librarian status --all` lists everything."
        ),
    };
    let info = copies.first().map(|(_, _, s)| s.clone());
    let mut installs: Vec<Install> = copies
        .iter()
        .map(|(t, label, s)| Install {
            target: *t,
            state: if label.starts_with("plugin ") { CellState::Plugin } else { CellState::Unmanaged },
            detail: Some(label.clone()),
            path: Some(s.dir.clone()),
        })
        .collect();
    if installs.is_empty()
        && let Some(r) = row
    {
        installs = r
            .cells
            .iter()
            .filter(|(_, c)| c.state != CellState::NotTargeted)
            .map(|(t, c)| Install { target: *t, state: c.state, detail: c.detail.clone(), path: None })
            .collect();
    }

    Ok(Explanation {
        kind,
        name: name.to_string(),
        source,
        plugin: None,
        version,
        commit: None,
        source_path: None,
        description: info.as_ref().and_then(|i| i.description.clone()),
        web_url: None,
        size: info.as_ref().map(size_of),
        installs,
        references: Vec::new(),
        unknown_references: Vec::new(),
        referenced_by: Vec::new(),
        usage_days: days,
        usage: usage.get(&(kind, name.to_string())).cloned().unwrap_or_default(),
    })
}
