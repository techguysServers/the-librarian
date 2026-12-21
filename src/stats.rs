//! `librarian stats`: what each CLI loads before you type (context cost) and what actually gets
//! used, read from local session logs. Nothing leaves the machine.
//!
//! Usage sources:
//! * Claude Code: `~/.claude/projects/**/*.jsonl`, `Skill` tool calls and `<command-name>` markers
//! * Codex: `~/.codex/sessions/**/*.jsonl`, shell commands that read a `skills/<name>/SKILL.md`
//!
//! Cursor and Gemini CLI do not keep comparable local logs, so their usage is not measured.

use anyhow::Result;
use chrono::{DateTime, Duration, Utc};
use serde::Serialize;
use serde_json::Value;
use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::{Path, PathBuf};
use std::time::SystemTime;
use walkdir::WalkDir;

use crate::claude_plugins::ClaudePluginIndex;
use crate::config::{ArtifactKind, Target};
use crate::inventory::{SkillInfo, estimate_tokens, list_skills};
use crate::lock::Lockfile;
use crate::paths::LibrarianPaths;
use crate::readers::{Confidence, TOOLS, first_wins, skill_roots};

#[derive(Debug, Clone, Serialize)]
pub struct UsageEvent {
    pub tool: Target,
    pub kind: ArtifactKind,
    /// As invoked (`engineering:grilling`, `/build`).
    pub raw: String,
    /// Without plugin prefix or slash (`grilling`, `build`).
    pub name: String,
    pub at: DateTime<Utc>,
}

#[derive(Debug, Clone, Default, Serialize)]
pub struct Usage {
    pub events: Vec<UsageEvent>,
    pub claude_sessions: usize,
    pub codex_sessions: usize,
}

#[derive(Debug, Clone, Default, Serialize)]
pub struct UseCount {
    pub count: usize,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub last: Option<DateTime<Utc>>,
}

impl Usage {
    /// Count per (kind, base name) and tool.
    pub fn counts(&self) -> BTreeMap<(ArtifactKind, String), BTreeMap<Target, UseCount>> {
        let mut out: BTreeMap<(ArtifactKind, String), BTreeMap<Target, UseCount>> = BTreeMap::new();
        for e in &self.events {
            let c = out
                .entry((e.kind, e.name.clone()))
                .or_default()
                .entry(e.tool)
                .or_default();
            c.count += 1;
            if c.last.is_none_or(|l| e.at > l) {
                c.last = Some(e.at);
            }
        }
        out
    }
}

pub fn base_name(raw: &str) -> String {
    let s = raw.trim().trim_start_matches('/');
    s.rsplit(':').next().unwrap_or(s).to_string()
}

fn recent_jsonl(root: &Path, since: DateTime<Utc>) -> Vec<PathBuf> {
    let since_sys: SystemTime = since.into();
    WalkDir::new(root)
        .into_iter()
        .flatten()
        .filter(|e| e.file_type().is_file() && e.path().extension().is_some_and(|x| x == "jsonl"))
        .filter(|e| {
            e.metadata()
                .ok()
                .and_then(|m| m.modified().ok())
                .is_some_and(|m| m >= since_sys)
        })
        .map(|e| e.into_path())
        .collect()
}

fn timestamp(v: &Value) -> Option<DateTime<Utc>> {
    let s = v.get("timestamp")?.as_str()?;
    DateTime::parse_from_rfc3339(s).ok().map(|d| d.with_timezone(&Utc))
}

/// Text between `open` and `close`, for every occurrence.
fn between<'a>(text: &'a str, open: &str, close: &str) -> Vec<&'a str> {
    let mut out = Vec::new();
    let mut rest = text;
    while let Some(i) = rest.find(open) {
        let after = &rest[i + open.len()..];
        let Some(j) = after.find(close) else { break };
        out.push(&after[..j]);
        rest = &after[j + close.len()..];
    }
    out
}

