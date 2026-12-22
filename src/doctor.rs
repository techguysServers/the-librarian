//! `librarian doctor`: health checks for everything the CLIs load.
//!
//! Limits and where they come from:
//! * name 1-64 chars, lowercase/digits/hyphens, equal to the folder; description 1-1024 chars:
//!   Agent Skills spec, https://agentskills.io/specification
//! * SKILL.md body under 500 lines, details in files read on demand: Anthropic's skill authoring
//!   best practices, https://platform.claude.com/docs/en/agents-and-tools/agent-skills/best-practices
//! * description + when_to_use capped at 1,536 chars in Claude Code's listing, and the listing
//!   gets 1% of the context window by default: https://code.claude.com/docs/en/skills

use anyhow::Result;
use serde::Serialize;
use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::Path;
use walkdir::WalkDir;

use crate::claude_plugins::ClaudePluginIndex;
use crate::config::{ArtifactKind, Config, Target};
use crate::inventory::{SkillInfo, estimate_tokens};
use crate::fork::ForkRef;
use crate::hash::short_hash;
use crate::lock::Lockfile;
use crate::paths::{LibrarianPaths, RuleDest};
use crate::readers::{
    CODEX_PROMPTS_DOC, CODEX_SKILLS_DOC, CURSOR_RULES_FORUM, CURSOR_SKILLS_DOC, TOOLS, first_wins,
};
use crate::refs::{RefContext, find_refs, is_translatable};
use crate::state::MachineState;
use crate::stats::visible_skills;
use crate::status::{CellState, build_status};
use crate::sync::{RULES_BLOCK, plan_desired};

pub const SPEC_URL: &str = "https://agentskills.io/specification";
pub const BEST_PRACTICES_URL: &str =
    "https://platform.claude.com/docs/en/agents-and-tools/agent-skills/best-practices";
pub const CLAUDE_SKILLS_URL: &str = "https://code.claude.com/docs/en/skills";

pub const MAX_NAME: usize = 64;
pub const MAX_DESCRIPTION: usize = 1024;
pub const CLAUDE_LISTING_CAP: usize = 1536;
pub const RECOMMENDED_MAX_LINES: usize = 500;

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum Severity {
    Error,
    Warn,
    Info,
}

#[derive(Debug, Clone, Serialize)]
pub struct Finding {
    pub severity: Severity,
    pub code: &'static str,
    pub subject: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub target: Option<Target>,
    pub message: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub hint: Option<String>,
}

#[derive(Debug, Clone, Serialize)]
pub struct DoctorReport {
    pub findings: Vec<Finding>,
    pub skills_checked: usize,
}

impl DoctorReport {
    pub fn count(&self, severity: Severity) -> usize {
        self.findings.iter().filter(|f| f.severity == severity).count()
    }
}

struct Out(Vec<Finding>);

impl Out {
    fn push(
        &mut self,
        severity: Severity,
        code: &'static str,
        subject: impl Into<String>,
        target: Option<Target>,
        message: impl Into<String>,
        hint: Option<String>,
    ) {
        self.0.push(Finding {
            severity,
            code,
            subject: subject.into(),
            target,
            message: message.into(),
            hint,
        });
    }
}

