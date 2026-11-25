//! `librarian new <kind> <name> --from <existing>`: copy any skill, command or rule (from a
//! source, a Claude plugin, a CLI folder or a path) into a local source under a new name.
//!
//! A skill copied from a source records where it came from in its frontmatter:
//! `metadata.forked-from: "<source>:<name>@<short hash>"`. `doctor` compares that hash with the
//! original's current one and says when the original changed after you copied it.

use anyhow::{Context, Result, bail};
use std::fs;
use std::path::{Path, PathBuf};
use walkdir::WalkDir;

use crate::claude_plugins::ClaudePluginIndex;
use crate::config::{ArtifactKind, Config};
use crate::hash::{short_hash, should_ignore_rel};
use crate::lock::Lockfile;
use crate::paths::{LibrarianPaths, looks_like_local_path};
use crate::scaffold::{artifact_source_path, choose_candidate, find_candidates, mdc_to_rule, validate_name};

/// What `--from` resolved to.
#[derive(Debug, Clone)]
pub struct Origin {
    /// Skill folder, or command/rule file.
    pub path: PathBuf,
    /// Where it came from, for messages ("source techguys", "Claude plugin x", "cursor folder").
    pub label: String,
    /// `<source>:<name>@<short hash>` when the original is in librarian.lock and can be tracked.
    pub tracked: Option<String>,
}

/// A parsed `forked-from` value.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ForkRef {
    pub source: String,
    pub name: String,
    pub hash: String,
}

impl ForkRef {
    pub fn parse(raw: &str) -> Option<Self> {
        let (left, hash) = raw.trim().rsplit_once('@')?;
        let (source, name) = left.split_once(':')?;
        if source.is_empty() || name.is_empty() || hash.is_empty() {
            return None;
        }
        Some(Self { source: source.into(), name: name.into(), hash: hash.into() })
    }
}

/// Find the item `--from` names: a path, `<name>`, `<source>:<name>` or `<plugin>:<name>`
/// (a leading `/` is allowed for commands).
pub fn find_origin(
    paths: &LibrarianPaths,
    config: &Config,
    lock: &Lockfile,
    kind: ArtifactKind,
    query: &str,
) -> Result<Origin> {
    let q = query.trim();
    let as_path = paths.resolve_user_path(q);
    if looks_like_local_path(q) && as_path.exists() {
        return origin_from_path(kind, &as_path);
    }

    let bare = q.trim_start_matches('/');
    let (qualifier, name) = match bare.split_once(':') {
        Some((qual, n)) => (Some(qual), n),
        None => (None, bare),
    };

    // 1. Managed items in librarian.lock.
    let mut found = Vec::new();
    for src in &config.sources {
        let Some(locked) = lock.sources.get(&src.name) else { continue };
        for a in locked.artifacts.iter().filter(|a| a.kind == kind && a.name == name) {
            let qual_ok = qualifier.is_none_or(|qq| qq == src.name || a.plugin.as_deref() == Some(qq));
            if qual_ok {
                let dir = paths.source_dir(src);
                let path = if a.rel_path == "." { dir } else { dir.join(&a.rel_path) };
                found.push(Origin {
                    path,
                    label: format!("source '{}'", src.name),
                    tracked: Some(format!("{}:{}@{}", src.name, a.name, short_hash(&a.source_hash))),
                });
            }
        }
    }
    match found.len() {
        1 => return Ok(found.remove(0)),
        0 => {}
        _ => {
            let names: Vec<String> = found
                .iter()
                .filter_map(|o| o.tracked.as_deref().and_then(|t| t.split('@').next()).map(str::to_string))
                .collect();
            bail!("Several sources provide {kind} '{name}': {}. Pick one with --from <source>:{name}", names.join(", "));
        }
    }

    // 2. Claude Code plugins.
    let plugins = ClaudePluginIndex::scan(&paths.claude_installed_plugins_file());
    if let Some(p) = plugins.artifacts.get(&(kind, name.to_string()))
        && qualifier.is_none_or(|qq| p.plugin_id.split('@').next() == Some(qq))
    {
        return Ok(Origin { path: p.path.clone(), label: format!("Claude plugin {}", p.plugin_id), tracked: None });
    }

    // 3. Unmanaged copies in CLI folders.
    let candidates = find_candidates(paths, name, Some(kind), None);
    if candidates.is_empty() {
        bail!(
            "No {kind} named '{q}' in librarian.lock, a Claude plugin or a CLI folder. `librarian status --all` lists them; a path to a skill folder or file works too."
        );
    }
    let c = choose_candidate(name, &candidates)?;
    Ok(Origin { path: c.path, label: format!("{} folder", c.target), tracked: None })
}