pub fn scan_claude(projects_dir: &Path, since: DateTime<Utc>) -> (Vec<UsageEvent>, usize) {
    let files = recent_jsonl(projects_dir, since);
    let mut events = Vec::new();
    let mut seen = BTreeSet::new();
    for file in &files {
        let Ok(text) = fs::read_to_string(file) else { continue };
        for line in text.lines() {
            let has_skill = line.contains("\"Skill\"");
            let has_cmd = line.contains("<command-name>");
            if !has_skill && !has_cmd {
                continue;
            }
            let Ok(v) = serde_json::from_str::<Value>(line) else { continue };
            let Some(at) = timestamp(&v).filter(|t| *t >= since) else { continue };

            if has_skill
                && let Some(content) = v.pointer("/message/content").and_then(Value::as_array)
            {
                for item in content {
                    if item.get("type").and_then(Value::as_str) != Some("tool_use")
                        || item.get("name").and_then(Value::as_str) != Some("Skill")
                    {
                        continue;
                    }
                    let Some(skill) = item.pointer("/input/skill").and_then(Value::as_str) else {
                        continue;
                    };
                    let id = item.get("id").and_then(Value::as_str).unwrap_or_default();
                    if !id.is_empty() && !seen.insert(format!("tool:{id}")) {
                        continue;
                    }
                    events.push(UsageEvent {
                        tool: Target::Claude,
                        kind: ArtifactKind::Skill,
                        raw: skill.to_string(),
                        name: base_name(skill),
                        at,
                    });
                }
            }
            if has_cmd {
                let uuid = v.get("uuid").and_then(Value::as_str).unwrap_or_default();
                for raw in between(line, "<command-name>", "</command-name>") {
                    if !raw.starts_with('/') || raw.len() > 80 {
                        continue;
                    }
                    if !uuid.is_empty() && !seen.insert(format!("cmd:{uuid}:{raw}")) {
                        continue;
                    }
                    events.push(UsageEvent {
                        tool: Target::Claude,
                        kind: ArtifactKind::Command,
                        raw: raw.to_string(),
                        name: base_name(raw),
                        at,
                    });
                }
            }
        }
    }
    (events, files.len())
}

pub fn scan_codex(sessions_dir: &Path, since: DateTime<Utc>) -> (Vec<UsageEvent>, usize) {
    let files = recent_jsonl(sessions_dir, since);
    let mut events = Vec::new();
    for file in &files {
        let Ok(text) = fs::read_to_string(file) else { continue };
        let mut seen = BTreeSet::new();
        for line in text.lines() {
            if !line.contains("SKILL.md") || !line.contains("function_call") {
                continue;
            }
            let Ok(v) = serde_json::from_str::<Value>(line) else { continue };
            let Some(at) = timestamp(&v).filter(|t| *t >= since) else { continue };
            let Some(args) = v.pointer("/payload/arguments").and_then(Value::as_str) else {
                continue;
            };
            for name in skill_md_reads(args) {
                // One read per skill per session counts as one use.
                if seen.insert(name.clone()) {
                    events.push(UsageEvent {
                        tool: Target::Codex,
                        kind: ArtifactKind::Skill,
                        raw: name.clone(),
                        name,
                        at,
                    });
                }
            }
        }
    }
    (events, files.len())
}

/// Skill names in `.../skills/<name>/SKILL.md` paths inside a shell command.
fn skill_md_reads(cmd: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut rest = cmd;
    while let Some(i) = rest.find("/SKILL.md") {
        let before = &rest[..i];
        if let Some(slash) = before.rfind('/') {
            let dir = &before[slash + 1..];
            let parent = &before[..slash];
            if parent.ends_with("skills") && !dir.is_empty() {
                out.push(dir.to_string());
            }
        }
        rest = &rest[i + "/SKILL.md".len()..];
    }
    out
}

/// Last change of the oldest session log in the window: how far back the usage counts really go.
pub fn oldest_log(paths: &LibrarianPaths, days: u32) -> Option<DateTime<Utc>> {
    let since = Utc::now() - Duration::days(days as i64);
    [paths.home_dir.join(".claude").join("projects"), paths.home_dir.join(".codex").join("sessions")]
        .iter()
        .flat_map(|dir| recent_jsonl(dir, since))
        .filter_map(|f| fs::metadata(f).ok()?.modified().ok())
        .min()
        .map(DateTime::<Utc>::from)
}

