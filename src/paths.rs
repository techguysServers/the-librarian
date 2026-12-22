use anyhow::{Context, Result};
use std::env;
use std::path::{Path, PathBuf};

use crate::config::{SourceConfig, Target};

/// Where a rule is installed for a target.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RuleDest {
    /// One file per rule (Claude Code: `~/.claude/rules/<name>.md`).
    File(PathBuf),
    /// A managed block inside a shared instructions file (Codex `AGENTS.md`, Gemini `GEMINI.md`).
    Block(PathBuf),
    /// No documented file the tool loads globally; paste `librarian rules --target <t>` output
    /// into the tool's settings (Cursor: Settings > Rules > User Rules).
    Manual,
    /// The target has no notion of rules (`agents`).
    Unsupported,
}

#[derive(Debug, Clone)]
pub struct LibrarianPaths {
    pub home_dir: PathBuf,
    pub config_dir: PathBuf,
    pub data_dir: PathBuf,
}

/// True when `raw` names a directory on this machine rather than a git URL or `owner/repo`:
/// `~`, `.`, `/`, `\\` prefixes, or a Windows drive path such as `C:\skills` or `C:/skills`.
pub fn looks_like_local_path(raw: &str) -> bool {
    let s = raw.trim();
    let b = s.as_bytes();
    let drive = b.len() >= 2
        && b[0].is_ascii_alphabetic()
        && b[1] == b':'
        && (b.len() == 2 || b[2] == b'\\' || b[2] == b'/');
    s.starts_with('~') || s.starts_with('.') || s.starts_with('/') || s.starts_with('\\') || drive
}

