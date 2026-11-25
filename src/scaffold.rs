//! Personal content: `librarian new` (write a skill, command or rule) and `librarian adopt`
//! (take one you already have in a CLI folder). Both write into a local `path` source, by default
//! `~/.config/librarian/personal/`, so personal content travels with the config repo.

use anyhow::{Context, Result, bail};
use serde::Serialize;
use std::fs;
use std::path::{Path, PathBuf};
use walkdir::WalkDir;

use crate::config::{ArtifactKind, Config, SourceConfig, Target};
use crate::frontmatter::parse_markdown;
use crate::hash::{hash_path, should_ignore_rel};
use crate::paths::LibrarianPaths;
use crate::state::MachineState;

/// Agent Skills spec: 1-64 chars, lowercase letters, digits and single hyphens, no leading or
/// trailing hyphen (https://agentskills.io/specification).
pub fn validate_name(name: &str) -> Result<()> {
    let ok = !name.is_empty()
        && name.len() <= 64
        && name
            .chars()
            .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-')
        && !name.starts_with('-')
        && !name.ends_with('-')
        && !name.contains("--");
    if !ok {
        bail!(
            "Invalid name '{name}': use 1-64 lowercase letters, digits and single hyphens (Agent Skills spec)"
        );
    }
    Ok(())
}

/// Return the directory of local source `source_name`, adding `{ name, path = "<name>" }` to the
/// config when it does not exist yet. The caller saves the config.
pub fn ensure_local_source(
    paths: &LibrarianPaths,
    config: &mut Config,
    source_name: &str,
    dry_run: bool,
) -> Result<PathBuf> {
    if let Some(existing) = config.sources.iter().find(|s| s.name == source_name) {
        if !existing.is_local() {
            bail!(
                "Source '{source_name}' is a git source; personal content needs a local `path` source. Pass --source <name> to use another one."
            );
        }
        return Ok(paths.source_dir(existing));
    }
    let source = SourceConfig {
        name: source_name.to_string(),
        path: Some(source_name.to_string()),
        commands: true,
        rules: true,
        ..Default::default()
    };
    let dir = paths.source_dir(&source);
    config.sources.push(source);
    if !dry_run {
        fs::create_dir_all(&dir)?;
    }
    Ok(dir)
}

pub fn artifact_source_path(dir: &Path, kind: ArtifactKind, name: &str) -> PathBuf {
    match kind {
        ArtifactKind::Skill => dir.join("skills").join(name),
        ArtifactKind::Command => dir.join("commands").join(format!("{name}.md")),
        ArtifactKind::Rule => dir.join("rules").join(format!("{name}.md")),
    }
}

/// Write a new skill, command or rule template. Returns the file to edit.
pub fn create(dir: &Path, kind: ArtifactKind, name: &str, description: Option<&str>) -> Result<PathBuf> {
    validate_name(name)?;
    let target = artifact_source_path(dir, kind, name);
    if target.exists() {
        bail!("{} already exists", target.display());
    }
    let desc = description
        .map(str::trim)
        .filter(|d| !d.is_empty())
        .map(str::to_string);
    let yaml_desc = |fallback: &str| {
        serde_json::to_string(desc.as_deref().unwrap_or(fallback)).unwrap_or_default()
    };

    let (file, body) = match kind {
        ArtifactKind::Skill => (
            target.join("SKILL.md"),
            format!(
                "---\nname: {name}\ndescription: {}\nmetadata:\n  version: 0.1.0\n---\n\n# {}\n\n\
                 Write the instructions the agent follows once this skill triggers.\n\n\
                 - Keep this file under 500 lines; move long reference material into files next to it\n\
                 \x20 (for example `references/details.md`) and say here when to read them.\n\
                 - The description above is what every CLI reads to decide when to load the skill:\n\
                 \x20 say what it does and when to use it, in under 1024 characters.\n",
                yaml_desc("TODO: what this skill does and when to use it."),
                title(name)
            ),
        ),
        ArtifactKind::Command => (
            target.clone(),
            format!(
                "---\ndescription: {}\nargument-hint: \"[what to work on]\"\n---\n\n\
                 Write the prompt this slash command runs. `$ARGUMENTS` is replaced by what the\n\
                 user types after /{name}.\n",
                yaml_desc("TODO: what this command does.")
            ),
        ),
        ArtifactKind::Rule => (
            target.clone(),
            format!(
                "---\ndescription: {}\n# paths: [\"src/**/*.ts\"]   # optional: only when working on matching files\n---\n\n\
                 # {}\n\nWrite the instruction every agent should always follow.\n",
                yaml_desc("TODO: the rule in one line."),
                title(name)
            ),
        ),
    };
    if let Some(parent) = file.parent() {
        fs::create_dir_all(parent)?;
    }
    fs::write(&file, body).with_context(|| format!("Failed to write {}", file.display()))?;
    Ok(file)
}