pub fn collect_usage(paths: &LibrarianPaths, days: u32) -> Usage {
    let since = Utc::now() - Duration::days(days as i64);
    let (mut events, claude_sessions) =
        scan_claude(&paths.home_dir.join(".claude").join("projects"), since);
    let (codex, codex_sessions) =
        scan_codex(&paths.home_dir.join(".codex").join("sessions"), since);
    events.extend(codex);
    events.sort_by_key(|e| e.at);
    Usage {
        events,
        claude_sessions,
        codex_sessions,
    }
}

#[derive(Debug, Clone, Serialize)]
pub struct ToolContext {
    pub tool: Target,
    pub skills: usize,
    pub listing_chars: usize,
    pub est_tokens: usize,
    /// Folders the tool reads, with the number of skills in each.
    pub roots: Vec<(String, usize, Confidence)>,
    /// Skill names found in more than one folder the tool reads.
    pub duplicates: Vec<String>,
    /// The tool keeps one copy per name (the first folder wins), so duplicates cost nothing.
    pub first_wins: bool,
}

#[derive(Debug, Clone, Serialize)]
pub struct SkillStat {
    pub name: String,
    pub source: String,
    pub visible_in: Vec<Target>,
    pub listing_chars: usize,
    pub skill_md_lines: usize,
    pub kb: f64,
    pub uses: BTreeMap<Target, UseCount>,
    pub total_uses: usize,
}

#[derive(Debug, Clone, Serialize)]
pub struct CommandStat {
    pub name: String,
    pub uses: usize,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub last: Option<DateTime<Utc>>,
}

#[derive(Debug, Clone, Serialize)]
pub struct StatsReport {
    pub days: u32,
    pub claude_sessions: usize,
    pub codex_sessions: usize,
    pub tools: Vec<ToolContext>,
    pub skills: Vec<SkillStat>,
    pub commands: Vec<CommandStat>,
    /// Skills used in the window that no CLI folder has.
    pub used_but_missing: Vec<MissingSkill>,
}

#[derive(Debug, Clone, Serialize)]
pub struct MissingSkill {
    pub name: String,
    /// Names as invoked (`engineering:coding-standards`).
    pub invoked_as: Vec<String>,
    pub uses: UseCount,
    /// Invoked through a plugin a source provides, so it was removed or renamed upstream.
    /// Otherwise it is a built-in or claude.ai skill the Librarian does not manage.
    pub removed_upstream: bool,
}

/// Every skill each CLI can see, per folder.
pub fn visible_skills(paths: &LibrarianPaths, plugins: &ClaudePluginIndex) -> BTreeMap<Target, Vec<(String, SkillInfo, Confidence)>> {
    let mut out = BTreeMap::new();
    let mut cache: BTreeMap<PathBuf, Vec<SkillInfo>> = BTreeMap::new();
    for tool in TOOLS {
        let mut list = Vec::new();
        for root in skill_roots(paths, tool, plugins) {
            let skills = cache
                .entry(root.dir.clone())
                .or_insert_with(|| list_skills(&root.dir));
            for s in skills.iter() {
                list.push((root.label.clone(), s.clone(), root.confidence));
            }
        }
        out.insert(tool, list);
    }
    out
}

