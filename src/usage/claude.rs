//! Claude Code transcripts: `~/.claude/projects/<dir>/<session>.jsonl`, and subagents in
//! `~/.claude/projects/<dir>/<session>/subagents/agent-*.jsonl` (their lines carry the parent's
//! `sessionId` and `"isSidechain": true`). Only counts and session metadata are read: never
//! prompts, replies, paths or tool data.

use chrono::{DateTime, Utc};
use serde::Deserialize;
use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::io::{BufRead, BufReader};
use std::path::{Path, PathBuf};
use std::time::SystemTime;
use walkdir::WalkDir;

use super::active::{self, Event};
use super::{Agent, Aggregator, Tokens};
use crate::paths::LibrarianPaths;

pub fn projects_dir(paths: &LibrarianPaths) -> PathBuf {
    paths.claude_dir().join("projects")
}

/// One transcript file and the session it belongs to, from its path.
#[derive(Debug, Clone)]
pub struct TranscriptFile {
    pub path: PathBuf,
    /// `<session>` of `<session>.jsonl`, or of `<session>/subagents/*.jsonl`.
    pub session: String,
    pub subagent: bool,
    pub modified: Option<SystemTime>,
}

/// Every transcript under `dir` (metadata only, nothing is read).
pub fn list_files(dir: &Path) -> Vec<TranscriptFile> {
    WalkDir::new(dir)
        .into_iter()
        .flatten()
        .filter(|e| e.file_type().is_file() && e.path().extension().is_some_and(|x| x == "jsonl"))
        .filter_map(|e| {
            let path = e.path();
            let parent = path.parent()?;
            let subagent = parent.file_name().is_some_and(|n| n == "subagents");
            let session = if subagent {
                parent.parent()?.file_name()?.to_string_lossy().into_owned()
            } else {
                path.file_stem()?.to_string_lossy().into_owned()
            };
            let modified = e.metadata().ok().and_then(|m| m.modified().ok());
            Some(TranscriptFile { path: path.to_path_buf(), session, subagent, modified })
        })
        .collect()
}

#[derive(Deserialize)]
struct Line {
    #[serde(rename = "type")]
    kind: Option<String>,
    #[serde(rename = "sessionId")]
    session_id: Option<String>,
    cwd: Option<String>,
    #[serde(rename = "gitBranch")]
    git_branch: Option<String>,
    entrypoint: Option<String>,
    version: Option<String>,
    timestamp: Option<String>,
    uuid: Option<String>,
    #[serde(rename = "requestId")]
    request_id: Option<String>,
    #[serde(rename = "isSidechain")]
    is_sidechain: Option<bool>,
    #[serde(rename = "isMeta")]
    is_meta: Option<bool>,
    #[serde(rename = "isCompactSummary")]
    is_compact_summary: Option<bool>,
    /// Set on lines a resumed or forked session copied from the session it came from. The
    /// original session still has them, so counting them again would count them twice.
    #[serde(rename = "forkedFrom")]
    forked_from: Option<serde::de::IgnoredAny>,
    message: Option<Message>,
    #[serde(rename = "mcpMeta", default, deserialize_with = "lenient")]
    mcp_meta: Option<McpMeta>,
    #[serde(rename = "permissionDecision", default, deserialize_with = "lenient")]
    permission: Option<Permission>,
}

/// Who allowed or refused the tool of a result: `source` is `user_temporary`, `user_permanent` or
/// `user_reject` when a person did.
#[derive(Deserialize)]
struct Permission {
    source: Option<String>,
}

/// What an MCP tool's result says about itself: `_meta["claude/endTurn"]` ends the turn there,
/// with no reply after it.
#[derive(Deserialize)]
struct McpMeta {
    #[serde(rename = "_meta")]
    meta: Option<ResultMeta>,
}

#[derive(Deserialize)]
struct ResultMeta {
    #[serde(rename = "claude/endTurn")]
    end_turn: Option<serde_json::Value>,
}

/// A value of another shape reads as none: it must not cost the whole line.
fn lenient<'de, D: serde::Deserializer<'de>, T: serde::de::DeserializeOwned>(d: D) -> Result<Option<T>, D::Error> {
    let value = serde_json::Value::deserialize(d)?;
    Ok(T::deserialize(value).ok())
}

#[derive(Deserialize)]
struct Message {
    id: Option<String>,
    model: Option<String>,
    stop_reason: Option<String>,
    usage: Option<UsageJson>,
    content: Option<Content>,
}

#[derive(Deserialize)]
#[serde(untagged)]
enum Content {
    Text(String),
    Parts(Vec<Part>),
    #[allow(dead_code)]
    Other(serde::de::IgnoredAny),
}

