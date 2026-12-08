//! The `librarian` skill, which teaches agents the CLI, ships inside the binary. It is installed
//! like a local source named `librarian`, but it never appears in `librarian.toml` or
//! `librarian.lock`: it belongs to the binary, so machines on different versions don't fight over
//! the committed lockfile, and upgrading the binary upgrades the skill.

use anyhow::{Context, Result};
use chrono::Utc;
use std::fs;
use std::path::PathBuf;

use crate::config::{BUILTIN_SOURCE, LOCAL_COMMIT, SourceConfig};
use crate::lock::{LockedSource, Lockfile};
use crate::paths::LibrarianPaths;

const SKILL_MD: &str = include_str!("../skills/librarian/SKILL.md");

/// Folder the built-in skill is written to: `<data_dir>/builtin/skills/librarian/SKILL.md`.
pub fn dir(paths: &LibrarianPaths) -> PathBuf {
    paths.data_dir.join("builtin")
}

fn skill_file(paths: &LibrarianPaths) -> PathBuf {
    dir(paths).join("skills").join(BUILTIN_SOURCE).join("SKILL.md")
}

/// Write this binary's copy of the skill to [`dir`] when what is there differs.
pub fn materialize(paths: &LibrarianPaths) -> Result<()> {
    let file = skill_file(paths);
    // A Windows checkout may have embedded CRLF; installed copies always use LF.
    let content = SKILL_MD.replace("\r\n", "\n");
    if fs::read_to_string(&file).ok().as_deref() == Some(content.as_str()) {
        return Ok(());
    }
    if let Some(parent) = file.parent() {
        fs::create_dir_all(parent)?;
    }
    fs::write(&file, content).with_context(|| format!("Failed to write {}", file.display()))
}

/// The in-memory source for the built-in skill, targeting the config's default CLIs.
pub fn source(paths: &LibrarianPaths) -> SourceConfig {
    SourceConfig {
        name: BUILTIN_SOURCE.to_string(),
        path: Some(dir(paths).to_string_lossy().into_owned()),
        skills: vec![BUILTIN_SOURCE.to_string()],
        commands: false,
        rules: false,
        ..Default::default()
    }
}

/// Add the built-in source's entry to an in-memory lockfile (`Lockfile::save` leaves it out),
/// so status, explain and the rest see the skill as managed. No-op when it is not materialized.
pub fn add_to_lock(paths: &LibrarianPaths, lock: &mut Lockfile) -> Result<()> {
    if !skill_file(paths).is_file() {
        return Ok(());
    }
    let source = source(paths);
    let found = crate::discovery::discover_source(&dir(paths), &source)?;
    lock.sources.insert(
        BUILTIN_SOURCE.to_string(),
        LockedSource {
            repo: "built-in".to_string(),
            commit: LOCAL_COMMIT.to_string(),
            resolved_at: Utc::now(),
            artifacts: found.artifacts,
        },
    );
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn materializes_the_embedded_skill_once_and_locks_it_in_memory() {
        let home = tempfile::tempdir().unwrap();
        let paths = LibrarianPaths::with_home(home.path());
        materialize(&paths).unwrap();
        let file = skill_file(&paths);
        let first = fs::metadata(&file).unwrap().modified().unwrap();
        assert!(fs::read_to_string(&file).unwrap().contains("name: librarian"));
        materialize(&paths).unwrap();
        assert_eq!(fs::metadata(&file).unwrap().modified().unwrap(), first);

        let mut lock = Lockfile::default();
        add_to_lock(&paths, &mut lock).unwrap();
        let names: Vec<_> = lock.sources[BUILTIN_SOURCE].artifacts.iter().map(|a| a.name.as_str()).collect();
        assert_eq!(names, [BUILTIN_SOURCE]);
    }
}
