use anyhow::{Context, Result};
use serde::Serialize;

use crate::config::Target;
use crate::frontmatter::parse_markdown;

#[derive(Serialize)]
struct GeminiCommand {
    #[serde(skip_serializing_if = "Option::is_none")]
    description: Option<String>,
    prompt: String,
}

/// Translate a Claude-style command markdown file for a given CLI target.
pub fn translate_command(raw_md: &str, plugin_name: Option<&str>, target: Target) -> Result<String> {
    match target {
        Target::Claude => Ok(raw_md.to_string()),
        Target::Cursor | Target::Codex => {
            let parsed = parse_markdown(raw_md);
            let body = rewrite_plugin_refs(&parsed.body, plugin_name);
            let mut out = String::new();
            let has_fm =
                parsed.frontmatter.description.is_some() || parsed.frontmatter.argument_hint.is_some();
            if has_fm {
                out.push_str("---\n");
                if let Some(desc) = &parsed.frontmatter.description {
                    out.push_str(&format!("description: {}\n", yaml_quote(desc)));
                }
                if let Some(hint) = &parsed.frontmatter.argument_hint {
                    out.push_str(&format!("argument-hint: {}\n", yaml_quote(hint)));
                }
                out.push_str("---\n\n");
            }
            out.push_str(body.trim_start_matches('\n'));
            if !out.ends_with('\n') {
                out.push('\n');
            }
            Ok(out)
        }
        Target::Gemini => {
            let parsed = parse_markdown(raw_md);
            let rewritten = rewrite_plugin_refs(&parsed.body, plugin_name);
            let prompt = rewritten
                .replace("$ARGUMENTS", "{{args}}")
                .trim_start_matches('\n')
                .to_string();
            let doc = GeminiCommand {
                description: parsed.frontmatter.description,
                prompt,
            };
            toml::to_string_pretty(&doc).context("Failed to serialize Gemini command TOML")
        }
        Target::Agents => Ok(raw_md.to_string()),
    }
}

/// Strip `<plugin>:` prefixes before skill/command slugs (e.g. `engineering:grilling` -> `grilling`,
/// `/engineering:review` -> `/review`), without touching URLs or unrelated text.
pub fn rewrite_plugin_refs(input: &str, plugin_name: Option<&str>) -> String {
    let Some(plugin) = plugin_name.filter(|p| !p.is_empty()) else {
        return input.to_string();
    };
    let needle = format!("{plugin}:");
    let bytes = input.as_bytes();
    let needle_bytes = needle.as_bytes();
    let mut out = String::with_capacity(input.len());
    let mut i = 0;

    while i < bytes.len() {
        if bytes[i..].starts_with(needle_bytes) {
            let prev_ok = i == 0 || !is_ident_char(bytes[i - 1]);
            let next_idx = i + needle_bytes.len();
            let next_ok = next_idx < bytes.len() && is_slug_start(bytes[next_idx]);
            if prev_ok && next_ok {
                i = next_idx;
                continue;
            }
        }
        // Advance one UTF-8 character safely
        let ch = input[i..].chars().next().unwrap();
        out.push(ch);
        i += ch.len_utf8();
    }
    out
}

fn is_ident_char(b: u8) -> bool {
    b.is_ascii_alphanumeric() || b == b'_' || b == b'-' || b == b':'
}

fn is_slug_start(b: u8) -> bool {
    b.is_ascii_lowercase() || b.is_ascii_digit()
}

fn yaml_quote(s: &str) -> String {
    serde_json::to_string(s).unwrap_or_else(|_| format!("\"{s}\""))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rewrites_plugin_skill_refs_safely() {
        let text = "Use engineering:test-driven-development and /engineering:review. Keep https://example.com and my-engineering:foo intact.";
        let out = rewrite_plugin_refs(text, Some("engineering"));
        assert_eq!(
            out,
            "Use test-driven-development and /review. Keep https://example.com and my-engineering:foo intact."
        );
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
        let out = translate_command(raw, Some("engineering"), Target::Gemini).unwrap();
        let parsed: toml::Value = toml::from_str(&out).unwrap();
        assert_eq!(
            parsed["description"].as_str(),
            Some("Build: implement task")
        );
        assert!(parsed["prompt"].as_str().unwrap().contains("Use grilling on {{args}}."));
    }

    #[test]
    fn translates_command_for_cursor_stripping_disable_model_invocation() {
        let raw = r#"---
description: "Plan phase"
disable-model-invocation: true
---

Use engineering:grilling.
"#;
        let out = translate_command(raw, Some("engineering"), Target::Cursor).unwrap();
        assert!(!out.contains("disable-model-invocation"));
        assert!(out.contains("description: \"Plan phase\""));
        assert!(out.contains("Use grilling."));
    }
}
