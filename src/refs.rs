//! `<plugin>:<name>` references between skills and commands.
//!
//! Claude Code namespaces plugin content (`engineering:grilling`, `/engineering:review`), but the
//! Librarian installs flat copies (`grilling`, `/review`) in every CLI folder. References are
//! rewritten when the name is a known artifact in the lockfile, and reported otherwise.

use std::collections::BTreeSet;
use std::path::Path;

use crate::lock::Lockfile;

#[derive(Debug, Clone, Default)]
pub struct RefContext {
    /// Plugin names known from the lockfile, longest first so `a-b` wins over `a`.
    plugins: Vec<String>,
    /// Every artifact name in the lockfile (skills, commands, rules).
    names: BTreeSet<String>,
}

impl RefContext {
    pub fn new(
        plugins: impl IntoIterator<Item = String>,
        names: impl IntoIterator<Item = String>,
    ) -> Self {
        let mut plugins: Vec<String> = plugins
            .into_iter()
            .filter(|p| !p.is_empty())
            .collect::<BTreeSet<_>>()
            .into_iter()
            .collect();
        plugins.sort_by(|a, b| b.len().cmp(&a.len()).then_with(|| a.cmp(b)));
        Self {
            plugins,
            names: names.into_iter().collect(),
        }
    }

    pub fn from_lock(lock: &Lockfile) -> Self {
        let mut plugins = BTreeSet::new();
        let mut names = BTreeSet::new();
        for src in lock.sources.values() {
            for a in &src.artifacts {
                if let Some(p) = &a.plugin {
                    plugins.insert(p.clone());
                }
                names.insert(a.name.clone());
            }
        }
        Self::new(plugins, names)
    }

    pub fn plugins(&self) -> &[String] {
        &self.plugins
    }

    pub fn knows(&self, name: &str) -> bool {
        self.names.contains(name)
    }
}

#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash, serde::Serialize)]
pub struct Reference {
    pub plugin: String,
    pub name: String,
    /// Written as a slash command (`/plugin:name`).
    pub slash: bool,
}

impl Reference {
    pub fn display(&self) -> String {
        let slash = if self.slash { "/" } else { "" };
        format!("{slash}{}:{}", self.plugin, self.name)
    }
}

struct Hit {
    start: usize,
    name_start: usize,
    end: usize,
    plugin_idx: usize,
}

fn scan(text: &str, plugins: &[String]) -> Vec<Hit> {
    let bytes = text.as_bytes();
    let mut hits = Vec::new();
    let mut i = 0;
    while i < bytes.len() {
        let prev_ok = i == 0 || !is_ident_char(bytes[i - 1]);
        if prev_ok
            && let Some((idx, plugin)) = plugins.iter().enumerate().find(|(_, p)| {
                bytes[i..].starts_with(p.as_bytes()) && bytes.get(i + p.len()) == Some(&b':')
            })
        {
            let name_start = i + plugin.len() + 1;
            if name_start < bytes.len() && is_slug_start(bytes[name_start]) {
                let mut end = name_start;
                while end < bytes.len() && is_slug_char(bytes[end]) {
                    end += 1;
                }
                while end > name_start && matches!(bytes[end - 1], b'-' | b'_') {
                    end -= 1;
                }
                hits.push(Hit {
                    start: i,
                    name_start,
                    end,
                    plugin_idx: idx,
                });
                i = end;
                continue;
            }
        }
        i += 1;
    }
    hits
}

/// Every `<plugin>:<name>` reference to a known plugin, in order of appearance.
pub fn find_refs(text: &str, ctx: &RefContext) -> Vec<Reference> {
    let bytes = text.as_bytes();
    scan(text, &ctx.plugins)
        .into_iter()
        .map(|h| Reference {
            plugin: ctx.plugins[h.plugin_idx].clone(),
            name: text[h.name_start..h.end].to_string(),
            slash: h.start > 0 && bytes[h.start - 1] == b'/',
        })
        .collect()
}

