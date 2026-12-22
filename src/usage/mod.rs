//! `librarian usage`: Claude Code token usage, aggregated per session x UTC hour x model x agent,
//! pushed to Milestone. The contract with the server is `docs/specs/usage-reporting.md`
//! (protocol v1). Nothing but counts, the names of the skills and commands used, and session
//! metadata is sent: never prompts, replies, file paths (only the last folder name), tool inputs
//! or outputs. `health.rs` reports how a cloud session started.

pub mod active;
pub mod claude;
pub mod health;
pub mod milestone;
pub mod state;

use anyhow::{Result, bail};
use chrono::{DateTime, Duration, Local, Utc};
use serde::{Serialize, Serializer};
use serde_json::Value;
use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::path::Path;

use crate::config::{ArtifactKind, UsageConfig};
use crate::paths::LibrarianPaths;
use crate::stats::KnownNames;
use claude::TranscriptFile;
use milestone::{Client, Response};
use state::{Endpoint, Machine, Token, UsageState};

pub const PROTOCOL_VERSION: u32 = 1;
pub const TOOL: &str = "claude-code";
/// At most this many sessions per request (the server refuses more with 413).
pub const MAX_SESSIONS: usize = 200;
/// Requests stay well under the server's 5 MB limit.
const MAX_BODY: usize = 4 * 1024 * 1024;
/// Default windows: `push` and the hook look 7 days back, `connect` backfills 30.
pub const PUSH_DAYS: i64 = 7;
pub const BACKFILL_DAYS: i64 = 30;

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum Agent {
    Main,
    Subagent,
}

/// Token counts, in the order and with the names of the protocol.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize)]
pub struct Tokens {
    pub input: u64,
    pub output: u64,
    pub cache_write_5m: u64,
    pub cache_write_1h: u64,
    pub cache_read: u64,
    pub web_searches: u64,
}

impl Tokens {
    pub fn is_zero(&self) -> bool {
        *self == Tokens::default()
    }

    /// Every token kind together (web searches are requests, not tokens).
    pub fn total(&self) -> u64 {
        self.input + self.output + self.cache_write_5m + self.cache_write_1h + self.cache_read
    }

    pub fn add(&mut self, o: &Tokens) {
        self.input += o.input;
        self.output += o.output;
        self.cache_write_5m += o.cache_write_5m;
        self.cache_write_1h += o.cache_write_1h;
        self.cache_read += o.cache_read;
        self.web_searches += o.web_searches;
    }
}

/// The start of the UTC hour `at` falls in.
pub fn hour_of(at: DateTime<Utc>) -> DateTime<Utc> {
    let s = at.timestamp();
    DateTime::from_timestamp(s - s.rem_euclid(3600), 0).unwrap_or(at)
}

/// `2026-12-09T21:00:04Z`: ISO-8601 UTC, whole seconds.
pub fn iso(at: &DateTime<Utc>) -> String {
    at.format("%Y-%m-%dT%H:%M:%SZ").to_string()
}

fn ser_iso<S: Serializer>(at: &DateTime<Utc>, s: S) -> std::result::Result<S::Ok, S::Error> {
    s.serialize_str(&iso(at))
}

struct Request {
    at: DateTime<Utc>,
    model: String,
    agent: Agent,
    tokens: Tokens,
}

struct SkillEvent {
    at: DateTime<Utc>,
    name: String,
    typed: bool,
}

struct Activity {
    turns: u64,
    first: DateTime<Utc>,
    last: DateTime<Utc>,
}

/// Session metadata, each from the latest line that has it.
#[derive(Default)]
struct Fields {
    entrypoint: Option<(DateTime<Utc>, String)>,
    version: Option<(DateTime<Utc>, String)>,
    branch: Option<(DateTime<Utc>, String)>,
    cwd: Option<(DateTime<Utc>, String)>,
}

impl Fields {
    fn set(slot: &mut Option<(DateTime<Utc>, String)>, at: DateTime<Utc>, v: Option<&str>) {
        let Some(v) = v.map(str::trim).filter(|v| !v.is_empty()) else { return };
        if slot.as_ref().is_none_or(|(t, _)| at >= *t) {
            *slot = Some((at, v.to_string()));
        }
    }

    fn get(slot: &Option<(DateTime<Utc>, String)>) -> Option<String> {
        slot.as_ref().map(|(_, v)| v.clone())
    }
}

/// One session while its transcript lines are read.
#[derive(Default)]
pub struct SessionAcc {
    /// One usage per request id, the last line seen winning.
    requests: HashMap<String, Request>,
    /// One use per tool call or typed command.
    skills: HashMap<String, SkillEvent>,
    activity: BTreeMap<DateTime<Utc>, Activity>,
    /// When the agent was working, over the main transcript and the subagents'.
    worked: Vec<active::Span>,
    first_at: Option<DateTime<Utc>>,
    last_at: Option<DateTime<Utc>>,
    /// Metadata from the main session's lines, and from any line (used when there is no main
    /// line: a subagent may run in another folder).
    main: Fields,
    any: Fields,
}

impl SessionAcc {
    pub(crate) fn seen(&mut self, at: DateTime<Utc>, _agent: Agent) {
        self.first_at = Some(self.first_at.map_or(at, |f| f.min(at)));
        self.last_at = Some(self.last_at.map_or(at, |l| l.max(at)));
        let a = self.activity.entry(hour_of(at)).or_insert(Activity { turns: 0, first: at, last: at });
        a.first = a.first.min(at);
        a.last = a.last.max(at);
    }