pub fn run_doctor(
    paths: &LibrarianPaths,
    config: &Config,
    lock: &Lockfile,
    state: &MachineState,
    remote: bool,
) -> Result<DoctorReport> {
    let mut out = Out(Vec::new());
    let plugins = ClaudePluginIndex::scan(&paths.claude_installed_plugins_file());
    let ctx = RefContext::from_lock(lock);
    let visible = visible_skills(paths, &plugins);
    let mut skills_checked = 0;

    for k in crate::config::unknown_keys_in(&paths.config_file()) {
        let code = if k.removed { "config.removed-key" } else { "config.unknown-key" };
        out.push(Severity::Warn, code, "librarian.toml", None, k.message(), Some(k.hint()));
    }

    // Sources
    for src in &config.sources {
        let dir = paths.source_dir(src);
        if !dir.exists() {
            out.push(Severity::Error, "source.missing", &src.name, None,
                format!("source folder {} does not exist", dir.display()),
                Some("run `librarian sync` (git sources are cloned on sync)".into()));
        }
        match lock.sources.get(&src.name) {
            None => out.push(Severity::Error, "source.unlocked", &src.name, None,
                "not in librarian.lock yet", Some("run `librarian sync`".into())),
            Some(l) if l.artifacts.is_empty() => out.push(Severity::Warn, "source.empty", &src.name, None,
                "provides no skills, commands or rules (check its `plugins`/`skills` filters)", None),
            _ => {}
        }
    }

    let plan = match plan_desired(paths, config, lock) {
        Ok(p) => Some(p),
        Err(e) => {
            out.push(Severity::Error, "plan.invalid", "librarian.toml", None, format!("{e:#}"), None);
            None
        }
    };

    // Names each source offers before `skills` filters, to tell "filtered out" from "gone".
    let mut offered: BTreeMap<String, String> = BTreeMap::new();
    for src in &config.sources {
        let unfiltered = crate::config::SourceConfig { skills: Vec::new(), ..src.clone() };
        if let Ok(found) = crate::discovery::discover_source(&paths.source_dir(src), &unfiltered) {
            for a in found.artifacts {
                offered.entry(a.name).or_insert_with(|| src.name.clone());
            }
        }
    }

    // Managed content, checked once at the source
    let mut managed_names = BTreeSet::new();
    for src in &config.sources {
        let Some(locked) = lock.sources.get(&src.name) else { continue };
        let dir = paths.source_dir(src);
        for a in &locked.artifacts {
            managed_names.insert(a.name.clone());
            let path = if a.rel_path == "." { dir.clone() } else { dir.join(&a.rel_path) };
            let subject = format!("{} {}", a.kind, a.name);

            if a.kind == ArtifactKind::Skill
                && let Some(info) = SkillInfo::read(&path)
            {
                skills_checked += 1;
                lint_skill(&info, &subject, &mut out);
                if src.is_local() {
                    check_fork(paths, config, lock, &path, &subject, &mut out);
                }
                if info.symlinks > 0 {
                    out.push(Severity::Warn, "install.symlink-skipped", &subject, None,
                        format!("{} symlink(s) in the skill folder are not installed (only regular files are copied)", info.symlinks),
                        Some("replace the symlinks with real files upstream".into()));
                }
            }

            let refs: BTreeSet<_> = artifact_texts(&path, a.kind)
                .iter()
                .flat_map(|t| find_refs(t, &ctx))
                .collect();
            for r in refs.iter().filter(|r| !ctx.knows(&r.name)) {
                match offered.get(&r.name) {
                    Some(provider) => out.push(Severity::Warn, "refs.filtered-out", &subject, None,
                        format!("references {}, which the `skills` filter of source '{provider}' leaves out", r.display()),
                        Some(format!("add '{}' to that filter, or agents will look for a skill that is not installed", r.name))),
                    None => out.push(Severity::Warn, "refs.unknown", &subject, None,
                        format!("references {}, which no source provides", r.display()),
                        Some("renamed or removed upstream? Agents will look for something that does not exist".into())),
                }
            }
            let Some(plan) = &plan else { continue };
            for &target in src.effective_targets(&config.defaults) {
                if !plan.items.contains_key(&(target, a.kind, a.name.clone())) {
                    continue;
                }
                let tool_sees: BTreeSet<&str> = visible
                    .get(&target)
                    .map(|v| v.iter().map(|(_, s, _)| s.name.as_str()).collect())
                    .unwrap_or_default();
                for r in refs.iter().filter(|r| ctx.knows(&r.name)) {
                    let provided = plan.items.contains_key(&(target, ArtifactKind::Skill, r.name.clone()))
                        || plan.items.contains_key(&(target, ArtifactKind::Command, r.name.clone()))
                        || tool_sees.contains(r.name.as_str())
                        || (target == Target::Claude && (plugins.get(ArtifactKind::Skill, &r.name).is_some()
                            || plugins.get(ArtifactKind::Command, &r.name).is_some()));
                    if !provided {
                        out.push(Severity::Warn, "refs.not-installed", &subject, Some(target),
                            format!("references {}, which is not installed for {target}", r.name),
                            Some(format!("add {target} to the targets of the source that provides it, or drop it from the `skills` filter")));
                    }
                }
            }
        }
    }

    // Unmanaged skills the CLIs load (personal skills, hand copies), once per distinct content.
    // Plugin skills are skipped: they are fixed upstream, not here.
    let mut groups: BTreeMap<(String, String), (SkillInfo, BTreeSet<String>)> = BTreeMap::new();
    for list in visible.values() {
        for (label, info, _) in list {
            if label.starts_with("plugin ") || managed_names.contains(&info.name) {
                continue;
            }
            let hash = crate::hash::hash_dir(&info.dir).unwrap_or_default();
            groups
                .entry((info.name.clone(), hash))
                .or_insert_with(|| (info.clone(), BTreeSet::new()))
                .1
                .insert(label.clone());
        }
    }
    for ((name, _), (info, labels)) in &groups {
        skills_checked += 1;
        let labels: Vec<&str> = labels.iter().map(String::as_str).collect();
        lint_skill(info, &format!("{name} (unmanaged, in {})", labels.join(", ")), &mut out);
    }

    // What each CLI actually sees
    for tool in TOOLS {
        let Some(list) = visible.get(&tool) else { continue };
        let mut where_seen: BTreeMap<&str, Vec<(&str, &SkillInfo)>> = BTreeMap::new();
        for (label, info, _) in list {
            where_seen.entry(info.name.as_str()).or_default().push((label.as_str(), info));
        }
        let dedupe = first_wins(tool);
        // Skills a plugin also provides, grouped by the folders that load them: a plugin that
        // duplicates a whole source is one finding, not one per skill.
        let mut from_plugin: BTreeMap<Vec<&str>, Vec<&str>> = BTreeMap::new();
        for (name, copies) in where_seen.iter().filter(|(_, c)| c.len() > 1) {
            let labels: Vec<&str> = copies.iter().map(|(l, _)| *l).collect();
            if !dedupe && labels.iter().any(|l| l.starts_with("plugin ")) {
                let mut key = labels.clone();
                key.sort_unstable();
                key.dedup();
                from_plugin.entry(key).or_default().push(*name);
                continue;
            }
            if !dedupe {
                out.push(Severity::Warn, "readers.duplicate", *name, Some(tool),
                    format!("{tool} loads this skill {} times: {}", labels.len(), labels.join(", ")),
                    Some("keep one copy; two listings cost context twice and can disagree".into()));
                continue;
            }
            let hashes: BTreeSet<String> = copies
                .iter()
                .map(|(_, s)| crate::hash::hash_dir(&s.dir).unwrap_or_default())
                .collect();
            if hashes.len() > 1 {
                out.push(Severity::Warn, "readers.shadowed", *name, Some(tool),
                    format!("{tool} uses the copy in {}; the different copy in {} is ignored", labels[0], labels[1..].join(", ")),
                    Some("delete the copy you do not want, so edits land where the CLI reads".into()));
            }
        }
        for (labels, names) in &from_plugin {
            let plugins: Vec<&str> = labels.iter().filter_map(|l| l.strip_prefix("plugin ")).collect();
            let shown = names.iter().take(8).copied().collect::<Vec<_>>().join(", ");
            let more = if names.len() > 8 { format!(" and {} more", names.len() - 8) } else { String::new() };
            let what = if names.len() == 1 { "1 skill".to_string() } else { format!("{} skills", names.len()) };
            out.push(Severity::Warn, "readers.duplicate", plugins.join(", "), Some(tool),
                format!("{tool} loads {what} more than once, from {}: {shown}{more}", labels.join(" and ")),
                Some(format!(
                    "keep one copy: remove the plugin in Claude Code (`/plugin`; a plugin your organization installs through managed settings can only be removed there, by an admin), or stop installing the other copies (for a librarian source, leave {tool} out of its `targets`). Two listings cost context twice and can disagree"
                )));
        }
        let active: Vec<(&str, &SkillInfo)> = where_seen
            .values()
            .flat_map(|copies| if dedupe { &copies[..1] } else { &copies[..] })
            .copied()
            .filter(|(_, s)| !s.disable_model_invocation)
            .collect();
        let chars: usize = active.iter().map(|(_, s)| s.listing_chars()).sum();
        let listed = active.len();
        let tokens = estimate_tokens(chars);
        let (severity, hint) = if tool == Target::Claude {
            (Severity::Info, Some(format!(
                "Claude Code gives this listing 1% of the context window by default (about 2,000 tokens at 200k, 10,000 at 1M) and cuts the descriptions of the least-used skills beyond it. `/context` in Claude Code shows the real figure. {CLAUDE_SKILLS_URL}"
            )))
        } else {
            (Severity::Info, None)
        };
        if !list.is_empty() {
            out.push(severity, "context.listing", tool.as_str(), Some(tool),
                format!("{listed} skills, {chars} characters of names and descriptions (~{tokens} tokens) in every session"),
                hint);
        }
    }

    // Codex: skills moved to ~/.agents/skills, custom prompts are deprecated
    if let Some(legacy) = paths.legacy_skills_dir(Target::Codex) {
        let left: Vec<String> = crate::inventory::list_skills(&legacy).into_iter().map(|s| s.name).collect();
        if !left.is_empty() {
            out.push(Severity::Info, "codex.legacy-skills", "~/.codex/skills", Some(Target::Codex),
                format!("{} skill(s) still in ~/.codex/skills ({}); current Codex docs list ~/.agents/skills for personal skills", left.len(), left.join(", ")),
                Some(format!("`librarian adopt <names...> --from codex` moves them into your personal source and installs them where Codex looks. {CODEX_SKILLS_DOC}")));
        }
    }
    let codex_commands: usize = config
        .sources
        .iter()
        .filter(|s| s.effective_targets(&config.defaults).contains(&Target::Codex))
        .filter_map(|s| lock.sources.get(&s.name))
        .flat_map(|l| l.artifacts.iter())
        .filter(|a| a.kind == ArtifactKind::Command)
        .count();
    if codex_commands > 0 {
        out.push(Severity::Info, "codex.prompts-deprecated", "~/.codex/prompts", Some(Target::Codex),
            format!("{codex_commands} command(s) are installed as Codex custom prompts, which Codex has deprecated in favor of skills; recent versions may not load them"),
            Some(CODEX_PROMPTS_DOC.into()));
    }

    // Cursor: commands moved from ~/.cursor/commands/*.md to ~/.cursor/skills/<name>/SKILL.md
    if let Some(legacy) = paths.legacy_commands_dir(Target::Cursor) {
        let mut left: Vec<String> = fs::read_dir(&legacy)
            .into_iter()
            .flatten()
            .flatten()
            .filter(|e| e.path().is_file() && e.path().extension().is_some_and(|x| x == "md"))
            .filter_map(|e| e.path().file_stem().map(|s| s.to_string_lossy().to_string()))
            .filter(|s| !s.starts_with('.'))
            .collect();
        left.sort();
        if !left.is_empty() {
            out.push(Severity::Info, "cursor.legacy-commands", "~/.cursor/commands", Some(Target::Cursor),
                format!("{} command(s) still in ~/.cursor/commands ({}); Cursor and T3 Code prefer skills in ~/.cursor/skills with disable-model-invocation: true", left.len(), left.join(", ")),
                Some(format!("`librarian adopt <names...> --kind command --from cursor` moves them into your personal source and installs them as Cursor skills (or run `librarian sync` for managed ones). {CURSOR_SKILLS_DOC}")));
        }
    }

    // Install state (drift, conflicts, plugin lag)
    let st = build_status(paths, config, lock, state, remote, false)?;
    for s in &st.sources {
        if s.upstream_outdated {
            out.push(Severity::Info, "source.upstream", &s.name, None, "upstream has new commits",
                Some("`librarian diff` shows what changed, `librarian update` installs it".into()));
        }
        if let Some(e) = &s.remote_error {
            out.push(Severity::Warn, "source.remote", &s.name, None, format!("remote check failed: {e}"), None);
        }
    }
    for row in &st.rows {
        for (target, cell) in &row.cells {
            let subject = format!("{} {}", row.kind, row.name);
            let (code, message, hint): (&'static str, String, Option<String>) = match cell.state {
                CellState::Drifted => ("install.drifted", "edited locally; sync will not overwrite it".into(),
                    Some(match (config.sources.iter().find(|s| s.name == row.source).is_some_and(|s| s.is_local()),
                                paths.artifact_path(*target, row.kind, &row.name)) {
                        (false, Some(p)) => format!(
                            "keep your edit as your own {kind}: `librarian new {kind} {name}-custom --from {}`, then `librarian sync --force` restores the original",
                            p.display(), kind = row.kind, name = row.name),
                        _ => "move the change into the source, then `librarian sync`; or `librarian sync --force` to discard it".into(),
                    })),
                CellState::Missing => ("install.missing", "not installed".into(), Some("run `librarian sync`".into())),
                CellState::Outdated => ("install.outdated", "older than librarian.lock".into(), Some("run `librarian sync`".into())),
                CellState::Conflict => ("install.conflict", "an unmanaged copy with different content blocks the install".into(),
                    Some(format!("`librarian adopt {} --from {target}` keeps yours; `librarian sync --force` replaces it", row.name))),
                CellState::PluginDiff => {
                    let detail = cell.detail.clone().unwrap_or_default();
                    if let Some(repo) = &row.plugin_repo {
                        out.push(Severity::Info, "claude.plugin-other-repo", subject, Some(*target),
                            format!("Claude Code has this from {repo}, the other CLIs from source '{}'; the two differ", row.source),
                            Some(format!("nothing to run: each follows its own repo. To have one version everywhere, point source '{}' in librarian.toml and Claude Code's marketplace at the same repo", row.source)));
                        continue;
                    }
                    match row.plugin_newer {
                        Some(true) => ("claude.plugin-newer",
                            format!("Claude Code already updated its plugin ({detail}); the other CLIs still have the locked version"),
                            Some("run `librarian update` (`librarian diff` shows what changes first)".into())),
                        Some(false) => ("claude.plugin-older",
                            format!("Claude's native plugin is behind librarian.lock ({detail})"),
                            Some("update it in Claude Code: /plugin, then update the marketplace".into())),
                        None => ("claude.plugin-differs",
                            format!("Claude's native plugin differs from librarian.lock ({detail})"),
                            Some("`librarian diff` and `/plugin` in Claude Code show which one is current".into())),
                    }
                }
                CellState::Duplicate if row.kind != ArtifactKind::Skill => ("claude.duplicate",
                    "loaded from both the native plugin and ~/.claude/commands".into(), Some("delete one copy".into())),
                _ => continue,
            };
            out.push(Severity::Warn, code, subject, Some(*target), message, hint);
        }
    }

    // Rules
    let cursor_rules: Vec<String> = fs::read_dir(paths.home_dir.join(".cursor/rules"))
        .into_iter()
        .flatten()
        .flatten()
        .filter(|e| e.path().extension().is_some_and(|x| x == "mdc"))
        .map(|e| e.path().file_stem().unwrap_or_default().to_string_lossy().to_string())
        .collect();
    let managed_rules: BTreeSet<&str> = lock
        .sources
        .values()
        .flat_map(|l| l.artifacts.iter())
        .filter(|a| a.kind == ArtifactKind::Rule)
        .map(|a| a.name.as_str())
        .collect();
    let mut cursor_rules = cursor_rules;
    cursor_rules.sort();
    let (adopted, pending): (Vec<String>, Vec<String>) = cursor_rules
        .into_iter()
        .partition(|r| managed_rules.contains(r.as_str()));
    if !pending.is_empty() {
        out.push(Severity::Warn, "rules.cursor-home", "~/.cursor/rules", Some(Target::Cursor),
            format!("Cursor does not load this folder globally, so these rules are not applied anywhere: {}", pending.join(", ")),
            Some(format!("`librarian adopt {} --kind rule --from cursor` makes them personal rules for Claude, Codex and Gemini; then paste `librarian rules` into Cursor Settings > Rules > User Rules. Rules about one project belong in that project's .cursor/rules instead. {CURSOR_RULES_FORUM}", pending.join(" "))));
    }
    if !adopted.is_empty() {
        out.push(Severity::Info, "rules.cursor-home-adopted", "~/.cursor/rules", Some(Target::Cursor),
            format!("already in your rules, so these .mdc copies do nothing and can be deleted: {}", adopted.join(", ")),
            Some("make sure Cursor gets them through Settings > Rules > User Rules (`librarian rules`)".into()));
    }
    let manual_rules = config.sources.iter().any(|s| {
        s.effective_targets(&config.defaults).contains(&Target::Cursor)
            && lock.sources.get(&s.name).is_some_and(|l| l.artifacts.iter().any(|a| a.kind == ArtifactKind::Rule))
    });
    if manual_rules && adopted.is_empty() && paths.rule_dest(Target::Cursor, "") == RuleDest::Manual {
        out.push(Severity::Info, "rules.cursor-manual", "rules", Some(Target::Cursor),
            "Cursor has no global rules file the Librarian can write",
            Some("paste the output of `librarian rules --target cursor` into Cursor Settings > Rules > User Rules".into()));
    }

    // Claude Code's Bash sandbox: diff, status --remote and every sync fail inside it
    if crate::claude_settings::sandbox_blocks_librarian(paths) {
        out.push(Severity::Warn, "claude.sandbox", "~/.claude/settings.json", Some(Target::Claude),
            "Claude Code's Bash sandbox is on and does not exclude librarian, so agents' librarian commands fail with \"Operation not permitted\" or ask for permission on every call",
            Some("run `librarian claude-settings --apply`".into()));
    }
    // Claude Code's file tools: the skill has agents edit personal skills under the config folder
    if crate::claude_settings::file_tools_block_config(paths) {
        out.push(Severity::Warn, "claude.file-tools", "~/.claude/settings.json", Some(Target::Claude),
            "Claude Code blocks file writes outside the working folders and does not list librarian's config folder, so agents cannot edit personal skills",
            Some("run `librarian claude-settings --apply`".into()));
    }

    // Leftovers
    for target in Target::ALL {
        for dir in [Some(paths.target_skills_dir(target)), paths.target_commands_dir(target)].into_iter().flatten() {
            for e in fs::read_dir(&dir).into_iter().flatten().flatten() {
                if e.file_name().to_string_lossy().starts_with(".librarian-tmp-") {
                    out.push(Severity::Warn, "fs.staging-leftover", e.path().display().to_string(), Some(target),
                        "staging folder left by an interrupted sync", Some("safe to delete".into()));
                }
            }
        }
    }
    for rec in state.installed.values() {
        if rec.name == RULES_BLOCK {
            continue;
        }
        if paths.artifact_path(rec.target, rec.kind, &rec.name).is_some_and(|p| !p.exists()) {
            out.push(Severity::Info, "state.orphan", format!("{} {}", rec.kind, rec.name), Some(rec.target),
                "recorded as installed but missing on disk", Some("run `librarian sync`".into()));
        }
    }

    // Background updates. Off is a choice, so it is no finding.
    let background = crate::background::State::load(paths);
    if background.is_on() {
        if !crate::background::installed(paths, &background) {
            out.push(Severity::Warn, "background.not-installed", "background", None,
                "background updates are on, but the service is missing or starts another librarian", Some("`librarian background on`".into()));
        }
        if let Some(trouble) = background.trouble(chrono::Utc::now()) {
            out.push(Severity::Warn, "background.failing", "background", None, format!("background updates are {trouble}"),
                Some("`librarian background run` shows each step".into()));
        }
    }

    // Usage reporting
    match crate::usage::state::find_token(paths) {
        None => {
            if crate::claude_settings::claude_code_in_use(paths) {
                out.push(Severity::Info, "usage.not-connected", "usage", None, "not connected",
                    Some("`librarian usage connect` reports this machine's Claude Code token usage to Milestone".into()));
            }
        }
        Some(_) => {
            for c in usage_checks(paths, &config.usage, remote) {
                let severity = match c.status {
                    CheckStatus::Fail => Severity::Error,
                    CheckStatus::Warn => Severity::Warn,
                    CheckStatus::Ok | CheckStatus::Skip => continue,
                };
                out.push(severity, c.code, "usage", None, c.message, c.hint);
            }
        }
    }

    let mut findings = out.0;
    findings.sort_by(|a, b| a.severity.cmp(&b.severity).then(a.code.cmp(b.code)).then(a.subject.cmp(&b.subject)));
    Ok(DoctorReport { findings, skills_checked })
}

