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
            });
        }
        let raw = fs::read_to_string(path)
            .with_context(|| format!("Failed to read state {}", path.display()))?;
        let state: MachineState = serde_json::from_str(&raw)
            .with_context(|| format!("Failed to parse state {}", path.display()))?;
        Ok(state)
    }

    pub fn save(&self, path: &Path) -> Result<()> {
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent).with_context(|| format!("Failed to create {}", parent.display()))?;
        }
        let body =
            serde_json::to_string_pretty(self).context("Failed to serialize state.json")?;
        fs::write(path, body).with_context(|| format!("Failed to write {}", path.display()))?;
        Ok(())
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
}
