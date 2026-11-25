//! Which folders each CLI loads skills from, with where that knowledge comes from.
//!
//! The Librarian installs into one folder per target, but a CLI can read several (Codex and
//! Gemini CLI both read `~/.agents/skills`). This model lets `doctor` and `stats` reason about
//! what a CLI actually sees. Update it when a CLI changes its documented locations.

use serde::Serialize;
use std::path::PathBuf;

use crate::claude_plugins::ClaudePluginIndex;
use crate::config::Target;
use crate::paths::LibrarianPaths;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum Confidence {
    /// In the CLI's current official docs.
    Documented,
    /// Reported by users or the vendor's staff; not in the docs.
    Reported,
    /// Used by earlier versions; current docs point elsewhere.
    Legacy,
}

#[derive(Debug, Clone, Serialize)]
pub struct SkillRoot {
    pub dir: PathBuf,
    /// Human label: `~/.cursor/skills`, `plugin engineering@techguys`, ...
    pub label: String,
    pub confidence: Confidence,
    pub reference: &'static str,
}

/// CLIs that load skills (the `agents` target is a shared folder, not a CLI).
pub const TOOLS: [Target; 4] = [Target::Claude, Target::Cursor, Target::Codex, Target::Gemini];

pub const CLAUDE_SKILLS_DOC: &str = "https://code.claude.com/docs/en/skills";
pub const CURSOR_SKILLS_DOC: &str = "https://cursor.com/docs/skills";
pub const CURSOR_RULES_FORUM: &str =
    "https://forum.cursor.com/t/user-rules-are-not-recognized-from-folder-cursor-rules/144739";
pub const CODEX_SKILLS_DOC: &str = "https://developers.openai.com/codex/skills";
pub const GEMINI_SKILLS_DOC: &str = "https://geminicli.com/docs/cli/skills/";

pub const CODEX_PROMPTS_DOC: &str = "https://developers.openai.com/codex/custom-prompts";

/// True when a CLI keeps one skill per name, the first folder in `skill_roots` winning (Gemini
/// CLI: `.agents/skills` over `.gemini/skills` within a tier). False when every copy is listed or
/// when the behavior is not documented (counted conservatively as listed).
pub fn first_wins(tool: Target) -> bool {
    tool == Target::Gemini
}

pub fn skill_roots(paths: &LibrarianPaths, tool: Target, plugins: &ClaudePluginIndex) -> Vec<SkillRoot> {
    let home = |rel: &str| paths.home_dir.join(rel);
    let root = |rel: &str, confidence, reference| SkillRoot {
        dir: home(rel),
        label: format!("~/{rel}"),
        confidence,
        reference,
    };
    match tool {
        Target::Claude => {
            let mut roots = vec![root(".claude/skills", Confidence::Documented, CLAUDE_SKILLS_DOC)];
            for p in &plugins.plugins {
                roots.push(SkillRoot {
                    dir: p.install_path.join("skills"),
                    label: format!("plugin {}", p.id),
                    confidence: Confidence::Documented,
                    reference: CLAUDE_SKILLS_DOC,
                });
            }
            roots
        }
        Target::Cursor => vec![root(".cursor/skills", Confidence::Reported, CURSOR_RULES_FORUM)],
        Target::Codex => vec![
            root(".agents/skills", Confidence::Documented, CODEX_SKILLS_DOC),
            root(".codex/skills", Confidence::Legacy, CODEX_SKILLS_DOC),
        ],
        // Order matters: on a name collision Gemini uses the ~/.agents/skills copy.
        Target::Gemini => vec![
            root(".agents/skills", Confidence::Documented, GEMINI_SKILLS_DOC),
            root(".gemini/skills", Confidence::Documented, GEMINI_SKILLS_DOC),
        ],
        Target::Agents => Vec::new(),
    }
}
