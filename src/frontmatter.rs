use serde_yaml::Value;

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Frontmatter {
    pub name: Option<String>,
    pub description: Option<String>,
    /// Claude Code's optional companion to `description`; both count toward its listing cap.
    pub when_to_use: Option<String>,
    pub argument_hint: Option<String>,
    pub disable_model_invocation: bool,
    pub version: Option<String>,
    /// `metadata.forked-from`: `<source>:<name>@<short hash>` of the item this one was copied
    /// from with `librarian new --from`.
    pub forked_from: Option<String>,
    /// Path scoping for rules (`paths` in Claude Code, `globs` in Cursor).
    pub paths: Vec<String>,
}

#[derive(Debug, Clone)]
pub struct ParsedMarkdown {
    pub frontmatter: Frontmatter,
    pub body: String,
    pub has_frontmatter: bool,
    /// False when the frontmatter is not valid YAML and we fell back to a line parser.
    /// The Librarian still reads it, but stricter consumers (the CLIs) may reject the file.
    pub yaml_valid: bool,
}

pub fn parse_markdown(input: &str) -> ParsedMarkdown {
    let Some((yaml_block, body)) = split_frontmatter(input) else {
        return ParsedMarkdown {
            frontmatter: Frontmatter::default(),
            body: input.to_string(),
            has_frontmatter: false,
            yaml_valid: true,
        };
    };

    let (frontmatter, yaml_valid) = match serde_yaml::from_str::<Value>(yaml_block) {
        Ok(value) => (from_value(&value), true),
        Err(_) => (parse_lines(yaml_block), false),
    };
    ParsedMarkdown {
        frontmatter,
        body: body.to_string(),
        has_frontmatter: true,
        yaml_valid,
    }
}

/// The YAML between the `---` lines, and the body after them.
pub(crate) fn split_frontmatter(input: &str) -> Option<(&str, &str)> {
    let trimmed = input.strip_prefix('\u{feff}').unwrap_or(input);
    let after_open = trimmed
        .strip_prefix("---\r\n")
        .or_else(|| trimmed.strip_prefix("---\n"))?;

    let mut offset = 0usize;
    for line in after_open.split_inclusive('\n') {
        let line_clean = line.trim_end_matches(['\r', '\n']);
        if line_clean == "---" {
            let yaml = &after_open[..offset];
            let body = &after_open[offset + line.len()..];
            return Some((yaml, body));
        }
        offset += line.len();
    }
    if after_open[offset..].trim() == "---" {
        return Some((&after_open[..offset], ""));
    }
    None
}

fn scalar(value: Option<&Value>) -> Option<String> {
    let s = match value? {
        Value::String(s) => s.trim().to_string(),
        Value::Number(n) => n.to_string(),
        Value::Bool(b) => b.to_string(),
        _ => return None,
    };
    if s.is_empty() { None } else { Some(s) }
}

fn string_list(value: Option<&Value>) -> Vec<String> {
    match value {
        Some(Value::String(s)) => split_list(s),
        Some(Value::Sequence(seq)) => seq.iter().filter_map(|v| scalar(Some(v))).collect(),
        _ => Vec::new(),
    }
}

fn split_list(s: &str) -> Vec<String> {
    s.split(',')
        .map(|p| p.trim().trim_matches(['"', '\'']).trim().to_string())
        .filter(|p| !p.is_empty())
        .collect()
}

fn bool_flag(value: Option<&Value>) -> bool {
    match value {
        Some(Value::Bool(b)) => *b,
        Some(Value::String(s)) => matches!(s.trim().to_ascii_lowercase().as_str(), "true" | "yes" | "on"),
        _ => false,
    }
}

fn from_value(value: &Value) -> Frontmatter {
    let version = scalar(value.get("metadata").and_then(|m| m.get("version")))
        .or_else(|| scalar(value.get("version")));
    let mut paths = string_list(value.get("paths"));
    if paths.is_empty() {
        paths = string_list(value.get("globs"));
    }
    Frontmatter {
        name: scalar(value.get("name")),
        description: scalar(value.get("description")),
        when_to_use: scalar(value.get("when_to_use")),
        argument_hint: scalar(value.get("argument-hint")),
        disable_model_invocation: bool_flag(value.get("disable-model-invocation")),
        version,
        forked_from: scalar(value.get("metadata").and_then(|m| m.get("forked-from"))),
        paths,
    }
}

