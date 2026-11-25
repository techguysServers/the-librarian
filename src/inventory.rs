//! Measurements of a skill folder, shared by `doctor`, `stats` and `explain`.

use serde::Serialize;
use std::fs;
use std::path::{Path, PathBuf};
use walkdir::WalkDir;

use crate::frontmatter::parse_markdown;
use crate::hash::should_ignore_rel;

#[derive(Debug, Clone, Serialize)]
pub struct SkillInfo {
    /// Folder name (what the CLIs use to identify the skill).
    pub name: String,
    pub dir: PathBuf,
    /// `name` from the frontmatter.
    pub declared_name: Option<String>,
    pub description: Option<String>,
    pub when_to_use: Option<String>,
    pub disable_model_invocation: bool,
    pub has_frontmatter: bool,
    pub yaml_valid: bool,
    /// Lines and words of SKILL.md (loaded whenever the skill triggers).
    pub lines: usize,
    pub words: usize,
    /// Every file in the folder (references and scripts load only on demand).
    pub files: usize,
    pub bytes: u64,
    pub symlinks: usize,
}

impl SkillInfo {
    pub fn read(dir: &Path) -> Option<SkillInfo> {
        let skill_md = dir.join("SKILL.md");
        let content = fs::read_to_string(&skill_md).ok()?;
        let parsed = parse_markdown(&content);
        let (mut files, mut bytes, mut symlinks) = (0usize, 0u64, 0usize);
        for entry in WalkDir::new(dir).follow_links(false).into_iter().flatten() {
            let Ok(rel) = entry.path().strip_prefix(dir) else { continue };
            if rel.as_os_str().is_empty() || should_ignore_rel(rel) {
                continue;
            }
            if entry.path_is_symlink() {
                symlinks += 1;
            } else if entry.file_type().is_file() {
                files += 1;
                bytes += entry.metadata().map(|m| m.len()).unwrap_or(0);
            }
        }
        Some(SkillInfo {
            name: dir.file_name()?.to_string_lossy().to_string(),
            dir: dir.to_path_buf(),
            declared_name: parsed.frontmatter.name,
            description: parsed.frontmatter.description,
            when_to_use: parsed.frontmatter.when_to_use,
            disable_model_invocation: parsed.frontmatter.disable_model_invocation,
            has_frontmatter: parsed.has_frontmatter,
            yaml_valid: parsed.yaml_valid,
            lines: content.lines().count(),
            words: content.split_whitespace().count(),
            files,
            bytes,
            symlinks,
        })
    }

    /// Characters a CLI puts in its skill listing for this skill: name, description and
    /// Claude Code's `when_to_use`. This is the always-loaded cost (0 when
    /// `disable-model-invocation: true` hides the skill until explicitly invoked).
    pub fn listing_chars(&self) -> usize {
        if self.disable_model_invocation {
            return 0;
        }
        self.name.chars().count()
            + self.description.as_deref().map_or(0, |d| d.chars().count())
            + self.when_to_use.as_deref().map_or(0, |d| d.chars().count())
    }
}

/// Every `<dir>/<name>/SKILL.md`, sorted by name. Hidden folders are skipped.
pub fn list_skills(dir: &Path) -> Vec<SkillInfo> {
    let Ok(entries) = fs::read_dir(dir) else {
        return Vec::new();
    };
    let mut out: Vec<SkillInfo> = entries
        .flatten()
        .map(|e| e.path())
        .filter(|p| {
            p.is_dir()
                && !p
                    .file_name()
                    .is_some_and(|n| n.to_string_lossy().starts_with('.'))
        })
        .filter_map(|p| SkillInfo::read(&p))
        .collect();
    out.sort_by(|a, b| a.name.cmp(&b.name));
    out
}

/// Rough token estimate (about 4 characters per token for English prose). Only for comparing
/// skills and tools with each other; the CLIs' own counters are authoritative.
pub fn estimate_tokens(chars: usize) -> usize {
    chars.div_ceil(4)
}
