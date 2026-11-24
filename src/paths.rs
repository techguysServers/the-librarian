use anyhow::{Context, Result};
use std::env;
use std::path::{Path, PathBuf};

use crate::config::Target;

#[derive(Debug, Clone)]
pub struct LibrarianPaths {
    pub home_dir: PathBuf,
    pub config_dir: PathBuf,
    pub data_dir: PathBuf,
}

impl LibrarianPaths {
    pub fn detect() -> Result<Self> {
        let home_dir = dirs::home_dir().context("Could not determine home directory")?;
        let config_dir = match env::var_os("LIBRARIAN_CONFIG_DIR") {
            Some(dir) if !dir.is_empty() => PathBuf::from(dir),
            _ => home_dir.join(".config").join("librarian"),
        };
        let data_dir = match env::var_os("LIBRARIAN_DATA_DIR") {
            Some(dir) if !dir.is_empty() => PathBuf::from(dir),
            _ => home_dir.join(".local").join("share").join("librarian"),
        };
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

    pub fn state_file(&self) -> PathBuf {
        self.data_dir.join("state.json")
    }

    pub fn claude_installed_plugins_file(&self) -> PathBuf {
        self.home_dir
            .join(".claude")
            .join("plugins")
            .join("installed_plugins.json")
    }

    pub fn target_skills_dir(&self, target: Target) -> PathBuf {
        match target {
            Target::Claude => self.home_dir.join(".claude").join("skills"),
            Target::Cursor => self.home_dir.join(".cursor").join("skills"),
            Target::Codex => self.home_dir.join(".codex").join("skills"),
            Target::Gemini => self.home_dir.join(".gemini").join("skills"),
            Target::Agents => self.home_dir.join(".agents").join("skills"),
        }
    }

    pub fn target_commands_dir(&self, target: Target) -> Option<PathBuf> {
        match target {
            Target::Claude => Some(self.home_dir.join(".claude").join("commands")),
            Target::Cursor => Some(self.home_dir.join(".cursor").join("commands")),
            Target::Codex => Some(self.home_dir.join(".codex").join("prompts")),
            Target::Gemini => Some(self.home_dir.join(".gemini").join("commands")),
            Target::Agents => None,
        }
    }

    pub fn skill_install_path(&self, target: Target, name: &str) -> PathBuf {
        self.target_skills_dir(target).join(name)
    }

    pub fn command_install_path(&self, target: Target, name: &str) -> Option<PathBuf> {
        let dir = self.target_commands_dir(target)?;
        let ext = match target {
            Target::Gemini => "toml",
            Target::Claude | Target::Cursor | Target::Codex => "md",
            Target::Agents => return None,
        };
        Some(dir.join(format!("{name}.{ext}")))
    }
}