fn origin_from_path(kind: ArtifactKind, path: &Path) -> Result<Origin> {
    let path = match kind {
        ArtifactKind::Skill if path.is_file() && path.file_name().is_some_and(|f| f == "SKILL.md") => {
            path.parent().unwrap_or(path).to_path_buf()
        }
        ArtifactKind::Skill if path.join("SKILL.md").is_file() => path.to_path_buf(),
        ArtifactKind::Skill => bail!("{} is not a skill folder (no SKILL.md)", path.display()),
        _ if path.is_file() => path.to_path_buf(),
        _ => bail!("{} is not a {kind} file", path.display()),
    };
    Ok(Origin { label: path.display().to_string(), path, tracked: None })
}

/// Copy `origin` into `source_dir` as `new_name`. Returns the file to edit.
pub fn fork(
    origin: &Origin,
    source_dir: &Path,
    kind: ArtifactKind,
    new_name: &str,
    description: Option<&str>,
) -> Result<PathBuf> {
    validate_name(new_name)?;
    let dest = artifact_source_path(source_dir, kind, new_name);
    if dest.exists() {
        bail!("{} already exists", dest.display());
    }
    let desc = description.map(str::trim).filter(|d| !d.is_empty());
    match kind {
        ArtifactKind::Skill => {
            copy_dir(&origin.path, &dest)?;
            let file = dest.join("SKILL.md");
            let raw = fs::read_to_string(&file).with_context(|| format!("Failed to read {}", file.display()))?;
            fs::write(&file, rewrite_frontmatter(&raw, Some(new_name), desc, origin.tracked.as_deref()))?;
            Ok(file)
        }
        ArtifactKind::Command | ArtifactKind::Rule => {
            let mut raw = fs::read_to_string(&origin.path)
                .with_context(|| format!("Failed to read {}", origin.path.display()))?;
            if kind == ArtifactKind::Rule && origin.path.extension().is_some_and(|e| e == "mdc") {
                raw = mdc_to_rule(&raw);
            }
            if let Some(parent) = dest.parent() {
                fs::create_dir_all(parent)?;
            }
            let body = if desc.is_some() { rewrite_frontmatter(&raw, None, desc, None) } else { raw };
            fs::write(&dest, body)?;
            Ok(dest)
        }
    }
}

fn copy_dir(from: &Path, to: &Path) -> Result<()> {
    for entry in WalkDir::new(from).follow_links(false) {
        let entry = entry?;
        let rel = entry.path().strip_prefix(from)?;
        if rel.as_os_str().is_empty() || should_ignore_rel(rel) {
            continue;
        }
        let out = to.join(rel);
        if entry.file_type().is_dir() {
            fs::create_dir_all(&out)?;
        } else if entry.file_type().is_file() {
            if let Some(p) = out.parent() {
                fs::create_dir_all(p)?;
            }
            fs::copy(entry.path(), &out)?;
        }
    }
    fs::create_dir_all(to)?;
    Ok(())
}

fn is_top_level_key(line: &str, key: &str) -> bool {
    line.strip_prefix(key).is_some_and(|rest| rest.starts_with(':'))
}

fn is_continuation(line: &str) -> bool {
    line.starts_with(' ') || line.starts_with('\t') || line.trim().is_empty()
}