#[derive(Deserialize)]
struct Part {
    #[serde(rename = "type")]
    kind: Option<String>,
    text: Option<String>,
    id: Option<String>,
    name: Option<String>,
    input: Option<PartInput>,
}

/// A tool call's input: only the Skill tool's `skill` is read.
#[derive(Deserialize)]
#[serde(untagged)]
enum PartInput {
    Skill { skill: String },
    #[allow(dead_code)]
    Other(serde::de::IgnoredAny),
}

#[derive(Deserialize)]
struct UsageJson {
    input_tokens: Option<u64>,
    output_tokens: Option<u64>,
    cache_read_input_tokens: Option<u64>,
    cache_creation_input_tokens: Option<u64>,
    cache_creation: Option<CacheCreation>,
    server_tool_use: Option<ServerToolUse>,
}

#[derive(Deserialize)]
struct CacheCreation {
    ephemeral_5m_input_tokens: Option<u64>,
    ephemeral_1h_input_tokens: Option<u64>,
}

#[derive(Deserialize)]
struct ServerToolUse {
    web_search_requests: Option<u64>,
}

impl UsageJson {
    fn tokens(&self) -> Tokens {
        let (w5, w1) = match &self.cache_creation {
            Some(c) => (c.ephemeral_5m_input_tokens.unwrap_or(0), c.ephemeral_1h_input_tokens.unwrap_or(0)),
            // No breakdown: count every cache write as a 5-minute one.
            None => (self.cache_creation_input_tokens.unwrap_or(0), 0),
        };
        Tokens {
            input: self.input_tokens.unwrap_or(0),
            output: self.output_tokens.unwrap_or(0),
            cache_write_5m: w5,
            cache_write_1h: w1,
            cache_read: self.cache_read_input_tokens.unwrap_or(0),
            web_searches: self.server_tool_use.as_ref().and_then(|s| s.web_search_requests).unwrap_or(0),
        }
    }
}

/// A user line that is a prompt someone typed (or a slash command), not a tool result, a meta
/// line, a compaction summary, command output or a notification.
fn is_turn(line: &Line) -> bool {
    if line.is_meta == Some(true) || line.is_compact_summary == Some(true) {
        return false;
    }
    let typed = |s: &str| {
        let t = s.trim_start();
        !t.is_empty()
            && !["<local-command-", "<task-notification", "<system-reminder", "[Request interrupted"]
                .iter()
                .any(|p| t.starts_with(p))
    };
    match line.message.as_ref().and_then(|m| m.content.as_ref()) {
        Some(Content::Text(s)) => typed(s),
        Some(Content::Parts(parts)) => {
            !parts.iter().any(|p| p.kind.as_deref() == Some("tool_result"))
                && parts.iter().any(|p| p.kind.as_deref() == Some("text") && p.text.as_deref().is_some_and(typed))
        }
        _ => false,
    }
}

/// Skills and commands a line used: `(key, name, typed)`. The key tells copies of one use apart
/// from two uses. Names only: never a command's arguments.
fn skill_uses(line: &Line, n: usize) -> Vec<(String, String, bool)> {
    let mut out = Vec::new();
    let mut typed = |text: &str| {
        // A typed `/name` is recorded as `<command-name>/name</command-name>`, at the start of the
        // message or after `<command-message>`. Anything else quotes one.
        if !text.trim_start().starts_with("<command-") {
            return;
        }
        let name = text.split_once("<command-name>").and_then(|(_, r)| r.split_once("</command-name>")).map(|(n, _)| n.trim());
        if let Some(name) = name.and_then(|n| n.strip_prefix('/')).filter(|n| !n.is_empty()) {
            let id = line.uuid.clone().unwrap_or_else(|| n.to_string());
            out.push((format!("typed:{id}"), name.to_string(), true));
        }
    };
    match line.message.as_ref().and_then(|m| m.content.as_ref()) {
        Some(Content::Text(s)) if line.kind.as_deref() == Some("user") => typed(s),
        Some(Content::Parts(parts)) if line.kind.as_deref() == Some("user") => {
            parts.iter().filter(|p| p.kind.as_deref() == Some("text")).filter_map(|p| p.text.as_deref()).for_each(typed);
        }
        Some(Content::Parts(parts)) => {
            for (i, p) in parts.iter().enumerate() {
                if p.kind.as_deref() != Some("tool_use") || p.name.as_deref() != Some("Skill") {
                    continue;
                }
                if let Some(PartInput::Skill { skill }) = &p.input {
                    let name = skill.trim().trim_start_matches('/');
                    if !name.is_empty() {
                        let id = p.id.clone().unwrap_or_else(|| format!("{n}.{i}"));
                        out.push((format!("tool:{id}"), name.to_string(), false));
                    }
                }
            }
        }
        _ => {}
    }
    out
}

