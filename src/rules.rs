//! Rules (always-on instructions) rendered as a managed block inside a shared file such as
//! `~/.codex/AGENTS.md` or `~/.gemini/GEMINI.md`. Text outside the block is never touched.

use crate::frontmatter::parse_markdown;
use crate::hash::hash_entries;
use crate::refs::{RefContext, rewrite_refs};

pub const BLOCK_BEGIN: &str = "<!-- librarian:begin -->";
pub const BLOCK_END: &str = "<!-- librarian:end -->";
const BLOCK_NOTE: &str = "<!-- Managed by The Librarian. Edit the rule sources and run `librarian sync`; edits made here are reported as drift. -->";

pub struct BlockRule<'a> {
    pub name: &'a str,
    pub raw: &'a str,
}

pub fn rule_marker(name: &str) -> String {
    format!("<!-- rule: {name} -->")
}

/// Render the managed block (markers included) for a set of rules, sorted by name.
pub fn render_block(rules: &[BlockRule<'_>], ctx: &RefContext) -> String {
    let mut sorted: Vec<&BlockRule<'_>> = rules.iter().collect();
    sorted.sort_by(|a, b| a.name.cmp(b.name));

    let mut out = format!("{BLOCK_BEGIN}\n{BLOCK_NOTE}\n");
    for rule in sorted {
        let parsed = parse_markdown(&rewrite_refs(rule.raw, ctx));
        out.push('\n');
        out.push_str(&rule_marker(rule.name));
        out.push('\n');
        if !parsed.frontmatter.paths.is_empty() {
            let globs: Vec<String> = parsed
                .frontmatter
                .paths
                .iter()
                .map(|p| format!("`{p}`"))
                .collect();
            out.push_str(&format!(
                "_Applies when working on files matching {}._\n\n",
                globs.join(", ")
            ));
        }
        out.push_str(parsed.body.trim());
        out.push('\n');
    }
    out.push('\n');
    out.push_str(BLOCK_END);
    out
}

/// Hash identifying which rule sources a block was rendered from.
pub fn sources_hash(rules: &[(String, String)]) -> String {
    hash_entries(rules.iter().map(|(n, h)| (n.as_str(), h.as_bytes())))
}

/// Byte range of the managed block (markers included) in `text`.
pub fn find_block(text: &str) -> Option<(usize, usize)> {
    let start = text.find(BLOCK_BEGIN)?;
    let end_rel = text[start..].find(BLOCK_END)?;
    Some((start, start + end_rel + BLOCK_END.len()))
}

pub fn extract_block(text: &str) -> Option<&str> {
    find_block(text).map(|(s, e)| &text[s..e])
}

/// Insert or replace the managed block. A new block is appended after existing content.
pub fn upsert_block(existing: Option<&str>, block: &str) -> String {
    match existing {
        Some(text) => match find_block(text) {
            Some((s, e)) => format!("{}{}{}", &text[..s], block, &text[e..]),
            None if text.trim().is_empty() => format!("{block}\n"),
            None => format!("{}\n\n{}\n", text.trim_end(), block),
        },
        None => format!("{block}\n"),
    }
}

/// Remove the managed block, collapsing the blank lines around it.
pub fn remove_block(text: &str) -> String {
    let Some((s, e)) = find_block(text) else {
        return text.to_string();
    };
    let before = text[..s].trim_end();
    let after = text[e..].trim_start();
    match (before.is_empty(), after.is_empty()) {
        (true, true) => String::new(),
        (true, false) => after.to_string(),
        (false, true) => format!("{before}\n"),
        (false, false) => format!("{before}\n\n{after}"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn renders_sorted_rules_with_scoping_note() {
        let ctx = RefContext::default();
        let block = render_block(
            &[
                BlockRule { name: "z-last", raw: "# Z\nbody z" },
                BlockRule { name: "a-first", raw: "---\nglobs: \"*.ts\"\n---\n# A\nbody a" },
            ],
            &ctx,
        );
        assert!(block.starts_with(BLOCK_BEGIN));
        assert!(block.ends_with(BLOCK_END));
        let a = block.find("<!-- rule: a-first -->").unwrap();
        let z = block.find("<!-- rule: z-last -->").unwrap();
        assert!(a < z);
        assert!(block.contains("_Applies when working on files matching `*.ts`._"));
    }

    #[test]
    fn upsert_and_remove_preserve_user_content() {
        let user = "# My notes\n\nKeep me.\n";
        let with_block = upsert_block(Some(user), &format!("{BLOCK_BEGIN}\nx\n{BLOCK_END}"));
        assert!(with_block.starts_with("# My notes\n\nKeep me.\n\n<!-- librarian:begin -->"));

        let replaced = upsert_block(Some(&with_block), &format!("{BLOCK_BEGIN}\ny\n{BLOCK_END}"));
        assert!(replaced.contains("\ny\n") && !replaced.contains("\nx\n"));
        assert_eq!(replaced.matches(BLOCK_BEGIN).count(), 1);

        assert_eq!(remove_block(&replaced), "# My notes\n\nKeep me.\n");
        assert_eq!(remove_block(&upsert_block(None, "<!-- librarian:begin -->\n<!-- librarian:end -->")), "");
    }
}
