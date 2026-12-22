use serde::Deserialize;
use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};

use crate::config::{ArtifactKind, normalize_repo_url};
use crate::frontmatter::parse_markdown;
use crate::hash::{hash_dir, hash_file};
use crate::usage::normalize_remote;

#[derive(Debug, Clone)]
pub struct ClaudePluginArtifact {
    pub plugin_id: String,
    pub version: Option<String>,
    pub commit: Option<String>,
    pub content_hash: String,
    /// Skill folder or command file in the plugin cache.
    pub path: PathBuf,
}

#[derive(Debug, Clone)]
pub struct InstalledPlugin {
    pub id: String,
    pub install_path: PathBuf,
}

#[derive(Debug, Default)]
pub struct ClaudePluginIndex {
    /// Keyed by (kind, name)
    pub artifacts: BTreeMap<(ArtifactKind, String), ClaudePluginArtifact>,
    /// Every enabled plugin install, in `installed_plugins.json` order.
    pub plugins: Vec<InstalledPlugin>,
}

#[derive(Debug, Deserialize)]
struct InstalledPluginsFile {
    #[serde(default)]
    plugins: BTreeMap<String, Vec<InstalledPluginEntry>>,
}

#[derive(Debug, Deserialize)]
struct InstalledPluginEntry {
    #[serde(rename = "installPath")]
    install_path: String,
    #[serde(rename = "gitCommitSha")]
    git_commit_sha: Option<String>,
    version: Option<String>,
}

impl ClaudePluginIndex {
    pub fn scan(installed_plugins_json: &Path) -> Self {
        let mut index = Self::default();
        let Ok(raw) = fs::read_to_string(installed_plugins_json) else {
            return index;
        };
        let Ok(file) = serde_json::from_str::<InstalledPluginsFile>(&raw) else {
            return index;
        };

        for (plugin_id, entries) in file.plugins {
            let Some(entry) = entries.first() else {
                continue;
            };
            let install_path = PathBuf::from(&entry.install_path);
            if !install_path.is_dir() {
                continue;
            }
            index.plugins.push(InstalledPlugin {
                id: plugin_id.clone(),
                install_path: install_path.clone(),
            });
            let commit = entry
                .git_commit_sha
                .clone()
                .or_else(|| entry.version.clone());

            // Skills inside plugin cache
            let skills_dir = install_path.join("skills");
            if let Ok(read_dir) = fs::read_dir(&skills_dir) {
                for item in read_dir.flatten() {
                    let path = item.path();
                    let skill_md = path.join("SKILL.md");
                    if !path.is_dir() || !skill_md.is_file() {
                        continue;
                    }
                    let Some(name) = path.file_name().map(|n| n.to_string_lossy().to_string())
                    else {
                        continue;
                    };
                    if name.starts_with('.') {
                        continue;
                    }
                    let version = fs::read_to_string(&skill_md)
                        .ok()
                        .and_then(|c| parse_markdown(&c).frontmatter.version);
                    let Ok(content_hash) = hash_dir(&path) else {
                        continue;
                    };
                    index.artifacts.insert(
                        (ArtifactKind::Skill, name),
                        ClaudePluginArtifact {
                            plugin_id: plugin_id.clone(),
                            version,
                            commit: commit.clone(),
                            content_hash,
                            path: path.clone(),
                        },
                    );
                }
            }

            // Commands inside plugin cache
            let commands_dir = install_path.join("commands");
            if let Ok(read_dir) = fs::read_dir(&commands_dir) {
                for item in read_dir.flatten() {
                    let path = item.path();
                    if !path.is_file() || path.extension().and_then(|e| e.to_str()) != Some("md") {
                        continue;
                    }
                    let Some(name) = path.file_stem().map(|n| n.to_string_lossy().to_string())
                    else {
                        continue;
                    };
                    if name.starts_with('.') {
                        continue;
                    }
                    let version = fs::read_to_string(&path)
                        .ok()
                        .and_then(|c| parse_markdown(&c).frontmatter.version);
                    let Ok(content_hash) = hash_file(&path) else {
                        continue;
                    };
                    index.artifacts.insert(
                        (ArtifactKind::Command, name),
                        ClaudePluginArtifact {
                            plugin_id: plugin_id.clone(),
                            version,
                            commit: commit.clone(),
                            content_hash,
                            path: path.clone(),
                        },
                    );
                }
            }
        }

        index
    }

    pub fn get(&self, kind: ArtifactKind, name: &str) -> Option<&ClaudePluginArtifact> {
        self.artifacts.get(&(kind, name.to_string()))
    }

    /// The native install of a source item that comes from plugin `plugin` (the lock's `plugin`
    /// field): the same kind and name, from an installed plugin whose id is `<plugin>@<marketplace>`.
    /// Claude Code already loads it, so a copy in `~/.claude` would load it twice.
    pub fn provides(
        &self,
        plugin: &str,
        kind: ArtifactKind,
        name: &str,
    ) -> Option<&ClaudePluginArtifact> {
        self.get(kind, name)
            .filter(|a| a.plugin_id.split('@').next() == Some(plugin))
    }
}

/// The repo behind each marketplace Claude Code knows, as `owner/name`. Marketplaces added from a
/// folder or a plain URL have none.
pub fn marketplace_repos(known_marketplaces_json: &Path) -> BTreeMap<String, String> {
    let Some(serde_json::Value::Object(known)) =
        fs::read_to_string(known_marketplaces_json).ok().and_then(|raw| serde_json::from_str(&raw).ok())
    else {
        return BTreeMap::new();
    };
    known
        .iter()
        .filter_map(|(name, entry)| {
            let source = &entry["source"];
            let repo = match source["source"].as_str()? {
                "github" => source["repo"].as_str()?,
                "git" => source["url"].as_str()?,
                _ => return None,
            };
            Some((name.clone(), normalize_remote(&normalize_repo_url(repo))?))
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_the_repo_of_each_marketplace() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("known_marketplaces.json");
        assert!(marketplace_repos(&file).is_empty(), "no file");
        fs::write(
            &file,
            r#"{
              "a": { "source": { "source": "github", "repo": "Acme/Skills" }, "installLocation": "/x" },
              "b": { "source": { "source": "git", "url": "git@github.com:acme/tools.git" } },
              "c": { "source": { "source": "directory", "path": "/somewhere/else" } },
              "d": {}
            }"#,
        )
        .unwrap();
        let repos = marketplace_repos(&file);
        assert_eq!(repos.len(), 2, "{repos:?}");
        assert_eq!(repos["a"], "acme/skills");
        assert_eq!(repos["b"], "acme/tools");
    }
}
