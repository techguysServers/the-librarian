//! The `librarian` skill, built into the binary so every machine gets it however `librarian` was
//! installed. Sync treats it as a local source named `librarian` (`repo = "builtin"` in
//! librarian.lock), written to the data dir and never to librarian.toml. A source in
//! librarian.toml named `librarian`, or one that provides a skill or command of that name,
//! replaces it; `librarian_skill = false` turns it off.

use anyhow::{Context, Result};
use std::fs;

use crate::config::{ArtifactKind, Config, LOCAL_COMMIT, SourceConfig};
use crate::discovery::discover_source;
use crate::lock::Lockfile;
use crate::paths::LibrarianPaths;

pub const NAME: &str = "librarian";
/// `repo` of the built-in source in librarian.lock.
pub const ORIGIN: &str = "builtin";
const SKILL_MD: &str = include_str!("../skills/librarian/SKILL.md");

pub fn source() -> SourceConfig {
    SourceConfig {
        name: NAME.to_string(),
        skills: vec![NAME.to_string()],
        builtin: true,
        ..Default::default()
    }
}

/// True when sync should install the built-in skill: not turned off, and no source in
/// librarian.toml is named `librarian` or provides a skill or command named `librarian`.
pub fn wanted(config: &Config, lock: &Lockfile) -> bool {
    let configured = || config.sources.iter().filter(|s| !s.builtin);
    config.librarian_skill
        && !configured().any(|s| s.name == NAME)
        && !configured()
            .filter_map(|s| lock.sources.get(&s.name))
            .flat_map(|l| &l.artifacts)
            .any(|a| a.name == NAME && a.kind != ArtifactKind::Rule)
}

fn is_locked(lock: &Lockfile) -> bool {
    lock.sources.get(NAME).is_some_and(|l| l.repo == ORIGIN)
}

/// `config` plus the built-in source when it is wanted and in librarian.lock: what sync installs
/// and what `status`, `doctor` and `explain` report on.
pub fn effective(config: &Config, lock: &Lockfile) -> Config {
    let mut out = config.clone();
    if is_locked(lock) && wanted(config, lock) && !config.sources.iter().any(|s| s.builtin) {
        out.sources.push(source());
    }
    out
}

/// True when the built-in skill is wanted but not in librarian.lock yet (no sync since upgrading).
pub fn missing(config: &Config, lock: &Lockfile) -> bool {
    wanted(config, lock) && !is_locked(lock)
}

/// After the configured sources are resolved: write the skill to the data dir and lock it, or
/// drop it from the lock when it is not wanted.
pub fn resolve(paths: &LibrarianPaths, config: &Config, lock: &mut Lockfile) -> Result<()> {
    if !wanted(config, lock) {
        if is_locked(lock) {
            lock.sources.remove(NAME);
        }
        return Ok(());
    }
    let source = source();
    let dir = paths.source_dir(&source);
    let file = dir.join("skills").join(NAME).join("SKILL.md");
    if fs::read_to_string(&file).ok().as_deref() != Some(SKILL_MD) {
        if let Some(parent) = file.parent() {
            fs::create_dir_all(parent)?;
        }
        fs::write(&file, SKILL_MD).with_context(|| format!("Failed to write {}", file.display()))?;
    }
    let found = discover_source(&dir, &source)?;
    crate::sync::lock_source(lock, &source, LOCAL_COMMIT.to_string(), found.artifacts);
    Ok(())
}