pub fn build_stats(paths: &LibrarianPaths, lock: &Lockfile, days: u32) -> Result<StatsReport> {
    let plugins = ClaudePluginIndex::scan(&paths.claude_installed_plugins_file());
    let visible = visible_skills(paths, &plugins);
    let usage = collect_usage(paths, days);
    let counts = usage.counts();

    let managed: BTreeMap<String, String> = lock
        .sources
        .iter()
        .flat_map(|(src, l)| {
            l.artifacts
                .iter()
                .filter(|a| a.kind == ArtifactKind::Skill)
                .map(move |a| (a.name.clone(), src.clone()))
        })
        .collect();
    let managed_commands: BTreeSet<String> = lock
        .sources
        .values()
        .flat_map(|l| l.artifacts.iter())
        .filter(|a| a.kind == ArtifactKind::Command)
        .map(|a| a.name.clone())
        .collect();

    let mut tools = Vec::new();
    let mut by_name: BTreeMap<String, SkillStat> = BTreeMap::new();
    for (tool, list) in &visible {
        let mut roots: Vec<(String, usize, Confidence)> = Vec::new();
        let mut names = BTreeSet::new();
        let mut duplicates = BTreeSet::new();
        let mut chars = 0;
        let mut listed = 0;
        let dedupe = first_wins(*tool);
        for (label, info, confidence) in list {
            if tool.command_is_skill()
                && managed_commands.contains(&info.name)
                && !managed.contains_key(&info.name)
            {
                continue;
            }
            match roots.iter_mut().find(|r| &r.0 == label) {
                Some(r) => r.1 += 1,
                None => roots.push((label.clone(), 1, *confidence)),
            }
            let first = names.insert(info.name.clone());
            if !first {
                duplicates.insert(info.name.clone());
            }
            if (first || !dedupe) && !info.disable_model_invocation {
                chars += info.listing_chars();
                listed += 1;
            }

            let stat = by_name.entry(info.name.clone()).or_insert_with(|| SkillStat {
                name: info.name.clone(),
                source: managed.get(&info.name).cloned().unwrap_or_else(|| {
                    label.strip_prefix("plugin ").map_or("unmanaged".to_string(), |p| format!("claude-plugin:{p}"))
                }),
                visible_in: Vec::new(),
                listing_chars: 0,
                skill_md_lines: 0,
                kb: 0.0,
                uses: counts.get(&(ArtifactKind::Skill, info.name.clone())).cloned().unwrap_or_default(),
                total_uses: 0,
            });
            if !stat.visible_in.contains(tool) {
                stat.visible_in.push(*tool);
            }
            stat.listing_chars = stat.listing_chars.max(info.listing_chars());
            stat.skill_md_lines = stat.skill_md_lines.max(info.lines);
            stat.kb = stat.kb.max(info.bytes as f64 / 1024.0);
        }
        roots.retain(|r| r.1 > 0);
        tools.push(ToolContext {
            tool: *tool,
            skills: listed,
            listing_chars: chars,
            est_tokens: estimate_tokens(chars),
            roots,
            duplicates: duplicates.into_iter().collect(),
            first_wins: dedupe,
        });
    }

    let mut skills: Vec<SkillStat> = by_name
        .into_values()
        .map(|mut s| {
            s.total_uses = s.uses.values().map(|u| u.count).sum();
            s
        })
        .collect();
    skills.sort_by(|a, b| b.total_uses.cmp(&a.total_uses).then(b.listing_chars.cmp(&a.listing_chars)));

    let known_skills: BTreeSet<&String> = skills.iter().map(|s| &s.name).collect();
    let mut known_plugins: BTreeSet<String> = crate::refs::RefContext::from_lock(lock)
        .plugins()
        .iter()
        .cloned()
        .collect();
    known_plugins.extend(plugins.plugins.iter().map(|p| p.id.split('@').next().unwrap_or(&p.id).to_string()));
    let mut used_but_missing: Vec<MissingSkill> = counts
        .iter()
        .filter(|((kind, name), _)| *kind == ArtifactKind::Skill && !known_skills.contains(name))
        .map(|((_, name), per_tool)| {
            let mut total = UseCount::default();
            for c in per_tool.values() {
                total.count += c.count;
                if c.last > total.last {
                    total.last = c.last;
                }
            }
            let invoked_as: Vec<String> = usage
                .events
                .iter()
                .filter(|e| e.kind == ArtifactKind::Skill && &e.name == name)
                .map(|e| e.raw.clone())
                .collect::<BTreeSet<_>>()
                .into_iter()
                .collect();
            let removed_upstream = invoked_as.iter().any(|raw| {
                raw.split_once(':').is_some_and(|(p, _)| known_plugins.contains(p))
            });
            MissingSkill { name: name.clone(), invoked_as, uses: total, removed_upstream }
        })
        .collect();
    used_but_missing.sort_by_key(|m| (!m.removed_upstream, std::cmp::Reverse(m.uses.count)));

    let known_commands = known_command_names(paths, lock, &plugins);
    let mut commands: Vec<CommandStat> = counts
        .iter()
        .filter(|((kind, name), _)| *kind == ArtifactKind::Command && known_commands.contains(name))
        .map(|((_, name), per_tool)| CommandStat {
            name: name.clone(),
            uses: per_tool.values().map(|c| c.count).sum(),
            last: per_tool.values().filter_map(|c| c.last).max(),
        })
        .collect();
    for name in &known_commands {
        if !commands.iter().any(|c| &c.name == name) {
            commands.push(CommandStat { name: name.clone(), uses: 0, last: None });
        }
    }
    commands.sort_by(|a, b| b.uses.cmp(&a.uses).then(a.name.cmp(&b.name)));

    Ok(StatsReport {
        days,
        claude_sessions: usage.claude_sessions,
        codex_sessions: usage.codex_sessions,
        tools,
        skills,
        commands,
        used_but_missing,
    })
}