/// Fallback for frontmatter that is not valid YAML (e.g. an unquoted colon in `description`).
fn parse_lines(yaml: &str) -> Frontmatter {
    let mut fm = Frontmatter::default();
    let mut in_metadata = false;
    for line in yaml.lines() {
        let is_indented = line.starts_with(' ') || line.starts_with('\t');
        let trimmed = line.trim();
        if trimmed.is_empty() || trimmed.starts_with('#') {
            continue;
        }
        if !is_indented {
            in_metadata = trimmed == "metadata:";
        }
        if let Some((key, val)) = trimmed.split_once(':') {
            let k = key.trim();
            let v = unquote(val.trim());
            if v.is_empty() {
                continue;
            }
            if in_metadata && is_indented {
                match k {
                    "version" => fm.version = Some(v),
                    "forked-from" => fm.forked_from = Some(v),
                    _ => {}
                }
            } else if !is_indented {
                match k {
                    "name" => fm.name = Some(v),
                    "description" => fm.description = Some(v),
                    "when_to_use" => fm.when_to_use = Some(v),
                    "argument-hint" => fm.argument_hint = Some(v),
                    "disable-model-invocation" => {
                        fm.disable_model_invocation = matches!(v.to_ascii_lowercase().as_str(), "true" | "yes" | "on");
                    }
                    "version" if fm.version.is_none() => fm.version = Some(v),
                    "paths" | "globs" if fm.paths.is_empty() => fm.paths = split_list(&v),
                    _ => {}
                }
            }
        }
    }
    fm
}

fn unquote(val: &str) -> String {
    if val.len() >= 2
        && ((val.starts_with('"') && val.ends_with('"'))
            || (val.starts_with('\'') && val.ends_with('\'')))
    {
        val[1..val.len() - 1].to_string()
    } else {
        val.to_string()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_techguys_metadata_version() {
        let doc = r#"---
name: grilling
description: Grill the user relentlessly
metadata:
  phase: shared
  status: stable
  version: 1.3.2
---
Body text here.
"#;
        let parsed = parse_markdown(doc);
        assert_eq!(parsed.frontmatter.name.as_deref(), Some("grilling"));
        assert_eq!(parsed.frontmatter.version.as_deref(), Some("1.3.2"));
        assert_eq!(parsed.body.trim(), "Body text here.");
        assert!(parsed.yaml_valid);
    }

    #[test]
    fn falls_back_on_unquoted_colon_in_description_and_reports_it() {
        let doc = r#"---
name: broken-yaml
description: Something: with an unquoted colon
metadata:
  version: 0.4.1
---
Hello
"#;
        let parsed = parse_markdown(doc);
        assert_eq!(parsed.frontmatter.name.as_deref(), Some("broken-yaml"));
        assert_eq!(parsed.frontmatter.version.as_deref(), Some("0.4.1"));
        assert_eq!(parsed.body.trim(), "Hello");
        assert!(!parsed.yaml_valid);
    }

    #[test]
    fn numeric_version_is_not_treated_as_invalid_yaml() {
        let parsed = parse_markdown("---\nname: x\nversion: 1.0\n---\nbody\n");
        assert!(parsed.yaml_valid);
        assert_eq!(parsed.frontmatter.version.as_deref(), Some("1.0"));
    }

    #[test]
    fn reads_paths_as_list_or_cursor_globs_string() {
        let list = parse_markdown("---\npaths:\n  - \"src/**/*.ts\"\n  - lib/*.rs\n---\nx\n");
        assert_eq!(list.frontmatter.paths, vec!["src/**/*.ts", "lib/*.rs"]);
        let globs = parse_markdown("---\nglobs: \"*.tsx, *.ts\"\nalwaysApply: false\n---\nx\n");
        assert_eq!(globs.frontmatter.paths, vec!["*.tsx", "*.ts"]);
    }
}
