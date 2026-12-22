//! The files usage reporting keeps in the data dir: the token (`usage-token`), the machine file
//! (`usage.json`: endpoint and name set by `connect`) and the push state (`usage-state.json`).
//! Also where the endpoint, the token and the host name come from.

use anyhow::{Context, Result, bail};
use chrono::{DateTime, Duration, Utc};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::env;
use std::fs;
use std::path::{Path, PathBuf};

use crate::config::UsageConfig;
use crate::paths::LibrarianPaths;

pub const TOKEN_ENV: &str = "LIBRARIAN_USAGE_TOKEN";
pub const ENDPOINT_ENV: &str = "LIBRARIAN_MILESTONE_URL";
pub const REMOTE_ENV: &str = "CLAUDE_CODE_REMOTE";
pub const DEFAULT_ENDPOINT: &str = "https://app.groupmilestones.com";

pub fn token_file(paths: &LibrarianPaths) -> PathBuf {
    paths.data_dir.join("usage-token")
}

pub fn machine_file(paths: &LibrarianPaths) -> PathBuf {
    paths.data_dir.join("usage.json")
}

pub fn state_file(paths: &LibrarianPaths) -> PathBuf {
    paths.data_dir.join("usage-state.json")
}

/// A usage token and where it was found.
#[derive(Debug, Clone)]
pub struct Token {
    pub value: String,
    /// None: the `LIBRARIAN_USAGE_TOKEN` env var. Some: the token file.
    pub file: Option<PathBuf>,
}

impl Token {
    /// `LIBRARIAN_USAGE_TOKEN` or the token file's path.
    pub fn origin(&self) -> String {
        match &self.file {
            None => TOKEN_ENV.to_string(),
            Some(f) => f.display().to_string(),
        }
    }
}

/// The env var when set (and not blank), else the token file. Reporting is on exactly when this
/// finds one.
pub fn find_token(paths: &LibrarianPaths) -> Option<Token> {
    if let Some(v) = env::var_os(TOKEN_ENV) {
        let v = v.to_string_lossy().trim().to_string();
        if !v.is_empty() {
            return Some(Token { value: v, file: None });
        }
    }
    let file = token_file(paths);
    let v = fs::read_to_string(&file).ok()?.trim().to_string();
    (!v.is_empty()).then_some(Token { value: v, file: Some(file) })
}

/// Write the token file, readable only by its owner on Unix.
pub fn save_token(paths: &LibrarianPaths, token: &str) -> Result<PathBuf> {
    let file = token_file(paths);
    write_private(&file, format!("{}\n", token.trim()).as_bytes())?;
    Ok(file)
}

/// Write `bytes` next to `file`, then rename over it. On Unix the file is created with mode 0600
/// (and set again, for a file that existed with wider permissions).
fn write_private(file: &Path, bytes: &[u8]) -> Result<()> {
    if let Some(dir) = file.parent() {
        fs::create_dir_all(dir).with_context(|| format!("Could not create {}", dir.display()))?;
    }
    let tmp = file.with_extension("librarian-tmp");
    let _ = fs::remove_file(&tmp);
    {
        let mut opts = fs::OpenOptions::new();
        opts.write(true).create_new(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            opts.mode(0o600);
        }
        let mut f = opts.open(&tmp).with_context(|| format!("Could not write {}", tmp.display()))?;
        std::io::Write::write_all(&mut f, bytes).with_context(|| format!("Could not write {}", tmp.display()))?;
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(&tmp, fs::Permissions::from_mode(0o600))
            .with_context(|| format!("Could not set permissions on {}", tmp.display()))?;
    }
    fs::rename(&tmp, file).with_context(|| format!("Could not write {}", file.display()))?;
    Ok(())
}

/// Write `text` atomically (temp file, then rename).
pub fn write_atomic(file: &Path, text: &str) -> Result<()> {
    if let Some(dir) = file.parent() {
        fs::create_dir_all(dir).with_context(|| format!("Could not create {}", dir.display()))?;
    }
    let tmp = file.with_extension(format!("librarian-tmp-{}", std::process::id()));
    fs::write(&tmp, text).with_context(|| format!("Could not write {}", tmp.display()))?;
    fs::rename(&tmp, file).with_context(|| format!("Could not write {}", file.display()))?;
    Ok(())
}

/// Delete a file; false when it was not there.
pub fn delete(file: &Path) -> Result<bool> {
    match fs::remove_file(file) {
        Ok(()) => Ok(true),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(false),
        Err(e) => Err(e).with_context(|| format!("Could not delete {}", file.display())),
    }
}