    pub(crate) fn fields(
        &mut self,
        at: DateTime<Utc>,
        agent: Agent,
        entrypoint: Option<&str>,
        version: Option<&str>,
        branch: Option<&str>,
        cwd: Option<&str>,
    ) {
        let targets: &mut [&mut Fields] = if agent == Agent::Main { &mut [&mut self.main, &mut self.any] } else { &mut [&mut self.any] };
        for f in targets.iter_mut() {
            Fields::set(&mut f.entrypoint, at, entrypoint);
            Fields::set(&mut f.version, at, version);
            Fields::set(&mut f.branch, at, branch);
            Fields::set(&mut f.cwd, at, cwd);
        }
    }

    pub(crate) fn turn(&mut self, at: DateTime<Utc>) {
        if let Some(a) = self.activity.get_mut(&hour_of(at)) {
            a.turns += 1;
        }
    }

    pub(crate) fn worked(&mut self, spans: Vec<active::Span>) {
        self.worked.extend(spans);
    }

    pub(crate) fn request(&mut self, key: String, at: DateTime<Utc>, model: &str, agent: Agent, tokens: Tokens) {
        self.requests.insert(key, Request { at, model: model.to_string(), agent, tokens });
    }

    pub(crate) fn skill(&mut self, key: String, at: DateTime<Utc>, name: String, typed: bool) {
        self.skills.insert(key, SkillEvent { at, name, typed });
    }
}

/// Transcript lines grouped by session.
#[derive(Default)]
pub struct Aggregator {
    sessions: BTreeMap<String, SessionAcc>,
}

impl Aggregator {
    pub fn new() -> Self {
        Self::default()
    }

    pub(crate) fn session(&mut self, id: &str) -> &mut SessionAcc {
        self.sessions.entry(id.to_string()).or_default()
    }