/// The skill and command names Claude Code can use here, without their plugin prefix. They tell a
/// typed `/name` apart from a built-in like `/clear`.
#[derive(Debug, Clone, Default)]
pub struct KnownNames {
    pub skills: BTreeSet<String>,
    pub commands: BTreeSet<String>,
}

impl KnownNames {
    pub fn load(paths: &LibrarianPaths) -> Self {
        let lock = Lockfile::load_or_default(&paths.lock_file()).unwrap_or_default();
        let plugins = ClaudePluginIndex::scan(&paths.claude_installed_plugins_file());
        let commands = known_command_names(paths, &lock, &plugins);
        let skills = visible_skills(paths, &plugins)
            .remove(&Target::Claude)
            .unwrap_or_default()
            .into_iter()
            .map(|(_, info, _)| info.name)
            // A CLI that takes commands as skills has them in its skills folder too.
            .filter(|n| !commands.contains(n))
            .collect();
        Self { skills, commands }
    }
}

/// Commands that come from a source or a Claude plugin (built-ins like /clear are excluded).
fn known_command_names(paths: &LibrarianPaths, lock: &Lockfile, plugins: &ClaudePluginIndex) -> BTreeSet<String> {
    let mut out: BTreeSet<String> = lock
        .sources
        .values()
        .flat_map(|l| l.artifacts.iter())
        .filter(|a| a.kind == ArtifactKind::Command)
        .map(|a| a.name.clone())
        .collect();
    out.extend(
        plugins
            .artifacts
            .keys()
            .filter(|(k, _)| *k == ArtifactKind::Command)
            .map(|(_, n)| n.clone()),
    );
    for target in Target::ALL {
        for dir in [paths.target_commands_dir(target), paths.legacy_commands_dir(target)]
            .into_iter()
            .flatten()
        {
            if let Ok(entries) = fs::read_dir(dir) {
                for e in entries.flatten() {
                    if let Some(stem) = e.path().file_stem() {
                        out.insert(stem.to_string_lossy().to_string());
                    }
                }
            }
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn counts_claude_skill_calls_and_commands_once() {
        let dir = tempfile::tempdir().unwrap();
        let now = Utc::now().to_rfc3339();
        let old = (Utc::now() - Duration::days(90)).to_rfc3339();
        let skill = |id: &str, ts: &str, skill: &str| {
            format!(r#"{{"timestamp":"{ts}","message":{{"content":[{{"type":"tool_use","id":"{id}","name":"Skill","input":{{"skill":"{skill}"}}}}]}}}}"#)
        };
        let lines = [
            skill("a", &now, "engineering:grilling"),
            skill("a", &now, "engineering:grilling"), // same call copied into a resumed session
            skill("b", &now, "grilling"),
            skill("c", &old, "engineering:pr"), // outside the window
            format!(r#"{{"timestamp":"{now}","uuid":"u1","message":{{"content":"<command-name>/engineering:build</command-name>"}}}}"#),
        ];
        fs::write(dir.path().join("s.jsonl"), lines.join("\n")).unwrap();

        let (events, files) = scan_claude(dir.path(), Utc::now() - Duration::days(30));
        assert_eq!(files, 1);
        let usage = Usage { events, ..Default::default() };
        let counts = usage.counts();
        assert_eq!(counts[&(ArtifactKind::Skill, "grilling".into())][&Target::Claude].count, 2);
        assert!(!counts.contains_key(&(ArtifactKind::Skill, "pr".into())));
        assert_eq!(counts[&(ArtifactKind::Command, "build".into())][&Target::Claude].count, 1);
    }

    #[test]
    fn finds_codex_skill_reads() {
        assert_eq!(
            skill_md_reads("sed -n '1,220p' /Users/x/.codex/skills/linear/SKILL.md && cat ~/.agents/skills/pr/SKILL.md"),
            vec!["linear", "pr"]
        );
        assert!(skill_md_reads("cat docs/SKILL.md").is_empty());
    }
}