/// Set `name`, `description` and `metadata.forked-from` in a markdown file's frontmatter, keeping
/// every other line as it is. Output uses `\n` line endings.
pub fn rewrite_frontmatter(
    raw: &str,
    name: Option<&str>,
    description: Option<&str>,
    forked_from: Option<&str>,
) -> String {
    let text = raw.replace("\r\n", "\n");
    let text = text.strip_prefix('\u{feff}').unwrap_or(&text);
    let q = |s: &str| serde_json::to_string(s).unwrap_or_default();

    let (mut fm, body): (Vec<String>, String) = match text.strip_prefix("---\n").and_then(|rest| {
        let end = rest.lines().position(|l| l == "---")?;
        let lines: Vec<&str> = rest.lines().collect();
        let body = lines[end + 1..].join("\n");
        Some((lines[..end].iter().map(|l| l.to_string()).collect(), body))
    }) {
        Some((fm, body)) => (fm, body),
        None => (Vec::new(), text.to_string()),
    };

    // Remove a key and its indented continuation lines; return where it was.
    let take = |fm: &mut Vec<String>, key: &str| -> Option<usize> {
        let i = fm.iter().position(|l| is_top_level_key(l, key))?;
        let mut j = i + 1;
        while j < fm.len() && is_continuation(&fm[j]) {
            j += 1;
        }
        fm.drain(i..j);
        Some(i)
    };

    if let Some(n) = name {
        let at = take(&mut fm, "name").unwrap_or(0);
        fm.insert(at, format!("name: {n}"));
    }
    if let Some(d) = description {
        let at = take(&mut fm, "description").unwrap_or_else(|| fm.iter().position(|l| is_top_level_key(l, "name")).map_or(0, |i| i + 1));
        fm.insert(at, format!("description: {}", q(d)));
    }
    if let Some(f) = forked_from {
        match fm.iter().position(|l| is_top_level_key(l, "metadata")) {
            Some(i) if fm[i]["metadata:".len()..].trim().is_empty() => {
                let mut j = i + 1;
                let mut indent = "  ".to_string();
                if let Some(next) = fm.get(j).filter(|l| is_continuation(l) && !l.trim().is_empty()) {
                    indent = next.chars().take_while(|c| c.is_whitespace()).collect();
                }
                while j < fm.len() && is_continuation(&fm[j]) {
                    if fm[j].trim_start().starts_with("forked-from:") {
                        fm.remove(j);
                    } else {
                        j += 1;
                    }
                }
                fm.insert(i + 1, format!("{indent}forked-from: {}", q(f)));
            }
            // `metadata: {...}` on one line: leave it alone rather than rewrite flow YAML.
            Some(_) => {}
            None => {
                fm.push("metadata:".into());
                fm.push(format!("  forked-from: {}", q(f)));
            }
        }
    }

    let mut out = String::from("---\n");
    for l in &fm {
        out.push_str(l);
        out.push('\n');
    }
    out.push_str("---\n");
    out.push_str(&body);
    if !out.ends_with('\n') {
        out.push('\n');
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rewrites_name_and_adds_forked_from_under_existing_metadata() {
        let src = "---\nname: pr\ndescription: >\n  Write a PR body.\n  Use when asked.\nmetadata:\n    version: 1.2.0\n---\n# PR\nbody\n";
        let out = rewrite_frontmatter(src, Some("pr-mine"), None, Some("techguys:pr@abc1234"));
        assert_eq!(
            out,
            "---\nname: pr-mine\ndescription: >\n  Write a PR body.\n  Use when asked.\nmetadata:\n    forked-from: \"techguys:pr@abc1234\"\n    version: 1.2.0\n---\n# PR\nbody\n"
        );
        let parsed = crate::frontmatter::parse_markdown(&out);
        assert!(parsed.yaml_valid);
        assert_eq!(parsed.frontmatter.forked_from.as_deref(), Some("techguys:pr@abc1234"));
    }

    #[test]
    fn replaces_multiline_description_and_creates_metadata() {
        let src = "---\r\nname: x\r\ndescription: |\r\n  old\r\n  text\r\n---\r\nbody";
        let out = rewrite_frontmatter(src, Some("y"), Some("New: one line."), Some("s:x@1"));
        assert_eq!(out, "---\nname: y\ndescription: \"New: one line.\"\nmetadata:\n  forked-from: \"s:x@1\"\n---\nbody\n");
    }

    #[test]
    fn adds_frontmatter_when_missing() {
        let out = rewrite_frontmatter("# Hi\n", Some("hi"), None, None);
        assert_eq!(out, "---\nname: hi\n---\n# Hi\n");
    }

    #[test]
    fn parses_fork_refs() {
        assert_eq!(
            ForkRef::parse("techguys:pr@abc1234"),
            Some(ForkRef { source: "techguys".into(), name: "pr".into(), hash: "abc1234".into() })
        );
        assert_eq!(ForkRef::parse("nope"), None);
    }
}
