use serde::Deserialize;

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Frontmatter {
    pub name: Option<String>,
    pub description: Option<String>,
    pub argument_hint: Option<String>,
    pub version: Option<String>,
}

#[derive(Debug, Clone)]
pub struct ParsedMarkdown {
    pub frontmatter: Frontmatter,
    pub body: String,
}

#[derive(Debug, Deserialize)]
struct RawFrontmatter {
    name: Option<String>,
    description: Option<String>,
    #[serde(rename = "argument-hint")]
    argument_hint: Option<String>,
    version: Option<String>,
    metadata: Option<RawMetadata>,
}

#[derive(Debug, Deserialize)]
struct RawMetadata {
    version: Option<String>,
}

pub fn parse_markdown(input: &str) -> ParsedMarkdown {
    let Some((yaml_block, body)) = split_frontmatter(input) else {
        return ParsedMarkdown {
            frontmatter: Frontmatter::default(),
            body: input.to_string(),
        };
    };

    let frontmatter = parse_yaml_resilient(yaml_block);
    ParsedMarkdown {
        frontmatter,
        body: body.to_string(),
    }
}

fn split_frontmatter(input: &str) -> Option<(&str, &str)> {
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

fn parse_yaml_resilient(yaml: &str) -> Frontmatter {
    if let Ok(raw) = serde_yaml::from_str::<RawFrontmatter>(yaml) {
        let version = raw
            .metadata
            .and_then(|m| m.version)
            .or(raw.version)
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty());
        return Frontmatter {
            name: raw.name.map(|s| s.trim().to_string()).filter(|s| !s.is_empty()),
            description: raw
                .description
                .map(|s| s.trim().to_string())
                .filter(|s| !s.is_empty()),
            argument_hint: raw
                .argument_hint
                .map(|s| s.trim().to_string())
                .filter(|s| !s.is_empty()),
            version,
        };
    }

    // Fallback for SKILL.md files with unquoted colons in description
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
                if k == "version" {
                    fm.version = Some(v);
                }
            } else if !is_indented {
                match k {
                    "name" => fm.name = Some(v),
                    "description" => fm.description = Some(v),
                    "argument-hint" => fm.argument_hint = Some(v),
                    "version" if fm.version.is_none() => fm.version = Some(v),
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
    }

    #[test]
    fn falls_back_on_unquoted_colon_in_description() {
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
    }
}