fn title(name: &str) -> String {
    let mut s = name.replace('-', " ");
    if let Some(first) = s.get_mut(0..1) {
        first.make_ascii_uppercase();
    }
    s
}

#[derive(Debug, Clone, Serialize)]
pub struct AdoptCandidate {
    pub target: Target,
    pub kind: ArtifactKind,
    pub path: PathBuf,
    pub hash: String,
}

/// Unmanaged copies of `name` in CLI folders.
pub fn find_candidates(
    paths: &LibrarianPaths,
    name: &str,
    kind: Option<ArtifactKind>,
    from: Option<Target>,
) -> Vec<AdoptCandidate> {
    let kinds = match kind {
        Some(k) => vec![k],
        None => vec![ArtifactKind::Skill, ArtifactKind::Command, ArtifactKind::Rule],
    };
    let targets: Vec<Target> = match from {
        Some(t) => vec![t],
        None => Target::ALL.to_vec(),
    };
    let mut out = Vec::new();
    for kind in kinds {
        for &target in &targets {
            let path = match kind {
                ArtifactKind::Skill => {
                    let Some(p) = paths
                        .skill_dirs(target)
                        .into_iter()
                        .map(|d| d.join(name))
                        .find(|p| p.join("SKILL.md").is_file())
                    else {
                        continue;
                    };
                    p
                }
                ArtifactKind::Command => {
                    // Gemini commands are TOML renderings; adopt the markdown original instead.
                    if target == Target::Gemini {
                        continue;
                    }
                    let candidate = paths
                        .command_install_path(target, name)
                        .filter(|p| p.is_file())
                        .or_else(|| paths.legacy_command_path(target, name).filter(|p| p.is_file()));
                    match candidate {
                        Some(p) => p,
                        None => continue,
                    }
                }
                ArtifactKind::Rule => {
                    let p = match target {
                        Target::Cursor => paths
                            .home_dir
                            .join(".cursor/rules")
                            .join(format!("{name}.mdc")),
                        Target::Claude => paths
                            .home_dir
                            .join(".claude/rules")
                            .join(format!("{name}.md")),
                        _ => continue,
                    };
                    if !p.is_file() {
                        continue;
                    }
                    p
                }
            };
            // codex and agents share ~/.agents/skills: list each folder once.
            if out.iter().any(|c: &AdoptCandidate| c.path == path) {
                continue;
            }
            let Ok(hash) = hash_path(&path) else { continue };
            out.push(AdoptCandidate { target, kind, path, hash });
        }
        if !out.is_empty() {
            break;
        }
    }
    out
}

/// Pick the copy to adopt. Several identical copies are fine; differing copies need `--from`.
pub fn choose_candidate(name: &str, candidates: &[AdoptCandidate]) -> Result<AdoptCandidate> {
    let Some(first) = candidates.first() else {
        bail!("No unmanaged skill, command or rule named '{name}' found in any CLI folder");
    };
    if candidates.iter().any(|c| c.hash != first.hash) {
        let list: Vec<String> = candidates
            .iter()
            .map(|c| format!("  {} ({})", c.target, c.path.display()))
            .collect();
        bail!(
            "The copies of '{name}' differ between CLIs. Pick one with --from <cli>:\n{}",
            list.join("\n")
        );
    }
    Ok(first.clone())
}

