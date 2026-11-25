use anyhow::{Context, Result};
use serde::Serialize;
use std::fs;
use std::path::Path;
use walkdir::WalkDir;

use crate::config::Target;
use crate::frontmatter::parse_markdown;
use crate::hash::{hash_entries, should_ignore_rel};
use crate::refs::{RefContext, is_translatable, rewrite_refs};

#[derive(Serialize)]
struct GeminiCommand {
    #[serde(skip_serializing_if = "Option::is_none")]
    description: Option<String>,
    prompt: String,
}

/// Translate a Claude-style command markdown file for a given CLI target.
///
/// Every target gets plugin references flattened (`/engineering:review` -> `/review`) because the
/// Librarian installs commands without a plugin namespace, Claude included.
/// For Cursor, commands become manual-only skills (`~/.cursor/skills/<name>/SKILL.md` with
/// `disable-model-invocation: true`), matching Cursor's `/migrate-to-skills` format so they work
/// across Cursor IDE, Cursor CLI, Cloud Agents, and T3 Code.
pub fn translate_command(name: &str, raw_md: &str, ctx: &RefContext, target: Target) -> Result<String> {
    let rewritten = rewrite_refs(raw_md, ctx);
    match target {
        Target::Claude | Target::Agents => Ok(rewritten),
        Target::Cursor => {
            let parsed = parse_markdown(&rewritten);
            let mut out = String::new();
            out.push_str("---\n");
            out.push_str(&format!("name: {name}\n"));
            if let Some(desc) = &parsed.frontmatter.description {
                out.push_str(&format!("description: {}\n", yaml_quote(desc)));
            }
            out.push_str("disable-model-invocation: true\n");
            out.push_str("---\n\n");
            out.push_str(parsed.body.trim_start_matches('\n'));
            if !out.ends_with('\n') {
                out.push('\n');
            }
            Ok(out)
        }
        Target::Codex => {
            let parsed = parse_markdown(&rewritten);
            let mut out = String::new();
            let fm = &parsed.frontmatter;
            if fm.description.is_some() || fm.argument_hint.is_some() {
                out.push_str("---\n");
                if let Some(desc) = &fm.description {
                    out.push_str(&format!("description: {}\n", yaml_quote(desc)));
                }
                if let Some(hint) = &fm.argument_hint {
                    out.push_str(&format!("argument-hint: {}\n", yaml_quote(hint)));
                }
                out.push_str("---\n\n");
            }
            out.push_str(parsed.body.trim_start_matches('\n'));
            if !out.ends_with('\n') {
                out.push('\n');
            }
            Ok(out)
        }
        Target::Gemini => {
            let parsed = parse_markdown(&rewritten);
            let prompt = parsed
                .body
                .replace("$ARGUMENTS", "{{args}}")
                .trim_start_matches('\n')
                .to_string();
            let doc = GeminiCommand {
                description: parsed.frontmatter.description,
                prompt,
            };
            toml::to_string_pretty(&doc).context("Failed to serialize Gemini command TOML")
        }
    }
}

/// One file of a skill as it will be installed.
#[derive(Debug, Clone)]
pub struct RenderedFile {
    pub rel: String,
    pub bytes: Vec<u8>,
    /// Unix permission bits of the source file (keeps scripts executable).
    pub mode: Option<u32>,
}

/// Read a skill directory and translate its prose markdown. Templates, scripts and other files
/// are copied byte for byte.
pub fn render_skill_dir(src: &Path, ctx: &RefContext) -> Result<Vec<RenderedFile>> {
    let mut files = Vec::new();
    for entry in WalkDir::new(src).follow_links(false) {
        let entry = entry.with_context(|| format!("Failed to walk {}", src.display()))?;
        if !entry.file_type().is_file() {
            continue;
        }
        let rel = entry.path().strip_prefix(src)?;
        if should_ignore_rel(rel) {
            continue;
        }
        let mut bytes = fs::read(entry.path())
            .with_context(|| format!("Failed to read {}", entry.path().display()))?;
        if is_translatable(rel)
            && let Ok(text) = std::str::from_utf8(&bytes)
        {
            let rewritten = rewrite_refs(text, ctx);
            if rewritten != text {
                bytes = rewritten.into_bytes();
            }
        }
        files.push(RenderedFile {
            rel: rel.to_string_lossy().replace('\\', "/"),
            bytes,
            mode: file_mode(entry.path()),
        });
    }
    files.sort_by(|a, b| a.rel.cmp(&b.rel));
    Ok(files)
}

pub fn rendered_hash(files: &[RenderedFile]) -> String {
    hash_entries(files.iter().map(|f| (f.rel.as_str(), f.bytes.as_slice())))
}