    pub fn finish(self) -> Vec<SessionData> {
        self.sessions
            .into_iter()
            .filter_map(|(id, acc)| {
                let (started_at, last_at) = (acc.first_at?, acc.last_at?);
                let pick = |main: &Option<(DateTime<Utc>, String)>, any: &Option<(DateTime<Utc>, String)>| {
                    Fields::get(main).or_else(|| Fields::get(any))
                };
                let mut buckets: BTreeMap<(DateTime<Utc>, String, Agent), UsageBucket> = BTreeMap::new();
                for r in acc.requests.values() {
                    let hour = hour_of(r.at);
                    let b = buckets.entry((hour, r.model.clone(), r.agent)).or_insert_with(|| UsageBucket {
                        hour,
                        model: r.model.clone(),
                        agent: r.agent,
                        requests: 0,
                        tokens: Tokens::default(),
                        first_at: r.at,
                        last_at: r.at,
                    });
                    b.requests += 1;
                    b.tokens.add(&r.tokens);
                    b.first_at = b.first_at.min(r.at);
                    b.last_at = b.last_at.max(r.at);
                }
                let active = active::seconds_per_hour(acc.worked);
                let activity = acc
                    .activity
                    .iter()
                    .map(|(hour, a)| ActivityRow {
                        hour: *hour,
                        turns: a.turns,
                        active_seconds: active.get(hour).copied().unwrap_or(0),
                        first_at: a.first,
                        last_at: a.last,
                    })
                    .collect();
                let mut skills: Vec<SkillUse> = acc
                    .skills
                    .into_values()
                    .map(|e| SkillUse { at: e.at, name: e.name.chars().take(200).collect(), typed: e.typed })
                    .collect();
                skills.sort();
                Some(SessionData {
                    id,
                    entrypoint: pick(&acc.main.entrypoint, &acc.any.entrypoint),
                    tool_version: pick(&acc.main.version, &acc.any.version),
                    branch: pick(&acc.main.branch, &acc.any.branch),
                    cwd: pick(&acc.main.cwd, &acc.any.cwd),
                    started_at,
                    last_at,
                    usage: buckets.into_values().collect(),
                    activity,
                    skills,
                })
            })
            .collect()
    }
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct UsageBucket {
    #[serde(serialize_with = "ser_iso")]
    pub hour: DateTime<Utc>,
    pub model: String,
    pub agent: Agent,
    pub requests: u64,
    #[serde(flatten)]
    pub tokens: Tokens,
    #[serde(serialize_with = "ser_iso")]
    pub first_at: DateTime<Utc>,
    #[serde(serialize_with = "ser_iso")]
    pub last_at: DateTime<Utc>,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct ActivityRow {
    #[serde(serialize_with = "ser_iso")]
    pub hour: DateTime<Utc>,
    pub turns: u64,
    /// Seconds the agent was working in this hour, at most 3600.
    pub active_seconds: u64,
    #[serde(serialize_with = "ser_iso")]
    pub first_at: DateTime<Utc>,
    #[serde(serialize_with = "ser_iso")]
    pub last_at: DateTime<Utc>,
}

/// One use of a skill or command, as the transcript names it.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
pub struct SkillUse {
    pub at: DateTime<Utc>,
    pub name: String,
    /// Typed as `/name` by the user, not called with the Skill tool.
    pub typed: bool,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct SkillBucket {
    #[serde(serialize_with = "ser_iso")]
    pub hour: DateTime<Utc>,
    pub kind: ArtifactKind,
    pub name: String,
    pub uses: u64,
    #[serde(serialize_with = "ser_iso")]
    pub last_at: DateTime<Utc>,
}

/// Count uses per hour, kind and name. A typed name that is neither a skill nor a command here
/// is a built-in like `/clear`, and is left out.
pub fn skill_buckets(uses: &[SkillUse], known: &KnownNames) -> Vec<SkillBucket> {
    let mut out: BTreeMap<(DateTime<Utc>, ArtifactKind, &str), SkillBucket> = BTreeMap::new();
    for u in uses {
        let base = crate::stats::base_name(&u.name);
        let kind = if known.skills.contains(&base) {
            ArtifactKind::Skill
        } else if known.commands.contains(&base) {
            ArtifactKind::Command
        } else if u.typed {
            continue;
        } else {
            ArtifactKind::Skill
        };
        let hour = hour_of(u.at);
        let b = out.entry((hour, kind, &u.name)).or_insert_with(|| SkillBucket {
            hour,
            kind,
            name: u.name.clone(),
            uses: 0,
            last_at: u.at,
        });
        b.uses += 1;
        b.last_at = b.last_at.max(u.at);
    }
    out.into_values().collect()
}

/// One session, read from its transcripts. `cwd` stays on this machine: only its last segment
/// (`folder`) is sent.
#[derive(Debug, Clone)]
pub struct SessionData {
    pub id: String,
    pub entrypoint: Option<String>,
    pub tool_version: Option<String>,
    pub branch: Option<String>,
    pub cwd: Option<String>,
    pub started_at: DateTime<Utc>,
    pub last_at: DateTime<Utc>,
    pub usage: Vec<UsageBucket>,
    pub activity: Vec<ActivityRow>,
    pub skills: Vec<SkillUse>,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct SessionPayload {
    pub tool: &'static str,
    pub session_id: String,
    pub entrypoint: Option<String>,
    pub tool_version: Option<String>,
    pub repo: Option<String>,
    pub folder: Option<String>,
    pub branch: Option<String>,
    #[serde(serialize_with = "ser_iso")]
    pub started_at: DateTime<Utc>,
    #[serde(serialize_with = "ser_iso")]
    pub last_at: DateTime<Utc>,
    pub usage: Vec<UsageBucket>,
    pub activity: Vec<ActivityRow>,
    /// Left out when empty, so a session without skills keeps the hash it was accepted with.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub skills: Vec<SkillBucket>,
}

impl SessionPayload {
    pub fn new(d: &SessionData, repo: Option<String>, known: &KnownNames) -> Self {
        Self {
            tool: TOOL,
            session_id: d.id.chars().take(200).collect(),
            entrypoint: d.entrypoint.clone(),
            tool_version: d.tool_version.clone(),
            repo,
            folder: d.cwd.as_deref().and_then(folder_of),
            branch: d.branch.clone(),
            started_at: d.started_at,
            last_at: d.last_at,
            usage: d.usage.clone(),
            activity: d.activity.clone(),
            skills: skill_buckets(&d.skills, known),
        }
    }

    /// What decides whether the session is sent again.
    pub fn hash(&self) -> String {
        crate::hash::hash_bytes(serde_json::to_string(self).unwrap_or_default().as_bytes())
    }
}

#[derive(Debug, Clone, Serialize)]
pub struct ClientInfo {
    pub name: &'static str,
    pub version: &'static str,
}

#[derive(Debug, Clone, Serialize)]
pub struct Payload {
    pub v: u32,
    pub client: ClientInfo,
    pub host: String,
    pub remote: bool,
    pub sessions: Vec<SessionPayload>,
}

impl Payload {
    pub fn new(host: &str, remote: bool, sessions: Vec<SessionPayload>) -> Self {
        Self {
            v: PROTOCOL_VERSION,
            client: ClientInfo { name: "librarian", version: env!("CARGO_PKG_VERSION") },
            host: host.to_string(),
            remote,
            sessions,
        }
    }
}

/// The last segment of a path, on either separator.
pub fn folder_of(cwd: &str) -> Option<String> {
    cwd.split(['/', '\\']).rfind(|s| !s.is_empty()).map(str::to_string)
}

/// A git remote URL as lowercase `owner/name`: HTTPS (with or without credentials), SSH
/// (`git@host:owner/name.git`, `ssh://git@host:22/owner/name`), with or without `.git`. None for
/// a local path or anything without two path segments.
pub fn normalize_remote(url: &str) -> Option<String> {
    let s = url.trim().trim_end_matches('/');
    let path = if let Some(i) = s.find("://") {
        let rest = &s[i + 3..];
        if s[..i].eq_ignore_ascii_case("file") {
            return None;
        }
        let slash = rest.find('/')?;
        &rest[slash + 1..]
    } else if crate::paths::looks_like_local_path(s) {
        return None;
    } else {
        &s[s.find(':')? + 1..]
    };
    let segments: Vec<&str> = path.split('/').filter(|p| !p.is_empty()).collect();
    if segments.len() < 2 {
        return None;
    }
    let owner = segments[segments.len() - 2];
    let name = segments[segments.len() - 1];
    let name = name.strip_suffix(".git").unwrap_or(name);
    if owner.is_empty() || name.is_empty() {
        return None;
    }
    Some(format!("{owner}/{name}").to_lowercase())
}

/// `origin` of each session folder, looked up once per folder per run.
#[derive(Default)]
pub struct RepoResolver {
    cache: HashMap<String, Option<String>>,
}

impl RepoResolver {
    pub fn repo(&mut self, cwd: Option<&str>) -> Option<String> {
        let cwd = cwd?;
        self.cache
            .entry(cwd.to_string())
            .or_insert_with(|| {
                let dir = Path::new(cwd);
                if !dir.is_dir() {
                    return None;
                }
                crate::git::run_in(dir, &["remote", "get-url", "origin"]).ok().and_then(|u| normalize_remote(&u))
            })
            .clone()
    }
}

/// `*` matches any run of characters, `?` one; case-insensitive.
pub fn glob_match(pattern: &str, text: &str) -> bool {
    let p: Vec<char> = pattern.trim().to_lowercase().chars().collect();
    let t: Vec<char> = text.to_lowercase().chars().collect();
    let (mut pi, mut ti, mut star, mut mark) = (0, 0, None, 0);
    while ti < t.len() {
        if pi < p.len() && (p[pi] == '?' || p[pi] == t[ti]) {
            pi += 1;
            ti += 1;
        } else if pi < p.len() && p[pi] == '*' {
            star = Some(pi);
            mark = ti;
            pi += 1;
        } else if let Some(s) = star {
            pi = s + 1;
            mark += 1;
            ti = mark;
        } else {
            return false;
        }
    }
    while pi < p.len() && p[pi] == '*' {
        pi += 1;
    }
    pi == p.len()
}

/// The session's repo matches a `[usage] exclude` glob. Sessions without a repo never match.
pub fn is_excluded(repo: Option<&str>, exclude: &[String]) -> bool {
    repo.is_some_and(|r| exclude.iter().any(|g| glob_match(g, r)))
}

/// Which sessions to read.
pub enum Select<'a> {
    /// This one, whatever the age of its files.
    Session(&'a str),
    /// Sessions with a file modified since `cutoff`, and (with a state) modified since the last
    /// push that finished with them.
    Since { cutoff: DateTime<Utc>, state: Option<&'a UsageState> },
}

/// Each session's newest file modification.
fn latest_mtimes(files: &[TranscriptFile]) -> BTreeMap<&str, DateTime<Utc>> {
    let mut out: BTreeMap<&str, DateTime<Utc>> = BTreeMap::new();
    for f in files {
        let Some(m) = f.modified else { continue };
        let m: DateTime<Utc> = m.into();
        let e = out.entry(f.session.as_str()).or_insert(m);
        *e = (*e).max(m);
    }
    out
}

/// Read the selected sessions (all of each one's files, so totals are complete). Returns the
/// sessions found and the candidate session ids.
pub fn collect(files: &[TranscriptFile], select: &Select) -> (Vec<SessionData>, BTreeSet<String>) {
    let candidates: BTreeSet<String> = match select {
        Select::Session(id) => [id.to_string()].into(),
        Select::Since { cutoff, state } => latest_mtimes(files)
            .into_iter()
            .filter(|(_, m)| m >= cutoff)
            .filter(|(id, m)| {
                state.is_none_or(|s| s.sessions.get(*id).and_then(|x| x.checked_at).is_none_or(|c| *m > c))
            })
            .map(|(id, _)| id.to_string())
            .collect(),
    };
    let mut agg = Aggregator::new();
    for f in files.iter().filter(|f| candidates.contains(&f.session)) {
        claude::read_file(f, &mut agg, Some(&candidates));
    }
    (agg.finish(), candidates)
}

/// Everything a push or a check needs to know about this machine.
pub struct Setup {
    pub paths: LibrarianPaths,
    pub config: UsageConfig,
    pub machine: Machine,
    pub endpoint: Endpoint,
    pub host: String,
    pub remote: bool,
}

impl Setup {
    pub fn new(paths: &LibrarianPaths, config: &UsageConfig) -> Self {
        let machine = Machine::load(paths);
        Self::with_machine(paths, config, machine)
    }

    pub fn with_machine(paths: &LibrarianPaths, config: &UsageConfig, machine: Machine) -> Self {
        let endpoint = state::resolve_endpoint(&machine, config);
        let host = state::host_name(&machine);
        Self { paths: paths.clone(), config: config.clone(), machine, endpoint, host, remote: state::is_remote() }
    }

    pub fn client(&self) -> Client {
        Client::new(&self.endpoint.url)
    }
}

pub struct PushOptions {
    pub since: Duration,
    pub session: Option<String>,
    pub dry_run: bool,
    /// Leave sessions in folders macOS guards to the Stop hook (see `background::macos_guards`):
    /// their repo cannot be read here, and it must be known to send them right.
    pub skip_guarded: bool,
}

#[derive(Debug, Clone, Default, Serialize)]
pub struct PushReport {
    pub endpoint: String,
    pub dry_run: bool,
    /// Sessions read from transcripts (changed since they were last pushed).
    pub sessions_read: usize,
    /// Sessions sent (with --dry-run: that would be sent).
    pub sent: usize,
    pub accepted: usize,
    /// Read, but the same as what Milestone already has.
    pub unchanged: usize,
    /// Dropped by `[usage] exclude`.
    pub excluded: usize,
    pub failed: usize,
    pub requests: usize,
    pub unmatched_repos: Vec<String>,
    pub errors: Vec<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub version_error: Option<String>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub payloads: Vec<Payload>,
}

/// What a push changes in the state file, applied to a fresh copy just before saving (a hook
/// push may have saved in the meantime).
#[derive(Default)]
struct StateChanges {
    checked: Vec<String>,
    accepted: Vec<(String, String, Option<String>)>,
    errored: Vec<(String, String)>,
    unmatched: Option<Vec<String>>,
    last_error: Option<Option<String>>,
    version_error: Option<Option<String>>,
    pushed: bool,
    scanned: bool,
    caught_up: bool,
}

impl StateChanges {
    fn apply(self, s: &mut UsageState, scan_start: DateTime<Utc>, now: DateTime<Utc>) {
        for id in self.checked {
            let e = s.sessions.entry(id).or_default();
            e.checked_at = Some(scan_start);
            e.error = None;
        }
        for (id, hash, repo) in self.accepted {
            let e = s.sessions.entry(id).or_default();
            e.hash = Some(hash);
            if repo.is_some() {
                e.repo = repo;
            }
            e.accepted_at = Some(now);
            e.checked_at = Some(scan_start);
            e.error = None;
        }
        for (id, err) in self.errored {
            s.sessions.entry(id).or_default().error = Some(err);
        }
        if let Some(u) = self.unmatched {
            s.unmatched_repos = u;
        }
        if let Some(e) = self.last_error {
            s.last_error = e;
        }
        if let Some(e) = self.version_error {
            s.version_error = e;
        }
        if self.pushed {
            s.last_push = Some(now);
        }
        if self.caught_up {
            s.format = state::FORMAT;
        }
        if self.scanned {
            s.last_scan = Some(scan_start);
        }
    }
}

/// Split into requests of at most [`MAX_SESSIONS`] sessions and about [`MAX_BODY`] bytes.
fn batches(items: Vec<(SessionPayload, String)>) -> Vec<Vec<(SessionPayload, String)>> {
    let mut out = Vec::new();
    let mut cur: Vec<(SessionPayload, String)> = Vec::new();
    let mut size = 0;
    for item in items {
        let len = serde_json::to_string(&item.0).map(|s| s.len()).unwrap_or(0);
        if !cur.is_empty() && (cur.len() >= MAX_SESSIONS || size + len > MAX_BODY) {
            out.push(std::mem::take(&mut cur));
            size = 0;
        }
        size += len;
        cur.push(item);
    }
    if !cur.is_empty() {
        out.push(cur);
    }
    out
}

/// Send every selected session whose payload changed since Milestone last accepted it. With
/// `dry_run`, build the payloads and send nothing (no token needed, the state is not touched).
pub fn push(setup: &Setup, token: Option<&Token>, opts: &PushOptions) -> Result<PushReport> {
    if token.is_none() && !opts.dry_run {
        bail!("Not connected: run `librarian usage connect` (or set {})", state::TOKEN_ENV);
    }
    let paths = &setup.paths;
    let scan_start = Utc::now();
    let st = UsageState::load(paths);
    let files = claude::list_files(&claude::projects_dir(paths));
    let mut catch_up = opts.session.is_none() && st.format < state::FORMAT && opts.since >= Duration::days(PUSH_DAYS);
    let select = match &opts.session {
        Some(id) => Select::Session(id),
        // The first push of a librarian that sends more than the last one did reads the last 30
        // days again, whatever was accepted, so Milestone gets the new part for them too.
        None if catch_up => {
            Select::Since { cutoff: scan_start - opts.since.max(Duration::days(BACKFILL_DAYS)), state: None }
        }
        None => Select::Since { cutoff: scan_start - opts.since, state: Some(&st) },
    };
    let (mut sessions, mut candidates) = collect(&files, &select);
    let guarded = |d: &SessionData| {
        opts.skip_guarded && d.cwd.as_deref().is_some_and(|c| crate::background::macos_guards(&paths.home_dir, Path::new(c)))
    };
    // The catch-up is done once for every session, so it waits for a push that can read them all:
    // the next one from the Stop hook. This one sends only what changed.
    if catch_up && sessions.iter().any(guarded) {
        catch_up = false;
        (sessions, candidates) = collect(&files, &Select::Since { cutoff: scan_start - opts.since, state: Some(&st) });
    }
    let mut report = PushReport {
        endpoint: setup.endpoint.url.clone(),
        dry_run: opts.dry_run,
        sessions_read: sessions.len(),
        ..Default::default()
    };
    let mut changes = StateChanges { scanned: opts.session.is_none(), ..Default::default() };
    // Candidates without a single dated line have nothing to send: done with them too.
    let found: BTreeSet<&str> = sessions.iter().map(|s| s.id.as_str()).collect();
    changes.checked.extend(candidates.iter().filter(|c| !found.contains(c.as_str())).cloned());

    let known = KnownNames::load(paths);
    let mut repos = RepoResolver::default();
    let mut to_send = Vec::new();
    for d in &sessions {
        if guarded(d) {
            continue;
        }
        // A folder deleted since (a worktree) keeps the repo Milestone already has.
        let repo = repos.repo(d.cwd.as_deref()).or_else(|| st.sessions.get(&d.id).and_then(|s| s.repo.clone()));
        if is_excluded(repo.as_deref(), &setup.config.exclude) {
            report.excluded += 1;
            changes.checked.push(d.id.clone());
            continue;
        }
        let payload = SessionPayload::new(d, repo, &known);
        let hash = payload.hash();
        if !catch_up && st.sessions.get(&d.id).and_then(|s| s.hash.as_deref()) == Some(hash.as_str()) {
            report.unchanged += 1;
            changes.checked.push(d.id.clone());
            continue;
        }
        to_send.push((payload, hash));
    }
    report.sent = to_send.len();
    let batches = batches(to_send);
    report.requests = batches.len();

    if opts.dry_run {
        report.payloads = batches
            .into_iter()
            .map(|b| Payload::new(&setup.host, setup.remote, b.into_iter().map(|(p, _)| p).collect()))
            .collect();
        return Ok(report);
    }

    let token = token.expect("checked above");
    let client = setup.client();
    let mut unmatched: BTreeSet<String> = BTreeSet::new();
    let mut any_accepted = false;
    let mut stop: Option<String> = None;
    for batch in batches {
        if let Some(err) = &stop {
            changes.errored.extend(batch.iter().map(|(p, _)| (p.session_id.clone(), err.clone())));
            report.failed += batch.len();
            continue;
        }
        let ids: Vec<String> = batch.iter().map(|(p, _)| p.session_id.clone()).collect();
        let payload = Payload::new(&setup.host, setup.remote, batch.iter().map(|(p, _)| p.clone()).collect());
        let body = serde_json::to_string(&payload)?;
        let fail = |report: &mut PushReport, changes: &mut StateChanges, err: &str| {
            report.failed += ids.len();
            report.errors.push(err.to_string());
            changes.errored.extend(ids.iter().map(|id| (id.clone(), err.to_string())));
        };
        match client.push(&token.value, &body) {
            Err(e) => {
                let err = format!("{e:#}");
                fail(&mut report, &mut changes, &err);
                stop = Some(err);
            }
            Ok(resp) if resp.ok() => {
                any_accepted = true;
                report.accepted += batch.len();
                for (p, hash) in batch {
                    changes.accepted.push((p.session_id, hash, p.repo));
                }
                if let Some(list) = resp.body.get("unmatched_repos").and_then(Value::as_array) {
                    unmatched.extend(list.iter().filter_map(Value::as_str).map(str::to_string));
                }
            }
            Ok(resp) => {
                let err = push_error(&resp);
                fail(&mut report, &mut changes, &err);
                match resp.status {
                    401 => stop = Some(err),
                    426 => {
                        report.version_error = Some(resp.body.get("error").and_then(Value::as_str).unwrap_or(&err).to_string());
                        changes.version_error = Some(report.version_error.clone());
                        stop = Some(err);
                    }
                    _ => {}
                }
            }
        }
    }
    report.unmatched_repos = unmatched.into_iter().collect();
    if any_accepted {
        changes.pushed = true;
        changes.unmatched = Some(report.unmatched_repos.clone());
        if report.version_error.is_none() {
            changes.version_error = Some(None);
        }
    }
    changes.caught_up = catch_up && report.errors.is_empty();
    changes.last_error = Some(report.errors.last().cloned());
    if report.errors.is_empty() && report.sent == 0 {
        // Nothing to send is not a new error, and not a reason to forget an old one either.
        changes.last_error = None;
    }
    let now = Utc::now();
    let mut fresh = UsageState::load(paths);
    changes.apply(&mut fresh, scan_start, now);
    fresh.save(paths)?;
    Ok(report)
}

/// How a refused push is reported.
pub fn push_error(resp: &Response) -> String {
    match resp.status {
        401 => "Milestone rejected the token (401): it was revoked or has expired; run `librarian usage connect` again".to_string(),
        426 => match resp.body.get("error").and_then(Value::as_str) {
            Some(m) => format!("{m} (HTTP 426)"),
            None => "Milestone does not support this version of librarian; update it (HTTP 426)".to_string(),
        },
        _ => format!("Milestone refused the push: {}", resp.error_message()),
    }
}

/// Who a token belongs to, from `/me`.
#[derive(Debug, Clone, Default, Serialize)]
pub struct Identity {
    pub user: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub email: Option<String>,
    pub team: String,
    pub token_name: String,
    pub scope: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub expires_at: Option<DateTime<Utc>>,
}

impl Identity {
    pub fn from_me(body: &Value) -> Self {
        let s = |p: &str| body.pointer(p).and_then(Value::as_str).map(str::to_string);
        let team = match (s("/team/name"), s("/team/org_slug"), s("/team/team_slug")) {
            (Some(n), Some(o), Some(t)) => format!("{n} ({o}/{t})"),
            (Some(n), _, _) => n,
            (None, Some(o), Some(t)) => format!("{o}/{t}"),
            _ => "?".to_string(),
        };
        Self {
            user: s("/user/name").or_else(|| s("/user/email")).unwrap_or_else(|| "?".into()),
            email: s("/user/email"),
            team,
            token_name: s("/token/name").unwrap_or_else(|| "?".into()),
            scope: s("/token/scope").unwrap_or_else(|| "?".into()),
            expires_at: s("/token/expires_at")
                .and_then(|e| DateTime::parse_from_rfc3339(&e).ok())
                .map(|d| d.with_timezone(&Utc)),
        }
    }

    pub fn describe(&self) -> String {
        let who = match &self.email {
            Some(e) if *e != self.user => format!("{} <{e}>", self.user),
            _ => self.user.clone(),
        };
        let expires = self.expires_at.map(|e| format!(", expires {}", e.format("%Y-%m-%d"))).unwrap_or_default();
        format!("{who}, team {}, token '{}' (scope {}{expires})", self.team, self.token_name, self.scope)
    }
}

/// Check a token with `/me`. Errors name what to do.
pub fn check_token(client: &Client, token: &str) -> Result<Identity> {
    let resp = client.me(token)?;
    match resp.status {
        200 => Ok(Identity::from_me(&resp.body)),
        401 => bail!("Milestone rejected the token (401): it is unknown, revoked or expired"),
        426 => bail!("{}", push_error(&resp)),
        _ => bail!("Milestone could not check the token: {}", resp.error_message()),
    }
}

/// A device code to approve in the browser.
#[derive(Debug, Clone, Serialize)]
pub struct DeviceCode {
    #[serde(skip)]
    pub device_code: String,
    pub user_code: String,
    pub verification_uri: String,
    pub verification_uri_complete: String,
    pub interval: u64,
    pub expires_in: u64,
}

pub fn device_start(client: &Client, name: &str) -> Result<DeviceCode> {
    let resp = client.device_start(name)?;
    if !resp.ok() {
        if resp.status == 426 {
            bail!("{}", push_error(&resp));
        }
        bail!("Milestone could not start a device code: {}", resp.error_message());
    }
    let b = &resp.body;
    let s = |k: &str| b.get(k).and_then(Value::as_str).map(str::to_string);
    let (Some(device_code), Some(user_code)) = (s("device_code"), s("user_code")) else {
        bail!("Milestone's device code answer has no device_code or user_code");
    };
    let verification_uri = s("verification_uri").unwrap_or_else(|| format!("{}/connect", client.base()));
    let verification_uri_complete =
        s("verification_uri_complete").unwrap_or_else(|| format!("{verification_uri}?code={user_code}"));
    Ok(DeviceCode {
        device_code,
        user_code,
        verification_uri,
        verification_uri_complete,
        interval: b.get("interval").and_then(Value::as_u64).unwrap_or(5),
        expires_in: b.get("expires_in").and_then(Value::as_u64).unwrap_or(600),
    })
}

/// Poll until the code is approved (the token), denied or expired. Never reads the keyboard.
pub fn device_wait(client: &Client, code: &DeviceCode) -> Result<String> {
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(code.expires_in + 30);
    let mut interval = code.interval;
    let mut failures = 0;
    loop {
        std::thread::sleep(std::time::Duration::from_secs(interval));
        if std::time::Instant::now() > deadline {
            bail!("The code expired before it was approved; run `librarian usage connect` again");
        }
        let resp = match client.device_poll(&code.device_code) {
            Ok(r) => r,
            Err(e) => {
                failures += 1;
                if failures >= 5 {
                    return Err(e);
                }
                continue;
            }
        };
        failures = 0;
        if !resp.ok() {
            bail!("Milestone could not check the device code: {}", resp.error_message());
        }
        match resp.body.get("status").and_then(Value::as_str).unwrap_or_default() {
            "pending" => {}
            "slow_down" => interval += 5,
            "denied" => bail!("The connection was denied in Milestone"),
            "expired" => bail!("The code expired before it was approved; run `librarian usage connect` again"),
            "approved" => match resp.body.get("token").and_then(Value::as_str) {
                Some(t) if !t.trim().is_empty() => return Ok(t.trim().to_string()),
                _ => bail!("Milestone approved the code but sent no token"),
            },
            other => bail!("Unexpected device code status '{other}' from Milestone"),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, clap::ValueEnum)]
#[serde(rename_all = "lowercase")]
pub enum ShowBy {
    Day,
    Repo,
    Env,
    Model,
    Session,
}

#[derive(Debug, Clone, Default, Serialize)]
pub struct ShowRow {
    pub key: String,
    pub sessions: usize,
    pub requests: u64,
    #[serde(flatten)]
    pub tokens: Tokens,
    pub total: u64,
    /// Turns are per session hour, not per model: None with `--by model`.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub turns: Option<u64>,
    /// Seconds the agents were working, like turns not per model.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub active_seconds: Option<u64>,
}

#[derive(Debug, Clone, Serialize)]
pub struct ShowReport {
    pub since: DateTime<Utc>,
    pub by: ShowBy,
    pub rows: Vec<ShowRow>,
    pub total: ShowRow,
    /// Sessions left out by `[usage] exclude`.
    pub excluded_sessions: usize,
}

/// Local totals from transcripts, hours since `since` ago. No network, no token.
pub fn show(paths: &LibrarianPaths, config: &UsageConfig, since: Duration, by: ShowBy) -> ShowReport {
    let now = Utc::now();
    let cutoff = now - since;
    let hour_cutoff = hour_of(cutoff);
    let files = claude::list_files(&claude::projects_dir(paths));
    let (sessions, _) = collect(&files, &Select::Since { cutoff, state: None });
    let mut repos = RepoResolver::default();
    let mut rows: BTreeMap<String, (ShowRow, BTreeSet<String>)> = BTreeMap::new();
    let mut all: BTreeSet<String> = BTreeSet::new();
    let per_hour = (by != ShowBy::Model).then_some(0);
    let mut total = ShowRow { key: "total".into(), turns: per_hour, active_seconds: per_hour, ..Default::default() };
    let mut excluded = 0;
    for d in &sessions {
        let need_repo = by == ShowBy::Repo || !config.exclude.is_empty();
        let repo = if need_repo { repos.repo(d.cwd.as_deref()) } else { None };
        if is_excluded(repo.as_deref(), &config.exclude) {
            excluded += 1;
            continue;
        }
        let folder = d.cwd.as_deref().and_then(folder_of);
        let key_for = |hour: &DateTime<Utc>, model: Option<&str>| -> String {
            match by {
                ShowBy::Day => hour.with_timezone(&Local).format("%Y-%m-%d").to_string(),
                ShowBy::Repo => repo.clone().unwrap_or_else(|| format!("(no repo: {})", folder.as_deref().unwrap_or("?"))),
                ShowBy::Env => d.entrypoint.clone().unwrap_or_else(|| "(unknown)".into()),
                ShowBy::Model => model.unwrap_or("?").to_string(),
                ShowBy::Session => {
                    let short: String = d.id.chars().take(8).collect();
                    format!("{short} {}", folder.as_deref().unwrap_or(""))
                }
            }
        };
        for b in d.usage.iter().filter(|b| b.hour >= hour_cutoff) {
            let (row, ids) = rows.entry(key_for(&b.hour, Some(&b.model))).or_default();
            row.requests += b.requests;
            row.tokens.add(&b.tokens);
            ids.insert(d.id.clone());
            total.requests += b.requests;
            total.tokens.add(&b.tokens);
            all.insert(d.id.clone());
        }
        if by == ShowBy::Model {
            continue;
        }
        for a in d.activity.iter().filter(|a| a.hour >= hour_cutoff) {
            let (row, ids) = rows.entry(key_for(&a.hour, None)).or_default();
            *row.turns.get_or_insert(0) += a.turns;
            *row.active_seconds.get_or_insert(0) += a.active_seconds;
            ids.insert(d.id.clone());
            *total.turns.get_or_insert(0) += a.turns;
            *total.active_seconds.get_or_insert(0) += a.active_seconds;
            all.insert(d.id.clone());
        }
    }
    let mut rows: Vec<ShowRow> = rows
        .into_iter()
        .map(|(key, (mut row, ids))| {
            row.key = key;
            row.sessions = ids.len();
            row.total = row.tokens.total();
            if by != ShowBy::Model {
                row.turns.get_or_insert(0);
                row.active_seconds.get_or_insert(0);
            }
            row
        })
        .collect();
    if by != ShowBy::Day {
        rows.sort_by(|a, b| b.total.cmp(&a.total).then(a.key.cmp(&b.key)));
    }
    total.sessions = all.len();
    total.total = total.tokens.total();
    ShowReport { since: cutoff, by, rows, total, excluded_sessions: excluded }
}

/// Claude Code appends a few lines (title, last prompt) right after the Stop hook has started
/// the push: a file changed this soon after a push finished with it is not waiting.
const TRAILING_WRITES: i64 = 10;

/// Sessions whose transcripts changed in the last 7 days, more than an hour ago, and that are
/// not accepted: never pushed, their last push failed, or changed well after it.
pub fn backlog(paths: &LibrarianPaths, st: &UsageState) -> Vec<String> {
    let now = Utc::now();
    let files = claude::list_files(&claude::projects_dir(paths));
    latest_mtimes(&files)
        .into_iter()
        .filter(|(_, m)| *m >= now - Duration::days(PUSH_DAYS) && *m < now - Duration::hours(1))
        .filter(|(id, m)| match st.sessions.get(*id) {
            None => true,
            Some(s) => {
                s.error.is_some() || s.checked_at.is_none_or(|c| *m > c + Duration::minutes(TRAILING_WRITES))
            }
        })
        .map(|(id, _)| id.to_string())
        .collect()
}

/// `entrypoint` of the most recently changed main transcript.
pub fn latest_entrypoint(paths: &LibrarianPaths) -> Option<String> {
    let files = claude::list_files(&claude::projects_dir(paths));
    let latest = files.iter().filter(|f| !f.subagent && f.modified.is_some()).max_by_key(|f| f.modified)?;
    let text = std::fs::read_to_string(&latest.path).ok()?;
    text.lines().rev().filter(|l| l.contains("\"entrypoint\"")).find_map(|l| {
        serde_json::from_str::<Value>(l).ok()?.get("entrypoint")?.as_str().map(str::to_string)
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn remotes_normalize_to_owner_name() {
        for url in [
            "https://github.com/techguysServers/The-Librarian.git",
            "https://github.com/techguysServers/the-librarian",
            "https://user:tok@github.com/techguysServers/the-librarian.git/",
            "git@github.com:techguysServers/the-librarian.git",
            "ssh://git@github.com:22/techguysServers/the-librarian",
        ] {
            assert_eq!(normalize_remote(url).as_deref(), Some("techguysservers/the-librarian"), "{url}");
        }
        assert_eq!(normalize_remote("/srv/git/repo.git"), None);
        assert_eq!(normalize_remote("file:///srv/git/a/repo.git"), None);
        assert_eq!(normalize_remote("https://github.com/only"), None);
        assert_eq!(normalize_remote(""), None);
    }

    #[test]
    fn skills_are_counted_per_hour_and_builtins_left_out() {
        let at = |s: &str| DateTime::parse_from_rfc3339(s).unwrap().with_timezone(&Utc);
        let known = KnownNames { skills: ["ui".to_string()].into(), commands: ["plan".to_string()].into() };
        let u = |t: &str, name: &str, typed| SkillUse { at: at(t), name: name.into(), typed };
        let got = skill_buckets(
            &[
                u("2026-12-01T10:05:00Z", "engineering:ui", false),
                u("2026-12-01T10:40:00Z", "engineering:ui", true),
                u("2026-12-01T11:00:00Z", "engineering:ui", false),
                u("2026-12-01T10:00:00Z", "engineering:plan", true),
                u("2026-12-01T10:00:00Z", "clear", true),
                u("2026-12-01T10:00:00Z", "removed-since", false),
            ],
            &known,
        );
        let got: Vec<String> = got.iter().map(|b| format!("{} {} {} {}", iso(&b.hour), b.kind, b.name, b.uses)).collect();
        assert_eq!(
            got,
            [
                "2026-12-01T10:00:00Z skill engineering:ui 2",
                "2026-12-01T10:00:00Z skill removed-since 1",
                "2026-12-01T10:00:00Z command engineering:plan 1",
                "2026-12-01T11:00:00Z skill engineering:ui 1",
            ]
        );
    }

    #[test]
    fn globs_match_owner_and_name() {
        assert!(glob_match("eufekt/*", "eufekt/site"));
        assert!(glob_match("Someone/Side-Project", "someone/side-project"));
        assert!(!glob_match("eufekt/*", "other/eufekt"));
        assert!(glob_match("*/secret-?", "a/secret-1"));
        assert!(is_excluded(Some("eufekt/site"), &["eufekt/*".into()]));
        assert!(!is_excluded(None, &["*".into()]));
    }

    #[test]
    fn hours_and_folders() {
        let at = DateTime::parse_from_rfc3339("2026-12-09T21:40:03.123Z").unwrap().with_timezone(&Utc);
        assert_eq!(iso(&hour_of(at)), "2026-12-09T21:00:00Z");
        assert_eq!(iso(&at), "2026-12-09T21:40:03Z");
        assert_eq!(folder_of("/Users/x/the-librarian").as_deref(), Some("the-librarian"));
        assert_eq!(folder_of("C:\\code\\app\\").as_deref(), Some("app"));
    }
}