/// Spec and size checks for one skill folder.
/// A personal skill made with `librarian new --from`: say when the original changed since.
fn check_fork(paths: &LibrarianPaths, config: &Config, lock: &Lockfile, skill_dir: &Path, subject: &str, out: &mut Out) {
    let Ok(raw) = fs::read_to_string(skill_dir.join("SKILL.md")) else { return };
    let Some(f) = crate::frontmatter::parse_markdown(&raw).frontmatter.forked_from.as_deref().and_then(ForkRef::parse) else {
        return;
    };
    let Some(src) = config.sources.iter().find(|s| s.name == f.source) else {
        out.push(Severity::Info, "fork.source-gone", subject, None,
            format!("copied from {}:{}, but source '{}' is no longer in librarian.toml", f.source, f.name, f.source), None);
        return;
    };
    let original = lock
        .sources
        .get(&f.source)
        .and_then(|l| l.artifacts.iter().find(|a| a.kind == ArtifactKind::Skill && a.name == f.name));
    match original {
        None => out.push(Severity::Info, "fork.original-gone", subject, None,
            format!("copied from {}:{}, which source '{}' no longer provides", f.source, f.name, f.source), None),
        Some(a) if !a.source_hash.starts_with(&f.hash) => {
            let dir = paths.source_dir(src);
            let orig = if a.rel_path == "." { dir } else { dir.join(&a.rel_path) };
            out.push(Severity::Info, "fork.original-changed", subject, None,
                format!("{}:{} changed since you copied it", f.source, f.name),
                Some(format!(
                    "compare with {}; when you have taken what you want, set `forked-from` to \"{}:{}@{}\"",
                    orig.display(), f.source, f.name, short_hash(&a.source_hash)
                )));
        }
        Some(_) => {}
    }
}

