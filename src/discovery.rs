use anyhow::{Context, Result, bail};
use serde::Deserialize;
use std::collections::BTreeSet;
use std::fs;
use std::path::{Path, PathBuf};

use crate::config::{ArtifactKind, SourceConfig};
use crate::frontmatter::parse_markdown;
use crate::hash::{hash_dir, hash_file};
use crate::lock::LockedArtifact;

#[derive(Debug, Deserialize)]
struct MarketplaceManifest {
    #[serde(default)]
    plugins: Vec<MarketplacePlugin>,
}

#[derive(Debug, Deserialize)]
struct MarketplacePlugin {
    name: String,
    source: PluginSource,
    /// Skill folders this plugin lists explicitly, relative to its `source`. Several plugins can
    /// share one `source` (`"./"`) and pick different skills from it.
    #[serde(default)]
    skills: Option<PathList>,
}

#[derive(Debug, Deserialize)]
#[serde(untagged)]
enum PathList {
    One(String),
    Many(Vec<String>),
}

impl PathList {
    fn paths(&self) -> Vec<&str> {
        match self {
            PathList::One(p) => vec![p.as_str()],
            PathList::Many(v) => v.iter().map(String::as_str).collect(),
        }
    }
}

#[derive(Debug, Deserialize)]
#[serde(untagged)]
enum PluginSource {
    Local(String),
    #[allow(dead_code)]
    External(serde_json::Value),
}

pub struct DiscoveryResult {
    pub artifacts: Vec<LockedArtifact>,
    pub warnings: Vec<String>,
}

pub fn discover_source(repo_dir: &Path, source: &SourceConfig) -> Result<DiscoveryResult> {
    let mut artifacts = Vec::new();
    let mut warnings = Vec::new();

    let marketplace_path = repo_dir.join(".claude-plugin").join("marketplace.json");
    if marketplace_path.exists() {
        let raw = fs::read_to_string(&marketplace_path)
            .with_context(|| format!("Failed to read {}", marketplace_path.display()))?;
        let manifest: MarketplaceManifest = serde_json::from_str(&raw)
            .with_context(|| format!("Invalid JSON in {}", marketplace_path.display()))?;

        let wanted_plugins: BTreeSet<&str> = source.plugins.iter().map(|s| s.as_str()).collect();
        let mut matched_plugins = BTreeSet::new();

        for plugin in &manifest.plugins {
            if !wanted_plugins.is_empty() && !wanted_plugins.contains(plugin.name.as_str()) {
                continue;
            }
            matched_plugins.insert(plugin.name.as_str());

            match &plugin.source {
                PluginSource::Local(rel) => {
                    let clean_rel = rel.trim_start_matches("./");
                    let plugin_dir = repo_dir.join(clean_rel);
                    if !plugin_dir.exists() {
                        warnings.push(format!(
                            "Plugin '{}' path '{}' does not exist in '{}'",
                            plugin.name, clean_rel, source.name
                        ));
                        continue;
                    }
                    let before = artifacts.len();
                    let listed: Option<Vec<PathBuf>> = plugin.skills.as_ref().map(|list| {
                        list.paths()
                            .into_iter()
                            .map(|p| plugin_dir.join(p.trim_start_matches("./")))
                            .collect()
                    });
                    collect_dir_artifacts(
                        repo_dir,
                        &plugin_dir,
                        Some(&plugin.name),
                        listed.as_deref(),
                        source,
                        &mut artifacts,
                    )?;
                    if artifacts.len() == before {
                        warnings.push(format!(
                            "Plugin '{}' in '{}' has no skills, commands or rules{}; nothing to install from it.",
                            plugin.name,
                            source.name,
                            if source.skills.is_empty() { "" } else { " matching your `skills` filter" }
                        ));
                    }
                }
                PluginSource::External(_) => {
                    if !wanted_plugins.is_empty() {
                        warnings.push(format!(
                            "Plugin '{}' in '{}' points to an external repo; add it as its own [[sources]] entry instead.",
                            plugin.name, source.name
                        ));
                    }
                }
            }
        }

        for wanted in &wanted_plugins {
            if !matched_plugins.contains(wanted) {
                bail!(
                    "Plugin '{}' not found in marketplace '{}' ({})",
                    wanted,
                    source.name,
                    marketplace_path.display()
                );
            }
        }
    } else {
        if !source.plugins.is_empty() {
            warnings.push(format!(
                "Source '{}' is not a marketplace repo; ignoring `plugins` filter.",
                source.name
            ));
        }
        collect_dir_artifacts(repo_dir, repo_dir, None, None, source, &mut artifacts)?;
        if artifacts.is_empty() {
            warnings.push(format!(
                "Source '{}' has no skills/*/SKILL.md, commands/*.md or rules/*.md{}.",
                source.name,
                if source.skills.is_empty() { "" } else { " matching your `skills` filter" }
            ));
        }
    }

    artifacts.sort_by(|a, b| a.kind.cmp(&b.kind).then_with(|| a.name.cmp(&b.name)));
    Ok(DiscoveryResult {
        artifacts,
        warnings,
    })
}

