use anyhow::{Context, Result, bail};
use clap::ValueEnum;
use serde::{Deserialize, Serialize};
use std::fmt;
use std::fs;
use std::path::Path;

#[derive(
    Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize, ValueEnum,
)]
#[serde(rename_all = "lowercase")]
pub enum Target {
    Claude,
    Cursor,
    Codex,
    Gemini,
    Agents,
}

impl Target {
    pub const ALL: [Target; 5] = [
        Target::Claude,
        Target::Cursor,
        Target::Codex,
        Target::Gemini,
        Target::Agents,
    ];

    pub const ALL_PRIMARY: [Target; 4] = [
        Target::Claude,
        Target::Cursor,
        Target::Codex,
        Target::Gemini,
    ];

    /// The target whose folder holds this target's skills. Codex reads personal skills from the
    /// shared `~/.agents/skills` (https://developers.openai.com/codex/skills), so its skills are
    /// installed and recorded under `agents`: one copy even when both are targeted.
    pub fn skill_home(self) -> Target {
        match self {
            Target::Codex => Target::Agents,
            t => t,
        }
    }

    /// True when this target installs slash commands as manual-only skills
    /// (`<skills_dir>/<name>/SKILL.md` with `disable-model-invocation: true`).
    pub fn command_is_skill(self) -> bool {
        matches!(self, Target::Cursor)
    }

    pub fn as_str(&self) -> &'static str {
        match self {
            Target::Claude => "claude",
            Target::Cursor => "cursor",
            Target::Codex => "codex",
            Target::Gemini => "gemini",
            Target::Agents => "agents",
        }
    }
}

impl fmt::Display for Target {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

#[derive(
    Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize, ValueEnum,
)]
#[serde(rename_all = "lowercase")]
pub enum ArtifactKind {
    Skill,
    Command,
    Rule,
}

impl ArtifactKind {
    pub fn as_str(&self) -> &'static str {
        match self {
            ArtifactKind::Skill => "skill",
            ArtifactKind::Command => "command",
            ArtifactKind::Rule => "rule",
        }
    }
}

impl fmt::Display for ArtifactKind {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Config {
    #[serde(default = "default_version")]
    pub version: u32,
    /// Install the `librarian` skill built into the binary (`librarian_skill = false` turns it off).
    #[serde(default = "default_true", skip_serializing_if = "is_true")]
    pub librarian_skill: bool,
    #[serde(default)]
    pub defaults: Defaults,
    #[serde(default)]
    pub sources: Vec<SourceConfig>,
}

fn default_version() -> u32 {
    1
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Defaults {
    #[serde(default = "default_targets")]
    pub targets: Vec<Target>,
}

impl Default for Defaults {
    fn default() -> Self {
        Self {
            targets: default_targets(),
        }
    }
}

fn default_targets() -> Vec<Target> {
    Target::ALL_PRIMARY.to_vec()
}

fn default_true() -> bool {
    true
}

fn is_true(b: &bool) -> bool {
    *b
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct SourceConfig {
    pub name: String,
    /// Git URL of the source. Exactly one of `repo` or `path` is set.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub repo: String,
    /// Local directory (absolute, `~/...`, or relative to the config dir). Not pinned by git:
    /// `sync` always reads its current content. Meant for personal skills kept in the config repo.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub path: Option<String>,
    #[serde(rename = "ref", default, skip_serializing_if = "Option::is_none")]
    pub git_ref: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub plugins: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub skills: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub targets: Option<Vec<Target>>,
    #[serde(default = "default_true")]
    pub commands: bool,
    #[serde(default = "default_true")]
    pub rules: bool,
    /// The `librarian` skill built into the binary (`builtin.rs`). Added in memory only, never
    /// written to librarian.toml.
    #[serde(skip)]
    pub builtin: bool,
}

/// Lockfile "commit" for local `path` sources, which are not pinned by git.
pub const LOCAL_COMMIT: &str = "local";

impl SourceConfig {
    /// Not a git source: read as-is on every sync (a `path` source or the built-in one).
    pub fn is_local(&self) -> bool {
        self.path.is_some() || self.builtin
    }

    /// The repo URL, `path:<dir>` for local sources, `builtin` for the built-in one (stored in the
    /// lockfile).
    pub fn origin(&self) -> String {
        if self.builtin {
            return crate::builtin::ORIGIN.to_string();
        }
        match &self.path {
            Some(p) => format!("path:{p}"),
            None => self.repo.clone(),
        }
    }

    pub fn effective_targets<'a>(&'a self, defaults: &'a Defaults) -> &'a [Target] {
        match &self.targets {
            Some(t) => t.as_slice(),
            None => defaults.targets.as_slice(),
        }
    }
}

impl Default for Config {
    fn default() -> Self {
        Self {
            version: 1,
            librarian_skill: true,
            defaults: Defaults::default(),
            sources: Vec::new(),
        }
    }
}

impl Config {
    pub fn load(path: &Path) -> Result<Self> {
        let raw = fs::read_to_string(path).with_context(|| {
            format!(
                "Could not read {}. Run `librarian init` first.",
                path.display()
            )
        })?;
        let cfg: Config =
            toml::from_str(&raw).with_context(|| format!("Invalid TOML in {}", path.display()))?;
        cfg.validate()?;
        Ok(cfg)
    }

    pub fn save(&self, path: &Path) -> Result<()> {
        let mut on_disk = self.clone();
        on_disk.sources.retain(|s| !s.builtin);
        on_disk.validate()?;
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent)?;
        }
        let body = toml::to_string_pretty(&on_disk).context("Failed to serialize librarian.toml")?;
        fs::write(path, body).with_context(|| format!("Failed to write {}", path.display()))?;
        Ok(())
    }

    pub fn validate(&self) -> Result<()> {
        if self.version != 1 {
            bail!(
                "Unsupported librarian.toml version {} (expected 1)",
                self.version
            );
        }
        let mut seen = std::collections::BTreeSet::new();
        for src in &self.sources {
            if src.name.trim().is_empty() {
                bail!("Source name cannot be empty");
            }
            if src.name.contains('/') || src.name.contains('\\') || src.name.contains("..") {
                bail!("Invalid source name '{}'", src.name);
            }
            if !seen.insert(src.name.clone()) {
                bail!("Duplicate source name '{}' in librarian.toml", src.name);
            }
            let has_repo = !src.repo.trim().is_empty();
            let has_path = src.path.as_deref().is_some_and(|p| !p.trim().is_empty());
            if has_repo == has_path {
                bail!(
                    "Source '{}' must set exactly one of `repo` (git URL) or `path` (local directory)",
                    src.name
                );
            }
        }
        Ok(())
    }

    pub fn active_targets(&self) -> Vec<Target> {
        let mut set = std::collections::BTreeSet::new();
        for t in &self.defaults.targets {
            set.insert(*t);
        }
        for s in &self.sources {
            if let Some(targets) = &s.targets {
                for t in targets {
                    set.insert(*t);
                }
            }
        }
        // Always include Claude so native plugin visibility is shown in status
        set.insert(Target::Claude);
        set.into_iter().collect()
    }
}

pub fn starter_toml() -> &'static str {
    r#"version = 1
# `librarian sync` installs the `librarian` skill built into librarian, which teaches agents its
# commands. Uncomment to leave it out:
# librarian_skill = false

[defaults]
targets = ["claude", "cursor", "codex", "gemini"]

# Personal skills, commands and rules kept next to this file (created by `librarian new`):
# [[sources]]
# name = "personal"
# path = "personal"

# Example: TechGuys marketplace (omit "claude" if Claude Code manages it via native plugin)
# [[sources]]
# name = "techguys"
# repo = "https://github.com/techguysServers/skills.git"
# plugins = ["engineering", "project-management"]
# targets = ["cursor", "codex", "gemini"]
# commands = true
"#
}