/// Byte ranges of references to known plugins (a leading `/` included), for linking them.
pub fn ref_spans(text: &str, ctx: &RefContext) -> Vec<(usize, usize, Reference)> {
    let bytes = text.as_bytes();
    scan(text, &ctx.plugins)
        .into_iter()
        .map(|h| {
            let slash = h.start > 0 && bytes[h.start - 1] == b'/';
            let start = if slash { h.start - 1 } else { h.start };
            let reference = Reference {
                plugin: ctx.plugins[h.plugin_idx].clone(),
                name: text[h.name_start..h.end].to_string(),
                slash,
            };
            (start, h.end, reference)
        })
        .collect()
}

/// Strip `<plugin>:` from references whose name is a known artifact. Unknown names are left
/// intact so `librarian doctor` can report them.
pub fn rewrite_refs(text: &str, ctx: &RefContext) -> String {
    let mut out = String::with_capacity(text.len());
    let mut cursor = 0;
    for hit in scan(text, &ctx.plugins) {
        if !ctx.names.contains(&text[hit.name_start..hit.end]) {
            continue;
        }
        out.push_str(&text[cursor..hit.start]);
        cursor = hit.name_start;
    }
    out.push_str(&text[cursor..]);
    out
}

/// Only prose markdown is translated. Anything under a `templates/` folder is copied verbatim:
/// those files are written into other repos (CI workflows, scripts) where the namespaced name
/// is the correct one.
pub fn is_translatable(rel: &Path) -> bool {
    let is_md = rel
        .extension()
        .and_then(|e| e.to_str())
        .is_some_and(|e| e.eq_ignore_ascii_case("md"));
    is_md && !rel.components().any(|c| c.as_os_str() == "templates")
}

fn is_ident_char(b: u8) -> bool {
    b.is_ascii_alphanumeric() || b == b'_' || b == b'-' || b == b':'
}

fn is_slug_start(b: u8) -> bool {
    b.is_ascii_lowercase() || b.is_ascii_digit()
}

fn is_slug_char(b: u8) -> bool {
    b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-' || b == b'_'
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ctx() -> RefContext {
        RefContext::new(
            ["engineering".to_string(), "project-management".to_string()],
            ["test-driven-development", "review", "linear", "status-report"]
                .map(String::from),
        )
    }

    #[test]
    fn rewrites_known_refs_and_leaves_everything_else() {
        let text = "Use engineering:test-driven-development and /engineering:review. \
                    Keep https://example.com, my-engineering:foo, engineering:coding-standards \
                    and anthropic-skills:docs intact. See project-management:status-report.";
        assert_eq!(
            rewrite_refs(text, &ctx()),
            "Use test-driven-development and /review. \
             Keep https://example.com, my-engineering:foo, engineering:coding-standards \
             and anthropic-skills:docs intact. See status-report."
        );
    }

    #[test]
    fn finds_refs_with_slash_flag() {
        let refs = find_refs("run /engineering:review, then engineering:linear-.", &ctx());
        assert_eq!(
            refs,
            vec![
                Reference { plugin: "engineering".into(), name: "review".into(), slash: true },
                Reference { plugin: "engineering".into(), name: "linear".into(), slash: false },
            ]
        );
    }

    #[test]
    fn handles_multibyte_text_around_refs() {
        let text = "— engineering:linear — ✓ engineering:review";
        assert_eq!(rewrite_refs(text, &ctx()), "— linear — ✓ review");
    }

    #[test]
    fn only_prose_markdown_outside_templates_is_translatable() {
        assert!(is_translatable(Path::new("SKILL.md")));
        assert!(is_translatable(Path::new("references/setup.md")));
        assert!(!is_translatable(Path::new("templates/claude.yml")));
        assert!(!is_translatable(Path::new("templates/claude/notes.md")));
        assert!(!is_translatable(Path::new("scripts/run.sh")));
    }
}