/// `usage.json`: what `connect --endpoint` and `--name` saved on this machine.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct Machine {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub endpoint: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
}

impl Machine {
    /// The machine file, or an empty one when it is missing or unreadable.
    pub fn load(paths: &LibrarianPaths) -> Self {
        fs::read_to_string(machine_file(paths))
            .ok()
            .and_then(|raw| serde_json::from_str(&raw).ok())
            .unwrap_or_default()
    }

    pub fn save(&self, paths: &LibrarianPaths) -> Result<()> {
        let mut text = serde_json::to_string_pretty(self)?;
        text.push('\n');
        write_atomic(&machine_file(paths), &text)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "kebab-case")]
pub enum EndpointSource {
    /// `LIBRARIAN_MILESTONE_URL`
    Env,
    /// `usage.json`, from `connect --endpoint`
    MachineFile,
    /// `[usage] endpoint` in librarian.toml
    Config,
    BuiltIn,
}

impl EndpointSource {
    pub fn describe(self) -> &'static str {
        match self {
            EndpointSource::Env => ENDPOINT_ENV,
            EndpointSource::MachineFile => "usage.json (connect --endpoint)",
            EndpointSource::Config => "[usage] endpoint in librarian.toml",
            EndpointSource::BuiltIn => "built in",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Endpoint {
    pub url: String,
    pub source: EndpointSource,
}

/// First match wins: env var, machine file, librarian.toml, built in.
pub fn resolve_endpoint(machine: &Machine, config: &UsageConfig) -> Endpoint {
    let clean = |s: &str| s.trim().trim_end_matches('/').to_string();
    let env = env::var(ENDPOINT_ENV).ok().filter(|v| !v.trim().is_empty());
    let (url, source) = if let Some(v) = env {
        (clean(&v), EndpointSource::Env)
    } else if let Some(v) = machine.endpoint.as_deref().filter(|v| !v.trim().is_empty()) {
        (clean(v), EndpointSource::MachineFile)
    } else if let Some(v) = config.endpoint.as_deref().filter(|v| !v.trim().is_empty()) {
        (clean(v), EndpointSource::Config)
    } else {
        (DEFAULT_ENDPOINT.to_string(), EndpointSource::BuiltIn)
    };
    Endpoint { url, source }
}

/// An endpoint given on the command line: an http(s) URL, without the trailing slash.
pub fn validate_endpoint(raw: &str) -> Result<String> {
    let s = raw.trim().trim_end_matches('/');
    if !(s.starts_with("https://") || s.starts_with("http://")) || s.len() <= "https://".len() {
        bail!("invalid endpoint '{raw}': expected an http:// or https:// URL");
    }
    Ok(s.to_string())
}

/// Claude Code cloud sets `CLAUDE_CODE_REMOTE=true`.
pub fn is_remote() -> bool {
    env::var(REMOTE_ENV).is_ok_and(|v| v.trim().eq_ignore_ascii_case("true") || v.trim() == "1")
}

/// How a Claude Code cloud environment gets its token, for hints. The container is thrown away
/// after each session, so the token can only live in the environment's variables, which only the
/// user can edit. Agents tend to improvise (secrets, dummy values); this says exactly what to do.
pub fn cloud_token_hint(endpoint: &str) -> String {
    format!(
        "tell the user to get a key in Milestone ({endpoint}: their team's Settings, Connected machines, Connect a cloud environment) and add it as {TOKEN_ENV} in this environment's settings (the cloud environment menu in the title bar, Edit, Environment variables); it applies from the next session. Never ask for the key in chat, and never put it in a secret, script or variable yourself"
    )
}

/// `--name` saved by `connect`, else `cloud` in Claude Code cloud, else the hostname.
pub fn host_name(machine: &Machine) -> String {
    let name = match machine.name.as_deref().map(str::trim).filter(|n| !n.is_empty()) {
        Some(n) => n.to_string(),
        None if is_remote() => "cloud".to_string(),
        None => system_host_name(),
    };
    name.chars().take(100).collect()
}

fn system_host_name() -> String {
    let raw = env::var("COMPUTERNAME")
        .ok()
        .filter(|_| cfg!(windows))
        .or_else(|| {
            std::process::Command::new("hostname")
                .output()
                .ok()
                .filter(|o| o.status.success())
                .map(|o| String::from_utf8_lossy(&o.stdout).trim().to_string())
        })
        .or_else(|| env::var("HOSTNAME").ok())
        .unwrap_or_default();
    // `nichitas-mbp.local` -> `nichitas-mbp`: the first label is the name people know.
    let first = raw.trim().split('.').next().unwrap_or_default().trim().to_string();
    if first.is_empty() { "unknown".to_string() } else { first }
}

/// What this librarian sends. Raised when a push gains or corrects something Milestone should also
/// get for sessions it already accepted: 1 added the skills used, 2 the active time, 3 took
/// waits out of it, 4 sends the sessions 3 left out because their figures had not changed.
pub const FORMAT: u32 = 4;

/// `usage-state.json`: what was pushed and accepted, per session.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct UsageState {
    /// The [`FORMAT`] of the last full push that went through.
    #[serde(default)]
    pub format: u32,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_scan: Option<DateTime<Utc>>,
    /// Last push Milestone accepted.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_push: Option<DateTime<Utc>>,
    /// `unmatched_repos` of the last accepted push.
    #[serde(default)]
    pub unmatched_repos: Vec<String>,
    /// The last push error, until a push is accepted.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_error: Option<String>,
    /// Milestone's message when it last answered 426 (librarian too old), until a push is accepted.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub version_error: Option<String>,
    #[serde(default)]
    pub sessions: BTreeMap<String, SessionState>,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct SessionState {
    /// Hash of the last payload Milestone accepted.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub hash: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub accepted_at: Option<DateTime<Utc>>,
    /// When a push last finished with this session: accepted, unchanged or excluded. Transcript
    /// files modified after this make it a candidate again.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub checked_at: Option<DateTime<Utc>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
    /// The repo of the last accepted payload, used when the session's folder is gone.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub repo: Option<String>,
}

/// Sessions not checked for this long are dropped from the state file.
const KEEP_DAYS: i64 = 90;

impl UsageState {
    /// The state file, or an empty state when it is missing or unreadable (everything is then
    /// pushed again, which Milestone treats as a no-op).
    pub fn load(paths: &LibrarianPaths) -> Self {
        fs::read_to_string(state_file(paths))
            .ok()
            .and_then(|raw| serde_json::from_str(&raw).ok())
            .unwrap_or_default()
    }

    pub fn save(&self, paths: &LibrarianPaths) -> Result<()> {
        let mut state = self.clone();
        let cutoff = Utc::now() - Duration::days(KEEP_DAYS);
        state.sessions.retain(|_, s| s.checked_at.or(s.accepted_at).is_none_or(|t| t >= cutoff));
        let mut text = serde_json::to_string_pretty(&state)?;
        text.push('\n');
        write_atomic(&state_file(paths), &text)
    }

    /// The most recent error recorded for a session, or the last push error.
    pub fn latest_error(&self) -> Option<&str> {
        self.last_error.as_deref().or_else(|| self.sessions.values().find_map(|s| s.error.as_deref()))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use tempfile::tempdir;

    #[test]
    fn token_file_round_trip_and_mode() {
        let home = tempdir().unwrap();
        let paths = LibrarianPaths::with_home(home.path());
        let file = save_token(&paths, "  mlst_abc \n").unwrap();
        assert_eq!(fs::read_to_string(&file).unwrap(), "mlst_abc\n");
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            assert_eq!(fs::metadata(&file).unwrap().permissions().mode() & 0o777, 0o600);
        }
        assert!(delete(&file).unwrap());
        assert!(!delete(&file).unwrap());
    }

    #[test]
    fn endpoint_precedence_without_env() {
        // The env var is covered end to end (tests/cli.rs), where it can be set per process.
        let mut machine = Machine::default();
        let mut config = UsageConfig::default();
        if env::var_os(ENDPOINT_ENV).is_some() {
            return;
        }
        assert_eq!(resolve_endpoint(&machine, &config).source, EndpointSource::BuiltIn);
        assert_eq!(resolve_endpoint(&machine, &config).url, DEFAULT_ENDPOINT);
        config.endpoint = Some("https://staging.example/".into());
        assert_eq!(resolve_endpoint(&machine, &config), Endpoint { url: "https://staging.example".into(), source: EndpointSource::Config });
        machine.endpoint = Some("http://localhost:3000".into());
        assert_eq!(resolve_endpoint(&machine, &config), Endpoint { url: "http://localhost:3000".into(), source: EndpointSource::MachineFile });
    }

    #[test]
    fn validate_endpoint_wants_a_url() {
        assert_eq!(validate_endpoint("https://x.example/").unwrap(), "https://x.example");
        assert!(validate_endpoint("x.example").is_err());
        assert!(validate_endpoint("https://").is_err());
    }

    #[test]
    fn named_machine_wins() {
        let m = Machine { endpoint: None, name: Some(" laptop ".into()) };
        assert_eq!(host_name(&m), "laptop");
        assert!(!host_name(&Machine::default()).is_empty());
    }
}