fn collect_dir_artifacts(
    repo_root: &Path,
    base_dir: &Path,
    plugin_name: Option<&str>,
    listed_skills: Option<&[PathBuf]>,
    source: &SourceConfig,
    out: &mut Vec<LockedArtifact>,
) -> Result<()> {
    let wanted_skills: BTreeSet<&str> = source.skills.iter().map(|s| s.as_str()).collect();

    // 1. Skills: the folders the plugin lists (each a skill, or a folder of skills), else
    //    <base_dir>/skills/*/SKILL.md (or a root SKILL.md)
    let skills_root = base_dir.join("skills");
    let skill_dirs: Option<Vec<PathBuf>> = match listed_skills {
        Some(listed) => {
            let mut dirs = Vec::new();
            for dir in listed {
                if dir.join("SKILL.md").is_file() {
                    dirs.push(dir.clone());
                } else if dir.is_dir() {
                    dirs.extend(sorted_subdirs(dir)?);
                }
            }
            Some(dirs)
        }
        None if skills_root.is_dir() => Some(sorted_subdirs(&skills_root)?),
        None => None,
    };
    if let Some(skill_dirs) = skill_dirs {
        for skill_dir in skill_dirs {
            let skill_md = skill_dir.join("SKILL.md");
            if !skill_md.is_file() {
                continue;
            }
            let dir_name = skill_dir
                .file_name()
                .map(|n| n.to_string_lossy().to_string())
                .unwrap_or_default();
            if dir_name.starts_with('.') || dir_name.is_empty() {
                continue;
            }
            if !wanted_skills.is_empty() && !wanted_skills.contains(dir_name.as_str()) {
                continue;
            }
            let content = fs::read_to_string(&skill_md)
                .with_context(|| format!("Failed to read {}", skill_md.display()))?;
            let parsed = parse_markdown(&content);
            let rel_path = relative_posix(repo_root, &skill_dir)?;
            let source_hash = hash_dir(&skill_dir)?;
            out.push(LockedArtifact {
                kind: ArtifactKind::Skill,
                name: dir_name,
                plugin: plugin_name.map(|s| s.to_string()),
                version: parsed.frontmatter.version,
                rel_path,
                source_hash,
            });
        }
    } else if base_dir.join("SKILL.md").is_file() {
        let skill_md = base_dir.join("SKILL.md");
        let content = fs::read_to_string(&skill_md)
            .with_context(|| format!("Failed to read {}", skill_md.display()))?;
        let parsed = parse_markdown(&content);
        let name = parsed
            .frontmatter
            .name
            .unwrap_or_else(|| source.name.clone());
        if wanted_skills.is_empty() || wanted_skills.contains(name.as_str()) {
            let rel_path = relative_posix(repo_root, base_dir)?;
            let source_hash = hash_dir(base_dir)?;
            out.push(LockedArtifact {
                kind: ArtifactKind::Skill,
                name,
                plugin: plugin_name.map(|s| s.to_string()),
                version: parsed.frontmatter.version,
                rel_path,
                source_hash,
            });
        }
    }

    // 2. Commands under <base_dir>/commands/*.md
    if source.commands {
        let commands_root = base_dir.join("commands");
        if commands_root.is_dir() {
            for cmd_file in sorted_md_files(&commands_root)? {
                let stem = cmd_file
                    .file_stem()
                    .map(|s| s.to_string_lossy().to_string())
                    .unwrap_or_default();
                if stem.starts_with('.') || stem.is_empty() {
                    continue;
                }
                let content = fs::read_to_string(&cmd_file)
                    .with_context(|| format!("Failed to read {}", cmd_file.display()))?;
                let parsed = parse_markdown(&content);
                let rel_path = relative_posix(repo_root, &cmd_file)?;
                let source_hash = hash_file(&cmd_file)?;
                out.push(LockedArtifact {
                    kind: ArtifactKind::Command,
                    name: stem,
                    plugin: plugin_name.map(|s| s.to_string()),
                    version: parsed.frontmatter.version,
                    rel_path,
                    source_hash,
                });
            }
        }
    }

    // 3. Rules under <base_dir>/rules/*.md
    if source.rules {
        let rules_root = base_dir.join("rules");
        if rules_root.is_dir() {
            for rule_file in sorted_md_files(&rules_root)? {
                let stem = rule_file
                    .file_stem()
                    .map(|s| s.to_string_lossy().to_string())
                    .unwrap_or_default();
                if stem.starts_with('.') || stem.is_empty() {
                    continue;
                }
                let content = fs::read_to_string(&rule_file)
                    .with_context(|| format!("Failed to read {}", rule_file.display()))?;
                let parsed = parse_markdown(&content);
                out.push(LockedArtifact {
                    kind: ArtifactKind::Rule,
                    name: stem,
                    plugin: plugin_name.map(|s| s.to_string()),
                    version: parsed.frontmatter.version,
                    rel_path: relative_posix(repo_root, &rule_file)?,
                    source_hash: hash_file(&rule_file)?,
                });
            }
        }
    }

    Ok(())
}