/// A rule as a standalone file (Claude Code's `~/.claude/rules/<name>.md`). Only `paths` is kept
/// from the frontmatter; it is the one key Claude Code documents for rules.
pub fn render_rule_file(raw_md: &str, ctx: &RefContext) -> String {
    let parsed = parse_markdown(&rewrite_refs(raw_md, ctx));
    let mut out = String::new();
    if !parsed.frontmatter.paths.is_empty() {
        out.push_str("---\npaths:\n");
        for p in &parsed.frontmatter.paths {
            out.push_str(&format!("  - {}\n", yaml_quote(p)));
        }
        out.push_str("---\n\n");
    }
    out.push_str(parsed.body.trim());
    out.push('\n');
    out
}

#[cfg(unix)]
fn file_mode(path: &Path) -> Option<u32> {
    use std::os::unix::fs::PermissionsExt;
    fs::metadata(path).ok().map(|m| m.permissions().mode())
}

#[cfg(not(unix))]
fn file_mode(_path: &Path) -> Option<u32> {
    None
}

fn yaml_quote(s: &str) -> String {
    serde_json::to_string(s).unwrap_or_else(|_| format!("\"{s}\""))
}

#[cfg(test)]
mod tests {
    use super::*;
    use tempfile::tempdir;

    fn ctx() -> RefContext {
        RefContext::new(
            ["engineering".to_string()],
            ["grilling", "review", "linear"].map(String::from),
        )
    }

    #[test]
    fn translates_command_for_gemini_toml() {
        let raw = r#"---
description: "Build: implement task"
argument-hint: "[task]"
disable-model-invocation: true
---

Use engineering:grilling on $ARGUMENTS.
"#;
        let out = translate_command("build", raw, &ctx(), Target::Gemini).unwrap();
        let parsed: toml::Value = toml::from_str(&out).unwrap();
        assert_eq!(parsed["description"].as_str(), Some("Build: implement task"));
        assert!(parsed["prompt"].as_str().unwrap().contains("Use grilling on {{args}}."));
    }

    #[test]
    fn translates_command_for_cursor_as_manual_skill() {
        let raw = "---\ndescription: \"Plan phase\"\nargument-hint: \"[spec]\"\ndisable-model-invocation: true\n---\n\nUse engineering:grilling.\n";
        let out = translate_command("plan", raw, &ctx(), Target::Cursor).unwrap();
        assert!(out.contains("name: plan\n"));
        assert!(out.contains("description: \"Plan phase\"\n"));
        assert!(out.contains("disable-model-invocation: true\n"));
        assert!(!out.contains("argument-hint"));
        assert!(out.contains("Use grilling."));
    }

    #[test]
    fn translates_command_for_codex_stripping_disable_model_invocation() {
        let raw = "---\ndescription: \"Plan phase\"\ndisable-model-invocation: true\n---\n\nUse engineering:grilling.\n";
        let out = translate_command("plan", raw, &ctx(), Target::Codex).unwrap();
        assert!(!out.contains("disable-model-invocation"));
        assert!(out.contains("description: \"Plan phase\""));
        assert!(out.contains("Use grilling."));
    }

    #[test]
    fn claude_commands_keep_frontmatter_but_flatten_refs() {
        let raw = "---\ndisable-model-invocation: true\n---\nThen run /engineering:review.\n";
        let out = translate_command("review", raw, &ctx(), Target::Claude).unwrap();
        assert!(out.contains("disable-model-invocation: true"));
        assert!(out.contains("Then run /review."));
    }

    #[test]
    fn renders_skill_prose_but_not_templates() {
        let dir = tempdir().unwrap();
        fs::write(dir.path().join("SKILL.md"), "Run /engineering:review then engineering:linear.\n").unwrap();
        fs::create_dir_all(dir.path().join("templates")).unwrap();
        fs::write(dir.path().join("templates/ci.yml"), "prompt: /engineering:review\n").unwrap();
        fs::write(dir.path().join(".DS_Store"), "junk").unwrap();

        let files = render_skill_dir(dir.path(), &ctx()).unwrap();
        let get = |rel: &str| {
            String::from_utf8(files.iter().find(|f| f.rel == rel).unwrap().bytes.clone()).unwrap()
        };
        assert_eq!(files.len(), 2);
        assert_eq!(get("SKILL.md"), "Run /review then linear.\n");
        assert_eq!(get("templates/ci.yml"), "prompt: /engineering:review\n");
    }

    #[test]
    fn rule_file_keeps_only_paths_frontmatter() {
        let raw = "---\ndescription: d\nglobs: \"*.ts\"\nalwaysApply: false\n---\n\n# Use engineering:linear\n";
        assert_eq!(
            render_rule_file(raw, &ctx()),
            "---\npaths:\n  - \"*.ts\"\n---\n\n# Use linear\n"
        );
    }
}
