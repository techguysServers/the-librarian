use anyhow::{Context, Result};
use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::fs;
use std::path::Path;

use crate::config::ArtifactKind;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Lockfile {
    #[serde(default = "default_version")]
    pub version: u32,
    #[serde(default)]
    pub sources: BTreeMap<String, LockedSource>,
}

fn default_version() -> u32 {
    1
}

impl Default for Lockfile {
    fn default() -> Self {
        Self {
            version: 1,
            sources: BTreeMap::new(),
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct LockedSource {
    pub repo: String,
    pub commit: String,
    pub resolved_at: DateTime<Utc>,
    #[serde(default)]
    pub artifacts: Vec<LockedArtifact>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct LockedArtifact {
    pub kind: ArtifactKind,
    pub name: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub plugin: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub version: Option<String>,
    pub rel_path: String,
    pub source_hash: String,
}

impl Lockfile {
    pub fn load_or_default(path: &Path) -> Result<Self> {
        if !path.exists() {
            return Ok(Self::default());
        }
        let raw = fs::read_to_string(path)
            .with_context(|| format!("Failed to read lockfile {}", path.display()))?;
        let lock: Lockfile = toml::from_str(&raw)
            .with_context(|| format!("Failed to parse lockfile {}", path.display()))?;
        Ok(lock)
    }

    pub fn save(&self, path: &Path) -> Result<()> {
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent).with_context(|| format!("Failed to create {}", parent.display()))?;
        }
        // The built-in `librarian` skill belongs to the binary, not to the shared lockfile.
        let mut lock = self.clone();
        lock.sources.remove(crate::config::BUILTIN_SOURCE);
        let body = toml::to_string_pretty(&lock).context("Failed to serialize librarian.lock")?;
        let header = "# Managed by The Librarian. Commit this file alongside librarian.toml.\n\n";
        fs::write(path, format!("{header}{body}"))
            .with_context(|| format!("Failed to write {}", path.display()))?;
        Ok(())
    }
}