pub fn ensure_not_managed(state: &MachineState, candidate: &AdoptCandidate, name: &str, into: &str) -> Result<()> {
    let home = if candidate.kind == ArtifactKind::Skill {
        candidate.target.skill_home()
    } else {
        candidate.target
    };
    let rec = state
        .get(home, candidate.kind, name)
        .or_else(|| state.get(candidate.target, candidate.kind, name));
    if let Some(rec) = rec
        && rec.source != into
    {
        bail!(
            "{} '{name}' on {} is managed by source '{}'; edit it there instead",
            candidate.kind,
            candidate.target,
            rec.source
        );
    }
    Ok(())
}

/// Copy the chosen candidate into the local source. Cursor `.mdc` rules are converted: their
/// `globs` become `paths`, `alwaysApply` is dropped.
pub fn copy_into_source(candidate: &AdoptCandidate, source_dir: &Path, name: &str) -> Result<PathBuf> {
    let dest = artifact_source_path(source_dir, candidate.kind, name);
    if dest.exists() {
        bail!("{} already exists in the source", dest.display());
    }
    match candidate.kind {
        ArtifactKind::Skill => {
            for entry in WalkDir::new(&candidate.path).follow_links(false) {
                let entry = entry?;
                let rel = entry.path().strip_prefix(&candidate.path)?;
                if rel.as_os_str().is_empty() || should_ignore_rel(rel) {
                    continue;
                }
                let out = dest.join(rel);
                if entry.file_type().is_dir() {
                    fs::create_dir_all(&out)?;
                } else if entry.file_type().is_file() {
                    if let Some(p) = out.parent() {
                        fs::create_dir_all(p)?;
                    }
                    fs::copy(entry.path(), &out)?;
                }
            }
        }
        ArtifactKind::Command => {
            fs::create_dir_all(dest.parent().unwrap())?;
            fs::copy(&candidate.path, &dest)?;
        }
        ArtifactKind::Rule => {
            fs::create_dir_all(dest.parent().unwrap())?;
            let raw = fs::read_to_string(&candidate.path)?;
            let converted = if candidate.path.extension().is_some_and(|e| e == "mdc") {
                mdc_to_rule(&raw)
            } else {
                raw
            };
            fs::write(&dest, converted)?;
        }
    }
    Ok(dest)
}

pub fn mdc_to_rule(raw: &str) -> String {
    let parsed = parse_markdown(raw);
    let fm = &parsed.frontmatter;
    let mut out = String::new();
    if fm.description.is_some() || !fm.paths.is_empty() {
        out.push_str("---\n");
        if let Some(d) = &fm.description {
            out.push_str(&format!("description: {}\n", serde_json::to_string(d).unwrap_or_default()));
        }
        if !fm.paths.is_empty() {
            out.push_str("paths:\n");
            for p in &fm.paths {
                out.push_str(&format!("  - {}\n", serde_json::to_string(p).unwrap_or_default()));
            }
        }
        out.push_str("---\n\n");
    }
    out.push_str(parsed.body.trim());
    out.push('\n');
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn validates_spec_names() {
        for ok in ["grilling", "pr-2", "a"] {
            assert!(validate_name(ok).is_ok(), "{ok}");
        }
        for bad in ["", "Grilling", "-x", "x-", "a--b", "a_b", "a b", &"x".repeat(65)] {
            assert!(validate_name(bad).is_err(), "{bad}");
        }
    }

    #[test]
    fn converts_cursor_mdc_rules() {
        let mdc = "---\ndescription: No em dash\nglobs: \"*.md\"\nalwaysApply: true\n---\n\n# Never use em dashes\n";
        assert_eq!(
            mdc_to_rule(mdc),
            "---\ndescription: \"No em dash\"\npaths:\n  - \"*.md\"\n---\n\n# Never use em dashes\n"
        );
        assert_eq!(mdc_to_rule("# Plain\nbody\n"), "# Plain\nbody\n");
    }
}