fn lint_skill(info: &SkillInfo, subject: &str, out: &mut Out) {
    if !info.has_frontmatter {
        out.push(Severity::Error, "spec.frontmatter", subject, None,
            "SKILL.md has no YAML frontmatter, so CLIs cannot tell what it is for",
            Some(format!("start the file with ---, name and description, ---. {SPEC_URL}")));
        return;
    }
    if !info.yaml_valid {
        out.push(Severity::Warn, "spec.yaml", subject, None,
            "frontmatter is not valid YAML (often an unquoted colon in the description); stricter CLIs may skip the skill",
            Some("quote the value: description: \"...\"".into()));
    }
    match &info.declared_name {
        None => out.push(Severity::Warn, "spec.name-missing", subject, None,
            "no `name` in the frontmatter (required by the Agent Skills spec)", Some(SPEC_URL.into())),
        Some(n) if *n != info.name => out.push(Severity::Error, "spec.name-mismatch", subject, None,
            format!("frontmatter name '{n}' differs from the folder name '{}'", info.name),
            Some(format!("the spec requires them to match. {SPEC_URL}"))),
        Some(n) if crate::scaffold::validate_name(n).is_err() => out.push(Severity::Warn, "spec.name-format", subject, None,
            format!("name '{n}' is not 1-{MAX_NAME} lowercase letters, digits and single hyphens"), Some(SPEC_URL.into())),
        _ => {}
    }
    let desc_len = info.description.as_deref().map_or(0, |d| d.chars().count());
    if info.description.as_deref().is_some_and(|d| d.trim_start().starts_with("TODO")) {
        out.push(Severity::Warn, "spec.description-todo", subject, None,
            "the description is still the TODO placeholder from `librarian new`; agents will not know when to load it",
            Some("say what it does and when to use it, then `librarian sync`".into()));
    }
    if desc_len == 0 {
        out.push(Severity::Error, "spec.description-missing", subject, None,
            "no description; agents decide when to load a skill from its description", Some(SPEC_URL.into()));
    } else if desc_len > MAX_DESCRIPTION {
        out.push(Severity::Error, "spec.description-length", subject, None,
            format!("description is {desc_len} characters; the spec allows {MAX_DESCRIPTION}"), Some(SPEC_URL.into()));
    }
    let listed = desc_len + info.when_to_use.as_deref().map_or(0, |w| w.chars().count());
    if listed > CLAUDE_LISTING_CAP {
        out.push(Severity::Warn, "claude.description-cap", subject, Some(Target::Claude),
            format!("description + when_to_use is {listed} characters; Claude Code cuts it at {CLAUDE_LISTING_CAP}"),
            Some(CLAUDE_SKILLS_URL.into()));
    }
    if info.lines > RECOMMENDED_MAX_LINES {
        out.push(Severity::Warn, "size.skill-md", subject, None,
            format!("SKILL.md is {} lines ({} words); Anthropic recommends under {RECOMMENDED_MAX_LINES}, with details in files the skill reads on demand", info.lines, info.words),
            Some(BEST_PRACTICES_URL.into()));
    }
}