/// Tools that wait for the person: the time until their result is not the agent's.
const ASKS_THE_PERSON: [&str; 2] = ["AskUserQuestion", "ExitPlanMode"];

/// What a user or assistant line says about whether the agent is working.
fn event(line: &Line, at: DateTime<Utc>) -> Event {
    let message = line.message.as_ref();
    let content = message.and_then(|m| m.content.as_ref());
    let parts: &[Part] = match content {
        Some(Content::Parts(parts)) => parts,
        _ => &[],
    };
    let has = |kind: &str| parts.iter().any(|p| p.kind.as_deref() == Some(kind));
    if line.kind.as_deref() == Some("assistant") {
        let asks = parts.iter().any(|p| p.name.as_deref().is_some_and(|n| ASKS_THE_PERSON.contains(&n)));
        let working = match message.and_then(|m| m.stop_reason.as_deref()) {
            Some(reason) => matches!(reason, "tool_use" | "pause_turn"),
            None => has("tool_use"),
        };
        return Event { at, agent: true, working: working && !asks, result: false, asked: false, request: line.request_id.clone() };
    }
    let starts = |prefix: &str| match content {
        Some(Content::Text(s)) => s.trim_start().starts_with(prefix),
        _ => parts.iter().any(|p| p.text.as_deref().is_some_and(|t| t.trim_start().starts_with(prefix))),
    };
    let interrupted = starts("[Request interrupted");
    let result = has("tool_result");
    let ends_turn = line.mcp_meta.as_ref().and_then(|m| m.meta.as_ref()).is_some_and(|m| m.end_turn == Some(true.into()));
    Event {
        at,
        agent: result || interrupted,
        // The output of a local command such as `/model` starts no work.
        working: !interrupted && !ends_turn && !starts("<local-command-"),
        result,
        asked: line.permission.as_ref().and_then(|p| p.source.as_deref()).is_some_and(|s| s.starts_with("user")),
        request: None,
    }
}

fn parse_time(s: &str) -> Option<DateTime<Utc>> {
    DateTime::parse_from_rfc3339(s).ok().map(|d| d.with_timezone(&Utc))
}