fn sorted_subdirs(dir: &Path) -> Result<Vec<PathBuf>> {
    let mut dirs = Vec::new();
    for entry in fs::read_dir(dir).with_context(|| format!("Failed to read {}", dir.display()))? {
        let entry = entry?;
        let path = entry.path();
        if path.is_dir() {
            dirs.push(path);
        }
    }
    dirs.sort();
    Ok(dirs)
}

fn sorted_md_files(dir: &Path) -> Result<Vec<PathBuf>> {
    let mut files = Vec::new();
    for entry in fs::read_dir(dir).with_context(|| format!("Failed to read {}", dir.display()))? {
        let entry = entry?;
        let path = entry.path();
        if path.is_file() && path.extension().and_then(|e| e.to_str()) == Some("md") {
            files.push(path);
        }
    }
    files.sort();
    Ok(files)
}

fn relative_posix(root: &Path, path: &Path) -> Result<String> {
    let rel = path.strip_prefix(root).with_context(|| {
        format!(
            "Path {} is not inside repo {}",
            path.display(),
            root.display()
        )
    })?;
    let s = rel.to_string_lossy().replace('\\', "/");
    if s.is_empty() {
        Ok(".".to_string())
    } else {
        Ok(s)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn skill(root: &Path, name: &str) {
        let dir = root.join("skills").join(name);
        fs::create_dir_all(&dir).unwrap();
        fs::write(dir.join("SKILL.md"), format!("---\nname: {name}\ndescription: d\n---\nbody\n")).unwrap();
    }

    #[test]
    fn plugins_sharing_a_source_install_only_the_skills_they_list() {
        let repo = tempfile::tempdir().unwrap();
        for name in ["docx", "pdf", "art", "unlisted"] {
            skill(repo.path(), name);
        }
        fs::create_dir_all(repo.path().join(".claude-plugin")).unwrap();
        fs::write(
            repo.path().join(".claude-plugin/marketplace.json"),
            r#"{"plugins": [
                {"name": "documents", "source": "./", "skills": ["./skills/docx", "./skills/pdf"]},
                {"name": "examples", "source": "./", "skills": "./skills/art"}
            ]}"#,
        )
        .unwrap();
        let names = |plugins: &[&str]| -> Vec<(String, Option<String>)> {
            let source = SourceConfig {
                name: "s".into(),
                plugins: plugins.iter().map(|p| p.to_string()).collect(),
                ..Default::default()
            };
            discover_source(repo.path(), &source)
                .unwrap()
                .artifacts
                .into_iter()
                .map(|a| (a.name, a.plugin))
                .collect()
        };
        assert_eq!(names(&["examples"]), vec![("art".into(), Some("examples".into()))]);
        assert_eq!(
            names(&["documents"]),
            vec![("docx".into(), Some("documents".into())), ("pdf".into(), Some("documents".into()))]
        );
    }

    #[test]
    fn a_listed_folder_of_skills_installs_each_skill_in_it() {
        let repo = tempfile::tempdir().unwrap();
        skill(repo.path(), "one");
        skill(repo.path(), "two");
        fs::create_dir_all(repo.path().join(".claude-plugin")).unwrap();
        fs::write(
            repo.path().join(".claude-plugin/marketplace.json"),
            r#"{"plugins": [{"name": "p", "source": "./", "skills": ["./skills"]}]}"#,
        )
        .unwrap();
        let found = discover_source(repo.path(), &SourceConfig { name: "s".into(), ..Default::default() }).unwrap();
        let names: Vec<_> = found.artifacts.iter().map(|a| a.name.as_str()).collect();
        assert_eq!(names, ["one", "two"]);
    }
}