pub fn normalize_repo_url(input: &str) -> String {
    let trimmed = input.trim();
    if trimmed.starts_with("http://")
        || trimmed.starts_with("https://")
        || trimmed.starts_with("git@")
        || trimmed.starts_with("ssh://")
        || trimmed.starts_with("file://")
        || trimmed.starts_with('/')
        || trimmed.starts_with("./")
        || trimmed.starts_with("../")
        || trimmed.starts_with('~')
    {
        return trimmed.to_string();
    }
    // Treat `owner/repo` shorthand as GitHub HTTPS
    if trimmed.split('/').count() == 2 && !trimmed.contains(':') {
        let cleaned = trimmed.trim_end_matches(".git");
        return format!("https://github.com/{cleaned}.git");
    }
    trimmed.to_string()
}

pub fn infer_source_name(repo: &str) -> String {
    let trimmed = repo.trim().trim_end_matches('/').trim_end_matches(".git");
    let last = trimmed
        .rsplit(['/', '\\', ':'])
        .next()
        .unwrap_or("source")
        .trim();
    if last.is_empty() {
        "source".to_string()
    } else {
        last.to_lowercase()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn normalizes_github_shorthand() {
        assert_eq!(
            normalize_repo_url("techguysServers/skills"),
            "https://github.com/techguysServers/skills.git"
        );
        assert_eq!(
            normalize_repo_url("https://github.com/org/repo.git"),
            "https://github.com/org/repo.git"
        );
        assert_eq!(
            normalize_repo_url("git@github.com:org/repo.git"),
            "git@github.com:org/repo.git"
        );
    }

    #[test]
    fn builtin_source_and_default_opt_in_are_never_written() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("librarian.toml");
        let mut config: Config = toml::from_str(starter_toml()).unwrap();
        assert!(config.librarian_skill);
        config.sources.push(crate::builtin::source());
        config.save(&file).unwrap();
        let body = fs::read_to_string(&file).unwrap();
        assert!(!body.contains("librarian"), "{body}");

        config.librarian_skill = false;
        config.save(&file).unwrap();
        assert!(fs::read_to_string(&file).unwrap().starts_with("version = 1\nlibrarian_skill = false\n"));
        assert!(!Config::load(&file).unwrap().librarian_skill);
    }

    #[test]
    fn infers_source_name() {
        assert_eq!(infer_source_name("techguysServers/skills"), "skills");
        assert_eq!(infer_source_name(r"C:\Users\me\my-skills"), "my-skills");
        assert_eq!(
            infer_source_name("https://github.com/vercel-labs/agent-browser.git"),
            "agent-browser"
        );
    }
}