/// Read one transcript into `agg`. Lines that do not parse are skipped. With `only`, lines of
/// other sessions are ignored.
pub fn read_file(file: &TranscriptFile, agg: &mut Aggregator, only: Option<&BTreeSet<String>>) {
    let Ok(f) = fs::File::open(&file.path) else { return };
    let reader = BufReader::new(f);
    let mut events: BTreeMap<String, Vec<Event>> = BTreeMap::new();
    for (n, raw) in reader.lines().enumerate() {
        let Ok(raw) = raw else { break };
        // Cheap filter before parsing: only user and assistant lines matter.
        if !raw.contains("\"timestamp\"") || !(raw.contains("\"user\"") || raw.contains("\"assistant\"")) {
            continue;
        }
        let Ok(line) = serde_json::from_str::<Line>(&raw) else { continue };
        let kind = line.kind.as_deref().unwrap_or_default();
        if (kind != "user" && kind != "assistant") || line.forked_from.is_some() {
            continue;
        }
        let session = line.session_id.clone().filter(|s| !s.is_empty()).unwrap_or_else(|| file.session.clone());
        if only.is_some_and(|o| !o.contains(&session)) {
            continue;
        }
        let Some(at) = line.timestamp.as_deref().and_then(parse_time) else { continue };
        let agent = if file.subagent || line.is_sidechain == Some(true) { Agent::Subagent } else { Agent::Main };
        // A subagent's lines inside the main file (older Claude Code) would mix two clocks.
        if file.subagent || agent == Agent::Main {
            events.entry(session.clone()).or_default().push(event(&line, at));
        }
        let acc = agg.session(&session);
        acc.seen(at, agent);
        acc.fields(
            at,
            agent,
            line.entrypoint.as_deref(),
            line.version.as_deref(),
            line.git_branch.as_deref(),
            line.cwd.as_deref(),
        );
        for (key, name, typed) in skill_uses(&line, n) {
            acc.skill(key, at, name, typed);
        }
        if kind == "user" {
            if agent == Agent::Main && is_turn(&line) {
                acc.turn(at);
            }
            continue;
        }
        let Some(msg) = &line.message else { continue };
        let Some(model) = msg.model.as_deref().filter(|m| !m.is_empty() && *m != "<synthetic>") else { continue };
        let Some(usage) = &msg.usage else { continue };
        let tokens = usage.tokens();
        if tokens.is_zero() {
            continue;
        }
        let key = line
            .request_id
            .clone()
            .or_else(|| msg.id.clone())
            .unwrap_or_else(|| format!("{}#{n}", file.path.display()));
        acc.request(key, at, model, agent, tokens);
    }
    for (session, events) in events {
        agg.session(&session).worked(active::spans(events));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn turns_are_typed_prompts_only() {
        let parse = |s: &str| serde_json::from_str::<Line>(s).unwrap();
        assert!(is_turn(&parse(r#"{"type":"user","message":{"content":"hello"}}"#)));
        assert!(is_turn(&parse(r#"{"type":"user","message":{"content":"<command-name>/model</command-name>"}}"#)));
        assert!(is_turn(&parse(r#"{"type":"user","message":{"content":[{"type":"image"},{"type":"text","text":"look"}]}}"#)));
        assert!(!is_turn(&parse(r#"{"type":"user","message":{"content":[{"type":"tool_result","content":"x"}]}}"#)));
        assert!(!is_turn(&parse(r#"{"type":"user","isMeta":true,"message":{"content":"x"}}"#)));
        assert!(!is_turn(&parse(r#"{"type":"user","isCompactSummary":true,"message":{"content":"x"}}"#)));
        assert!(!is_turn(&parse(r#"{"type":"user","message":{"content":"<local-command-stdout>x</local-command-stdout>"}}"#)));
        assert!(!is_turn(&parse(r#"{"type":"user","message":{"content":"<task-notification>x"}}"#)));
        assert!(!is_turn(&parse(r#"{"type":"user","message":{"content":[{"type":"text","text":"[Request interrupted by user]"}]}}"#)));
    }

    #[test]
    fn lines_say_whether_the_agent_is_working() {
        let ev = |s: &str| {
            let e = event(&serde_json::from_str::<Line>(s).unwrap(), Utc::now());
            (e.agent, e.working)
        };
        assert_eq!(ev(r#"{"type":"user","message":{"content":"hello"}}"#), (false, true));
        assert_eq!(ev(r#"{"type":"user","message":{"content":"<task-notification>x"}}"#), (false, true));
        assert_eq!(ev(r#"{"type":"user","message":{"content":[{"type":"tool_result","content":"x"}]}}"#), (true, true));
        let ends = |meta: &str| format!(r#"{{"type":"user","mcpMeta":{meta},"message":{{"content":[{{"type":"tool_result","content":"x"}}]}}}}"#);
        assert_eq!(ev(&ends(r#"{"_meta":{"claude/endTurn":true}}"#)), (true, false));
        assert_eq!(ev(&ends(r#"{"_meta":{"claude/endTurn":false}}"#)), (true, true));
        assert_eq!(ev(&ends(r#""another shape""#)), (true, true), "the line still counts");
        assert_eq!(ev(r#"{"type":"user","message":{"content":[{"type":"text","text":"[Request interrupted by user]"}]}}"#), (true, false));
        assert_eq!(ev(r#"{"type":"user","message":{"content":"<local-command-stdout>x</local-command-stdout>"}}"#), (false, false));
        assert_eq!(ev(r#"{"type":"assistant","message":{"stop_reason":"tool_use","content":[{"type":"thinking"}]}}"#), (true, true));
        assert_eq!(ev(r#"{"type":"assistant","message":{"stop_reason":"end_turn","content":[{"type":"text","text":"x"}]}}"#), (true, false));
        assert_eq!(ev(r#"{"type":"assistant","message":{"content":[{"type":"tool_use","name":"Bash"}]}}"#), (true, true));
        assert_eq!(ev(r#"{"type":"assistant","message":{"stop_reason":"tool_use","content":[{"type":"tool_use","name":"AskUserQuestion"}]}}"#), (true, false));
    }

    #[test]
    fn a_result_says_whether_a_person_was_asked() {
        let asked = |permission: &str| {
            let line = format!(r#"{{"type":"user","permissionDecision":{permission},"message":{{"content":[{{"type":"tool_result"}}]}}}}"#);
            event(&serde_json::from_str::<Line>(&line).unwrap(), Utc::now()).asked
        };
        assert!(asked(r#"{"decision":"accept","source":"user_temporary"}"#));
        assert!(asked(r#"{"decision":"reject","source":"user_reject"}"#));
        assert!(!asked(r#"{"decision":"accept","source":"config","reasonType":"rule"}"#));
        assert!(!asked("3"));
    }

    #[test]
    fn lines_copied_by_a_resume_or_fork_are_not_counted_again() {
        let dir = tempfile::tempdir().unwrap();
        let usage = r#""message":{"model":"claude-opus-4-5","usage":{"input_tokens":100,"output_tokens":1}}"#;
        let write = |name: &str, body: String| {
            let path = dir.path().join(format!("{name}.jsonl"));
            fs::write(&path, body).unwrap();
            TranscriptFile { path, session: name.into(), subagent: false, modified: None }
        };
        let original = write(
            "a",
            format!(
                "{{\"type\":\"user\",\"sessionId\":\"a\",\"timestamp\":\"2026-12-01T10:00:00Z\",\"message\":{{\"content\":\"hi\"}}}}\n\
                 {{\"type\":\"assistant\",\"sessionId\":\"a\",\"timestamp\":\"2026-12-01T10:00:05Z\",\"requestId\":\"req_1\",{usage}}}\n"
            ),
        );
        let fork = write(
            "b",
            format!(
                "{{\"type\":\"user\",\"sessionId\":\"b\",\"forkedFrom\":{{\"sessionId\":\"a\"}},\"timestamp\":\"2026-12-01T10:00:00Z\",\"message\":{{\"content\":\"hi\"}}}}\n\
                 {{\"type\":\"assistant\",\"sessionId\":\"b\",\"forkedFrom\":{{\"sessionId\":\"a\"}},\"timestamp\":\"2026-12-01T10:00:05Z\",\"requestId\":\"req_1\",{usage}}}\n\
                 {{\"type\":\"assistant\",\"sessionId\":\"b\",\"timestamp\":\"2026-12-02T09:00:00Z\",\"requestId\":\"req_2\",{usage}}}\n"
            ),
        );
        let mut agg = Aggregator::new();
        read_file(&original, &mut agg, None);
        read_file(&fork, &mut agg, None);
        let sessions = agg.finish();
        let input = |id: &str| -> u64 {
            sessions.iter().find(|s| s.id == id).unwrap().usage.iter().map(|b| b.tokens.input).sum()
        };
        assert_eq!(input("a"), 100);
        assert_eq!(input("b"), 100, "only the fork's own request counts");
        let b = sessions.iter().find(|s| s.id == "b").unwrap();
        assert_eq!(b.started_at.to_rfc3339(), "2026-12-02T09:00:00+00:00");
        assert!(b.activity.iter().all(|a| a.turns == 0));
    }

    #[test]
    fn skill_uses_are_tool_calls_and_typed_names() {
        let uses = |s: &str| skill_uses(&serde_json::from_str::<Line>(s).unwrap(), 7);
        let tool = r#"{"type":"assistant","message":{"content":[
            {"type":"tool_use","id":"toolu_1","name":"Skill","input":{"skill":"engineering:ui","args":"secret"}},
            {"type":"tool_use","id":"toolu_2","name":"Write","input":{"skill":3,"content":"x"}},
            {"type":"text","text":"<command-name>/quoted</command-name>"}]}}"#;
        assert_eq!(uses(tool), vec![("tool:toolu_1".into(), "engineering:ui".into(), false)]);
        let typed = r#"{"type":"user","uuid":"u1","message":{"content":"<command-message>plan</command-message>\n<command-name>/engineering:plan</command-name>\n<command-args>secret</command-args>"}}"#;
        assert_eq!(uses(typed), vec![("typed:u1".into(), "engineering:plan".into(), true)]);
        assert!(uses(r#"{"type":"user","message":{"content":"why does <command-name>/plan</command-name> show up?"}}"#).is_empty());
    }

    #[test]
    fn cache_writes_without_breakdown_count_as_5m() {
        let u: UsageJson = serde_json::from_str(r#"{"input_tokens":1,"output_tokens":2,"cache_creation_input_tokens":30,"cache_read_input_tokens":4}"#).unwrap();
        let t = u.tokens();
        assert_eq!((t.cache_write_5m, t.cache_write_1h, t.cache_read), (30, 0, 4));
        let u: UsageJson = serde_json::from_str(r#"{"cache_creation_input_tokens":30,"cache_creation":{"ephemeral_5m_input_tokens":10,"ephemeral_1h_input_tokens":20},"server_tool_use":{"web_search_requests":2}}"#).unwrap();
        let t = u.tokens();
        assert_eq!((t.cache_write_5m, t.cache_write_1h, t.web_searches), (10, 20, 2));
    }
}