/// Prose that ends up in front of an agent: the markdown of a skill (not its templates), or the
/// command/rule file.
pub fn artifact_texts(path: &Path, kind: ArtifactKind) -> Vec<String> {
    match kind {
        ArtifactKind::Skill => WalkDir::new(path)
            .into_iter()
            .flatten()
            .filter(|e| e.file_type().is_file())
            .filter(|e| e.path().strip_prefix(path).is_ok_and(is_translatable))
            .filter_map(|e| fs::read_to_string(e.path()).ok())
            .collect(),
        ArtifactKind::Command | ArtifactKind::Rule => fs::read_to_string(path).into_iter().collect(),
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum CheckStatus {
    Ok,
    Warn,
    Fail,
    /// Not run: it needs something an earlier check did not get (a token, an answer).
    Skip,
}

/// One health check of usage reporting (`librarian usage status`, `doctor`).
#[derive(Debug, Clone, Serialize)]
pub struct UsageCheck {
    pub code: &'static str,
    pub status: CheckStatus,
    pub message: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub hint: Option<String>,
}

fn check(code: &'static str, status: CheckStatus, message: impl Into<String>, hint: Option<&str>) -> UsageCheck {
    UsageCheck { code, status, message: message.into(), hint: hint.map(str::to_string) }
}

/// Days before expiry when `usage.token` warns.
const TOKEN_WARN_DAYS: i64 = 14;

/// The usage checks: all of them with `network`, otherwise only the offline ones (`hook`,
/// `backlog`, `repos`, `environment`, and `token` as present or missing).
pub fn usage_checks(paths: &LibrarianPaths, config: &crate::config::UsageConfig, network: bool) -> Vec<UsageCheck> {
    use crate::usage::{self, state};
    use CheckStatus::{Fail, Ok as Pass, Skip, Warn};
    let setup = usage::Setup::new(paths, config);
    let token = state::find_token(paths);
    let st = state::UsageState::load(paths);
    let mut out = Vec::new();
    // In Claude Code cloud `connect` saves nothing: the token goes in the environment's variables.
    let cloud_hint = setup.remote.then(|| state::cloud_token_hint(&setup.endpoint.url));
    let connect = Some(cloud_hint.as_deref().unwrap_or("`librarian usage connect`"));

    let me = network.then(|| setup.client().me(token.as_ref().map_or("", |t| t.value.as_str())));
    let source = setup.endpoint.source.describe();
    match &me {
        None => {}
        Some(Err(e)) => out.push(check("usage.endpoint", Fail, format!("{} is unreachable ({source}): {e:#}", setup.endpoint.url),
            Some("check the network, or the URL in LIBRARIAN_MILESTONE_URL, usage.json or [usage] endpoint"))),
        Some(Ok(_)) => out.push(check("usage.endpoint", Pass, format!("{} ({source})", setup.endpoint.url), None)),
    }

    match (&token, &me) {
        (None, _) => out.push(check("usage.token", Fail, "no usage token: reporting is off", connect)),
        (Some(t), Some(Ok(r))) if r.status == 401 => out.push(check("usage.token", Fail,
            format!("Milestone rejected the token in {} (401): unknown, revoked or expired", t.origin()), connect)),
        (Some(t), Some(Ok(r))) if r.ok() => {
            let id = usage::Identity::from_me(&r.body);
            match id.expires_at {
                Some(e) if e < chrono::Utc::now() + chrono::Duration::days(TOKEN_WARN_DAYS) => out.push(check("usage.token", Warn,
                    format!("the token in {} expires on {}", t.origin(), e.format("%Y-%m-%d")), connect)),
                _ => out.push(check("usage.token", Pass, format!("found in {}", t.origin()), None)),
            }
        }
        (Some(t), _) => out.push(check("usage.token", Pass, format!("found in {}", t.origin()), None)),
    }

    if network {
        match (&token, &me) {
            (Some(_), Some(Ok(r))) if r.ok() => {
                out.push(check("usage.identity", Pass, usage::Identity::from_me(&r.body).describe(), None))
            }
            _ => out.push(check("usage.identity", Skip, "needs a token Milestone accepts", None)),
        }
        let answered_426 = match &me {
            Some(Ok(r)) if r.status == 426 => Some(usage::push_error(r)),
            _ => None,
        };
        match answered_426.or_else(|| st.version_error.clone()) {
            Some(m) => out.push(check("usage.version", Fail, m, Some("update librarian: run the install command again"))),
            None if matches!(&me, Some(Ok(_))) => out.push(check("usage.version", Pass, format!("Milestone accepts protocol v{}", usage::PROTOCOL_VERSION), None)),
            None => out.push(check("usage.version", Skip, "Milestone did not answer", None)),
        }
    }

    if token.is_none() {
        for code in ["usage.hook", "usage.backlog", "usage.repos"] {
            out.push(check(code, Skip, "not connected", None));
        }
    } else {
        if crate::claude_settings::has_usage_hook(paths) {
            out.push(check("usage.hook", Pass, "the Stop hook `librarian usage hook` is in ~/.claude/settings.json", None));
        } else {
            out.push(check("usage.hook", Fail, "a usage token is set but no Stop hook runs `librarian usage hook`, so sessions are not reported",
                Some("`librarian claude-settings --apply`")));
        }
        let waiting = usage::backlog(paths, &st);
        if waiting.is_empty() {
            let last = st.last_push.map(|t| format!(" (last push {})", t.format("%Y-%m-%d %H:%M UTC"))).unwrap_or_default();
            out.push(check("usage.backlog", Pass, format!("no session waiting{last}"), None));
        } else {
            let err = st.latest_error().map(|e| format!("; last error: {e}")).unwrap_or_default();
            out.push(check("usage.backlog", Warn,
                format!("{} session(s) changed more than an hour ago and not accepted by Milestone yet{err}", waiting.len()),
                Some("`librarian usage push`")));
        }
        if st.unmatched_repos.is_empty() {
            out.push(check("usage.repos", Pass, "every repo in the last push belongs to a project", None));
        } else {
            out.push(check("usage.repos", Warn,
                format!("no Milestone project lists these repos, so their sessions show as unassigned: {}", st.unmatched_repos.join(", ")),
                Some("add the repo to the project's GitHub repos in Milestone")));
        }
    }

    let entry = usage::latest_entrypoint(paths).unwrap_or_else(|| "none yet".into());
    let cloud = if setup.remote { "Claude Code cloud" } else { "not cloud" };
    out.push(check("usage.environment", Pass, format!("host {}, latest session from {entry}, {cloud}", setup.host), None));
    out
}