/// `fs::canonicalize` without Windows' `\\?\` prefix on ordinary drive paths, which git and
/// most tools do not accept.
pub fn canonicalize(path: &Path) -> std::io::Result<PathBuf> {
    let abs = std::fs::canonicalize(path)?;
    let s = abs.to_string_lossy();
    if let Some(rest) = s.strip_prefix(r"\\?\")
        && rest.as_bytes().get(1) == Some(&b':')
    {
        return Ok(PathBuf::from(rest));
    }
    Ok(abs)
}

/// A folder override from the environment. Set but empty is an error, not "unset": it is what a
/// failed `LIBRARIAN_HOME=$(mktemp -d)` produces, and falling back would write into the real
/// home folder.
fn dir_from_env(var: &str) -> Result<Option<PathBuf>> {
    match env::var_os(var) {
        None => Ok(None),
        Some(dir) if dir.is_empty() => anyhow::bail!(
            "{var} is set but empty; point it at a folder or unset it (did a `$(mktemp -d)` fail?)"
        ),
        Some(dir) => Ok(Some(PathBuf::from(dir))),
    }
}

impl LibrarianPaths {
    pub fn detect() -> Result<Self> {
        // LIBRARIAN_HOME replaces the home folder for everything (CLI folders included). Tests
        // use it because `dirs::home_dir()` ignores $HOME on Windows.
        let home_dir = match dir_from_env("LIBRARIAN_HOME")? {
            Some(dir) => dir,
            None => dirs::home_dir().context(
                "Could not determine the home folder ($HOME is unset); set LIBRARIAN_HOME to a writable folder",
            )?,
        };
        let config_dir = dir_from_env("LIBRARIAN_CONFIG_DIR")?
            .unwrap_or_else(|| home_dir.join(".config").join("librarian"));
        let data_dir = dir_from_env("LIBRARIAN_DATA_DIR")?
            .unwrap_or_else(|| home_dir.join(".local").join("share").join("librarian"));
        Ok(Self {
            home_dir,
            config_dir,
            data_dir,
        })
    }

    pub fn with_home(home_dir: impl AsRef<Path>) -> Self {
        let home = home_dir.as_ref().to_path_buf();
        Self {
            config_dir: home.join(".config").join("librarian"),
            data_dir: home.join(".local").join("share").join("librarian"),
            home_dir: home,
        }
    }

    pub fn config_file(&self) -> PathBuf {
        self.config_dir.join("librarian.toml")
    }

    pub fn lock_file(&self) -> PathBuf {
        self.config_dir.join("librarian.lock")
    }

    pub fn sources_dir(&self) -> PathBuf {
        self.data_dir.join("sources")
    }

    pub fn source_repo_dir(&self, source_name: &str) -> PathBuf {
        self.sources_dir().join(source_name)
    }

    pub fn worktrees_dir(&self) -> PathBuf {
        self.data_dir.join("worktrees")
    }

    pub fn worktree_dir(&self, source_name: &str, slug: &str) -> PathBuf {
        self.worktrees_dir().join(source_name).join(slug)
    }

    /// Directory the Librarian reads a source from: the git cache for `repo` sources, or the
    /// configured directory for local `path` sources.
    pub fn source_dir(&self, source: &SourceConfig) -> PathBuf {
        match &source.path {
            Some(p) => self.resolve_user_path(p),
            None => self.source_repo_dir(&source.name),
        }
    }

    /// Expand `~/` and resolve relative paths against the config dir.
    pub fn resolve_user_path(&self, raw: &str) -> PathBuf {
        let raw = raw.trim();
        if raw == "~" {
            return self.home_dir.clone();
        }
        if let Some(rest) = raw.strip_prefix("~/").or_else(|| raw.strip_prefix("~\\")) {
            return self.home_dir.join(rest);
        }
        let p = PathBuf::from(raw);
        if p.is_absolute() { p } else { self.config_dir.join(p) }
    }

    /// Papercuts (`~/papercuts`): in the home folder, where people and agents without librarian
    /// can find them too.
    pub fn papercuts_dir(&self) -> PathBuf {
        self.home_dir.join("papercuts")
    }

    pub fn state_file(&self) -> PathBuf {
        self.data_dir.join("state.json")
    }

    /// Claude Code's user folder (`~/.claude`).
    pub fn claude_dir(&self) -> PathBuf {
        self.home_dir.join(".claude")
    }

    /// Claude Code's user settings (`~/.claude/settings.json`).
    pub fn claude_settings_file(&self) -> PathBuf {
        self.claude_dir().join("settings.json")
    }

    pub fn claude_installed_plugins_file(&self) -> PathBuf {
        self.home_dir
            .join(".claude")
            .join("plugins")
            .join("installed_plugins.json")
    }

    /// Where Claude Code records the repo of each marketplace it installs plugins from.
    pub fn claude_known_marketplaces_file(&self) -> PathBuf {
        self.home_dir
            .join(".claude")
            .join("plugins")
            .join("known_marketplaces.json")
    }

    pub fn target_skills_dir(&self, target: Target) -> PathBuf {
        match target {
            Target::Claude => self.home_dir.join(".claude").join("skills"),
            Target::Cursor => self.home_dir.join(".cursor").join("skills"),
            Target::Codex => self.home_dir.join(".agents").join("skills"),
            Target::Gemini => self.home_dir.join(".gemini").join("skills"),
            Target::Agents => self.home_dir.join(".agents").join("skills"),
        }
    }

    pub fn target_commands_dir(&self, target: Target) -> Option<PathBuf> {
        match target {
            Target::Claude => Some(self.home_dir.join(".claude").join("commands")),
            // Cursor commands install as manual-only skills under ~/.cursor/skills/<name>/SKILL.md.
            Target::Cursor => None,
            Target::Codex => Some(self.home_dir.join(".codex").join("prompts")),
            Target::Gemini => Some(self.home_dir.join(".gemini").join("commands")),
            Target::Agents => None,
        }
    }

    /// Where earlier versions installed this target's commands (Cursor: `~/.cursor/commands`).
    pub fn legacy_commands_dir(&self, target: Target) -> Option<PathBuf> {
        match target {
            Target::Cursor => Some(self.home_dir.join(".cursor").join("commands")),
            _ => None,
        }
    }

    pub fn legacy_command_path(&self, target: Target, name: &str) -> Option<PathBuf> {
        self.legacy_commands_dir(target)
            .map(|d| d.join(format!("{name}.md")))
    }

    /// Where earlier versions installed this target's skills (Codex: `~/.codex/skills`).
    pub fn legacy_skills_dir(&self, target: Target) -> Option<PathBuf> {
        match target {
            Target::Codex => Some(self.home_dir.join(".codex").join("skills")),
            _ => None,
        }
    }

    /// Every folder that may hold this target's skills: current first, then legacy.
    pub fn skill_dirs(&self, target: Target) -> Vec<PathBuf> {
        let mut dirs = vec![self.target_skills_dir(target)];
        dirs.extend(self.legacy_skills_dir(target));
        dirs
    }

    /// Path of an install recorded in state.json. Skill records under a target that no longer
    /// owns its skill folder (`codex`, from before skills moved to `~/.agents/skills`) point at
    /// the legacy folder they were installed in.
    pub fn record_path(
        &self,
        target: Target,
        kind: crate::config::ArtifactKind,
        name: &str,
    ) -> Option<PathBuf> {
        if kind == crate::config::ArtifactKind::Skill && target.skill_home() != target {
            return self.legacy_skills_dir(target).map(|d| d.join(name));
        }
        self.artifact_path(target, kind, name)
    }

    /// Per-file rules directory, for targets that load one.
    pub fn target_rules_dir(&self, target: Target) -> Option<PathBuf> {
        match target {
            Target::Claude => Some(self.home_dir.join(".claude").join("rules")),
            _ => None,
        }
    }

    pub fn rule_dest(&self, target: Target, name: &str) -> RuleDest {
        match target {
            Target::Claude => RuleDest::File(
                self.home_dir.join(".claude").join("rules").join(format!("{name}.md")),
            ),
            Target::Codex => RuleDest::Block(self.home_dir.join(".codex").join("AGENTS.md")),
            Target::Gemini => RuleDest::Block(self.home_dir.join(".gemini").join("GEMINI.md")),
            Target::Cursor => RuleDest::Manual,
            Target::Agents => RuleDest::Unsupported,
        }
    }

    /// Installed path of a skill, command or file rule (None for block/manual rules and for
    /// commands on targets without a commands folder).
    pub fn artifact_path(
        &self,
        target: Target,
        kind: crate::config::ArtifactKind,
        name: &str,
    ) -> Option<PathBuf> {
        use crate::config::ArtifactKind;
        match kind {
            ArtifactKind::Skill => Some(self.skill_install_path(target, name)),
            ArtifactKind::Command => self.command_install_path(target, name),
            ArtifactKind::Rule => match self.rule_dest(target, name) {
                RuleDest::File(p) => Some(p),
                _ => None,
            },
        }
    }

    pub fn skill_install_path(&self, target: Target, name: &str) -> PathBuf {
        self.target_skills_dir(target).join(name)
    }

    pub fn command_install_path(&self, target: Target, name: &str) -> Option<PathBuf> {
        if target.command_is_skill() {
            return Some(self.skill_install_path(target, name));
        }
        let dir = self.target_commands_dir(target)?;
        let ext = match target {
            Target::Gemini => "toml",
            Target::Claude | Target::Codex => "md",
            Target::Cursor | Target::Agents => return None,
        };
        Some(dir.join(format!("{name}.{ext}")))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn recognises_local_paths_on_every_os() {
        for local in ["~/skills", "~\\skills", "./x", "../x", "/abs", r"C:\Users\me\skills", "c:/skills", r"\\server\share"] {
            assert!(looks_like_local_path(local), "{local}");
        }
        for remote in ["techguysServers/skills", "https://github.com/o/r.git", "git@github.com:o/r.git"] {
            assert!(!looks_like_local_path(remote), "{remote}");
        }
    }

    #[test]
    fn expands_tilde_with_either_separator() {
        let p = LibrarianPaths::with_home("/home/me");
        assert_eq!(p.resolve_user_path("~/a"), PathBuf::from("/home/me").join("a"));
        assert_eq!(p.resolve_user_path("~\\a"), PathBuf::from("/home/me").join("a"));
    }
}
