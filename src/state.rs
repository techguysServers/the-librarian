use anyhow::{Context, Result};
use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::fs;
use std::path::Path;

use crate::config::{ArtifactKind, Target};

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct MachineState {
    #[serde(default = "default_version")]
    pub version: u32,
    /// Keyed by "<target>:<kind>:<name>"
    #[serde(default)]
    pub installed: BTreeMap<String, InstalledRecord>,
    /// Cached upstream HEAD per git source, used by `status --remote-ttl`.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub remote_cache: BTreeMap<String, RemoteCacheEntry>,
    /// The last check for a newer librarian release (see `self_update`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub release_check: Option<ReleaseCheck>,
}

/// The newest release seen and when the check ran. A failed check keeps the last `latest` and
/// still moves `checked_at`, so an offline machine asks again only after the TTL.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct ReleaseCheck {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub latest: Option<String>,
    pub checked_at: DateTime<Utc>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RemoteCacheEntry {
    pub repo: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub git_ref: Option<String>,
    pub commit: String,
    pub checked_at: DateTime<Utc>,
}

fn default_version() -> u32 {
    1
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct InstalledRecord {
    pub target: Target,
    pub kind: ArtifactKind,
    pub name: String,
    pub source: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub plugin: Option<String>,
    pub commit: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub version: Option<String>,
    pub source_hash: String,
    pub installed_hash: String,
    pub synced_at: DateTime<Utc>,
}

impl MachineState {
    pub fn key(target: Target, kind: ArtifactKind, name: &str) -> String {
        format!("{}:{}:{}", target.as_str(), kind.as_str(), name)
    }

    pub fn load_or_default(path: &Path) -> Result<Self> {
        if !path.exists() {
            return Ok(Self {
                version: 1,
                installed: BTreeMap::new(),
                remote_cache: BTreeMap::new(),
                release_check: None,
            });
        }
        let raw = fs::read_to_string(path)
            .with_context(|| format!("Failed to read state {}", path.display()))?;
        let state: MachineState = serde_json::from_str(&raw)
            .with_context(|| format!("Failed to parse state {}", path.display()))?;
        Ok(state)
    }

    pub fn save(&self, path: &Path) -> Result<()> {
        let body =
            serde_json::to_string_pretty(self).context("Failed to serialize state.json")?;
        // Atomic: `status` in a hook may read it while a background run writes it.
        crate::usage::state::write_atomic(path, &body)
    }

    /// Save only the cached checks, onto the file as it is now: a command that changes no
    /// installs (`status`) must not put back the records it read before a sync that ran meanwhile.
    pub fn save_checks(&self, path: &Path) -> Result<()> {
        let mut now = Self::load_or_default(path)?;
        now.remote_cache = self.remote_cache.clone();
        now.release_check = self.release_check.clone();
        now.save(path)
    }

    pub fn get(&self, target: Target, kind: ArtifactKind, name: &str) -> Option<&InstalledRecord> {
        self.installed.get(&Self::key(target, kind, name))
    }

    pub fn upsert(&mut self, record: InstalledRecord) {
        let key = Self::key(record.target, record.kind, &record.name);
        self.installed.insert(key, record);
    }

    pub fn remove(&mut self, target: Target, kind: ArtifactKind, name: &str) {
        self.installed.remove(&Self::key(target, kind, name));
    }

    pub fn set_remote_commit(
        &mut self,
        source: &str,
        repo: &str,
        git_ref: Option<&str>,
        commit: &str,
        checked_at: DateTime<Utc>,
    ) {
        self.remote_cache.insert(
            source.to_string(),
            RemoteCacheEntry {
                repo: repo.to_string(),
                git_ref: git_ref.map(str::to_string),
                commit: commit.to_string(),
                checked_at,
            },
        );
    }

    pub fn fresh_remote_commit(
        &self,
        source: &str,
        repo: &str,
        git_ref: Option<&str>,
        ttl: chrono::Duration,
        now: DateTime<Utc>,
    ) -> Option<&str> {
        if ttl <= chrono::Duration::zero() {
            return None;
        }
        let entry = self.remote_cache.get(source)?;
        if entry.repo != repo || entry.git_ref.as_deref() != git_ref {
            return None;
        }
        let age = now.signed_duration_since(entry.checked_at);
        if age >= chrono::Duration::zero() && age < ttl {
            Some(entry.commit.as_str())
        } else {
            None
        }
    }
}
