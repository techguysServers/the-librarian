//! `librarian claude-settings`: add what librarian needs to Claude Code's user settings
//! (`~/.claude/settings.json`), only ever adding entries.
//!
//! Why: under Claude Code's Bash sandbox most librarian commands fail. `diff` and
//! `status --remote` write their git cache to the data dir, and `sync`, `update`, `save` write
//! into `~/.claude/skills` and the like, which Claude Code always write-protects. So librarian
//! runs outside the sandbox (`sandbox.excludedCommands`), the data dir is writable for whatever
//! still runs inside it, and permission rules stop the prompt on every call. The librarian skill
//! also has agents edit files under the config folder (`personal/`) with Claude Code's file
//! tools, which `permissions.blockWritesOutsideWorkingDirectories` refuses outside the session's
//! working folders, so the config folder goes in `permissions.additionalDirectories`.
//!
//! Permission rule syntax, from https://code.claude.com/docs/en/permissions (read 2026-11):
//! * "A `*` in a Bash rule matches any text, including spaces" and "A `*` can go anywhere in the
//!   rule: at the start, in the middle, or at the end." So `Bash(librarian sync *--force*)`
//!   matches `--force` wherever it sits after `sync`.
//! * "Put the `*` after the subcommand": Claude Code warns at startup about a rule like
//!   `Bash(git * main)`. So there is one `--force` rule per command instead of
//!   `Bash(librarian * --force*)`.
//! * "A `*` at the end, with a space before it, also matches the bare command", so
//!   `Bash(librarian status *)` covers `librarian status` too.
//! * "Rules are evaluated in order: deny, then ask, then allow", and "a matching ask rule prompts
//!   even when a more specific allow rule also matches": the `--force` and `--apply` ask rules
//!   win over the allow rules for the same command.
//! * Deny and ask rules apply to any part of a compound command; an allow rule needs every part
//!   to match. `sandbox.excludedCommands` uses the same syntax, and a call with a pipe into
//!   another command, a redirect, `cd` or `$(...)` stays sandboxed
//!   (https://code.claude.com/docs/en/sandboxing).

use anyhow::{Context, Result, bail};
use serde::Serialize;
use serde_json::{Map, Value};
use std::fs;
use std::path::{Path, PathBuf};

use crate::config::{Config, Target};
use crate::paths::LibrarianPaths;

/// The SessionStart hook. Any existing hook whose command contains this counts as present
/// (`librarian status --warn --remote` included).
pub const HOOK_COMMAND: &str = "librarian status --warn";
/// The Stop hook of usage reporting, wanted only when a usage token is found. Any Stop hook whose
/// command contains this counts as present.
pub const USAGE_HOOK_COMMAND: &str = "librarian usage hook";
/// What the Stop hook runs. `|| true`: a Stop hook that exits 2 makes Claude Code keep going
/// instead of stopping, and a `librarian` older than `usage` (or broken) exits 2 on any unknown
/// subcommand. In cmd.exe or PowerShell `true` is unknown, which still gives a non-blocking 1.
pub const USAGE_HOOK_LINE: &str = "librarian usage hook || true";
pub const EXCLUDED_COMMAND: &str = "librarian *";

/// Commands that only read, plus the everyday ones that write only librarian's own folders and
/// the CLI folders it manages (they refuse to overwrite edits without `--force`), and
/// `self-update`, which replaces the librarian binary with the latest release so an agent can
/// act on the update notice without a prompt.
const ALLOW_COMMANDS: &[&str] = &[
    "status", "diff", "doctor", "explain", "stats", "rules", "claude-settings", "sync", "update",
    "new", "adopt", "save", "pull", "self-update", "papercut", "report",
    "background",
];

/// Commands that change which sources are installed, or set up a machine: always ask.
const ASK_COMMANDS: &[&str] = &["add", "remove", "init"];

/// Allowed commands that take `--force` (overwrite edited or unmanaged copies). `add`, `remove`
/// and `init` take it too, but they are asked for whatever the flags.
const FORCE_COMMANDS: &[&str] = &["sync", "update", "adopt"];

/// Where Claude Code's user settings live.
pub fn settings_file(paths: &LibrarianPaths) -> PathBuf {
    paths.claude_settings_file()
}

pub fn backup_file(settings: &Path) -> PathBuf {
    let mut name = settings.file_name().unwrap_or_default().to_os_string();
    name.push(".librarian-bak");
    settings.with_file_name(name)
}

/// One setting librarian wants: the JSON key path it goes under and its value.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Entry {
    pub key: &'static str,
    pub value: String,
}

#[derive(Debug, Clone, Serialize)]
pub struct Report {
    pub settings_file: PathBuf,
    /// `--apply` was given.
    pub applied: bool,
    /// The file was (or, without `--apply`, would be) written.
    pub changed: bool,
    /// The file did not exist.
    pub created: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub backup: Option<PathBuf>,
    pub added: Vec<Entry>,
    pub present: Vec<Entry>,
    /// Whether the usage-reporting Stop hook is wanted, and why.
    pub usage_hook: UsageHook,
}

/// Whether `claude-settings` wants the usage Stop hook: exactly when a usage token is found.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct UsageHook {
    pub wanted: bool,
    pub reason: String,
}

impl UsageHook {
    /// The line `claude-settings` always prints about it.
    pub fn line(&self) -> String {
        let wanted = if self.wanted { "wanted" } else { "not wanted" };
        format!("Stop hook (usage reporting): {wanted}, {}", self.reason)
    }
}

pub fn usage_hook_status(paths: &LibrarianPaths, forced: bool) -> UsageHook {
    use crate::usage::state;
    match state::find_token(paths) {
        Some(t) => UsageHook { wanted: true, reason: format!("a usage token is set ({})", t.origin()) },
        None if forced => UsageHook { wanted: true, reason: "--usage-hook (it does nothing until a usage token is set)".into() },
        None if state::is_remote() => UsageHook { wanted: false, reason: format!("no usage token ({} in the environment's settings)", state::TOKEN_ENV) },
        None => UsageHook { wanted: false, reason: "no usage token (librarian usage connect)".into() },
    }
}

/// Every entry, in the order they are added. `usage_hook`: a usage token is found, so the Stop
/// hook of usage reporting is wanted too.
pub fn wanted(data_dir: &str, config_dir: &str, usage_hook: bool) -> Vec<Entry> {
    let mut out = vec![Entry { key: "hooks.SessionStart", value: HOOK_COMMAND.into() }];
    if usage_hook {
        out.push(Entry { key: "hooks.Stop", value: USAGE_HOOK_LINE.into() });
    }
    out.extend([
        Entry { key: "sandbox.excludedCommands", value: EXCLUDED_COMMAND.into() },
        Entry { key: "sandbox.filesystem.allowWrite", value: data_dir.into() },
        Entry { key: "permissions.additionalDirectories", value: config_dir.into() },
    ]);
    for cmd in ALLOW_COMMANDS {
        out.push(Entry { key: "permissions.allow", value: format!("Bash(librarian {cmd} *)") });
    }
    for cmd in ASK_COMMANDS {
        out.push(Entry { key: "permissions.ask", value: format!("Bash(librarian {cmd} *)") });
    }
    out.push(Entry { key: "permissions.ask", value: "Bash(librarian claude-settings *--apply*)".into() });
    out.push(Entry { key: "permissions.ask", value: "Bash(librarian background off *)".into() });
    for cmd in FORCE_COMMANDS {
        out.push(Entry { key: "permissions.ask", value: format!("Bash(librarian {cmd} *--force*)") });
    }
    out
}

/// The data dir as an absolute path (it may not exist yet, so no canonicalize).
pub fn data_dir_string(paths: &LibrarianPaths) -> String {
    absolute_string(&paths.data_dir)
}

/// The config dir as an absolute path.
pub fn config_dir_string(paths: &LibrarianPaths) -> String {
    absolute_string(&paths.config_dir)
}

fn absolute_string(dir: &Path) -> String {
    std::path::absolute(dir).unwrap_or_else(|_| dir.to_path_buf()).to_string_lossy().into_owned()
}

/// Add every missing entry to `root`. Returns (added, already present). Existing entries are
/// never changed or removed. A key with an unexpected type is an error; `root` may then be
/// partly changed, so the caller must discard it.
pub fn merge(root: &mut Value, data_dir: &str, config_dir: &str, usage_hook: bool) -> Result<(Vec<Entry>, Vec<Entry>)> {
    let (mut added, mut present) = (Vec::new(), Vec::new());
    for entry in wanted(data_dir, config_dir, usage_hook) {
        let is_new = if entry.key == "hooks.SessionStart" {
            // `librarian cloud session` runs `status --warn` itself, after it has synced: a second
            // hook would run before the config is cloned and report it missing.
            !has_hook(root, "SessionStart", crate::cloud::SESSION_MARKER)
                && add_hook(root, "SessionStart", HOOK_COMMAND, HOOK_COMMAND)?
        } else if entry.key == "hooks.Stop" {
            add_hook(root, "Stop", USAGE_HOOK_COMMAND, USAGE_HOOK_LINE)?
        } else {
            let path: Vec<&str> = entry.key.split('.').collect();
            let list = array_at(root, &path)?;
            let value = Value::String(entry.value.clone());
            let missing = !list.contains(&value);
            if missing {
                list.push(value);
            }
            missing
        };
        if is_new { added.push(entry) } else { present.push(entry) }
    }
    Ok((added, present))
}

/// Add a command hook for `event` unless one whose command contains `command` is there.
/// Add a command hook running `command` unless a hook of `event` already has `present` in its
/// command.
fn add_hook(root: &mut Value, event: &str, present: &str, command: &str) -> Result<bool> {
    let list = array_at(root, &["hooks", event])?;
    let has = list.iter().any(|group| {
        group["hooks"].as_array().is_some_and(|hooks| {
            hooks.iter().any(|h| h["command"].as_str().is_some_and(|c| c.contains(present)))
        })
    });
    if !has {
        let mut hook = Map::new();
        hook.insert("type".into(), "command".into());
        hook.insert("command".into(), command.into());
        let mut group = Map::new();
        group.insert("hooks".into(), Value::Array(vec![Value::Object(hook)]));
        list.push(Value::Object(group));
    }
    Ok(!has)
}

/// A hook of `event` has `present` in its command.
fn has_hook(root: &Value, event: &str, present: &str) -> bool {
    root["hooks"][event].as_array().is_some_and(|groups| {
        groups.iter().any(|g| {
            g["hooks"].as_array().is_some_and(|hs| hs.iter().any(|h| h["command"].as_str().is_some_and(|c| c.contains(present))))
        })
    })
}

/// The array at `path`, creating missing objects and the array itself.
fn array_at<'a>(root: &'a mut Value, path: &[&str]) -> Result<&'a mut Vec<Value>> {
    let (last, parents) = path.split_last().expect("non-empty key path");
    let mut node = root;
    for (i, key) in parents.iter().enumerate() {
        let obj = node
            .as_object_mut()
            .with_context(|| format!("`{}` is not a JSON object", path[..i].join(".")))?;
        node = obj.entry(*key).or_insert_with(|| Value::Object(Map::new()));
    }
    let obj = node
        .as_object_mut()
        .with_context(|| format!("`{}` is not a JSON object", parents.join(".")))?;
    obj.entry(*last)
        .or_insert_with(|| Value::Array(Vec::new()))
        .as_array_mut()
        .with_context(|| format!("`{}` is not a JSON array", path.join(".")))
}

/// Read the settings file: `{}` when missing or empty, an error when it is not a JSON object.
fn read_settings(file: &Path) -> Result<Option<Value>> {
    let raw = match fs::read_to_string(file) {
        Ok(raw) => raw,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(e) => return Err(e).with_context(|| format!("Could not read {}", file.display())),
    };
    if raw.trim().is_empty() {
        return Ok(Some(Value::Object(Map::new())));
    }
    let value: Value = serde_json::from_str(&raw).with_context(|| {
        format!("{} is not valid JSON; fix it first (nothing was written)", file.display())
    })?;
    if !value.is_object() {
        bail!("{} is not a JSON object; fix it first (nothing was written)", file.display());
    }
    Ok(Some(value))
}

/// Back the file up (when it existed), then write `root` next to it and rename: a crash never
/// leaves a half-written settings file. A symlinked settings.json (dotfiles) is written
/// through, keeping the link. Returns the backup.
fn write_settings(file: &Path, root: &Value, created: bool) -> Result<Option<PathBuf>> {
    if let Some(dir) = file.parent() {
        fs::create_dir_all(dir).with_context(|| format!("Could not create {}", dir.display()))?;
    }
    let mut backup = None;
    if !created {
        let bak = backup_file(file);
        fs::copy(file, &bak).with_context(|| format!("Could not back up {} to {}", file.display(), bak.display()))?;
        backup = Some(bak);
    }
    let mut text = serde_json::to_string_pretty(root)?;
    text.push('\n');
    let real = if file.is_symlink() { crate::paths::canonicalize(file)? } else { file.to_path_buf() };
    let tmp = backup_file(&real).with_extension("librarian-tmp");
    fs::write(&tmp, text).with_context(|| format!("Could not write {}", tmp.display()))?;
    if let Ok(meta) = fs::metadata(&real) {
        let _ = fs::set_permissions(&tmp, meta.permissions());
    }
    fs::rename(&tmp, &real).with_context(|| format!("Could not write {}", real.display()))?;
    Ok(backup)
}

/// Work out what is missing and, with `apply`, write it. Without `apply` nothing is written.
/// `usage_hook`: want the usage Stop hook even without a token (`--usage-hook`).
pub fn run(paths: &LibrarianPaths, apply: bool, usage_hook: bool) -> Result<Report> {
    let file = settings_file(paths);
    let existing = read_settings(&file)?;
    let created = existing.is_none();
    let mut root = existing.unwrap_or_else(|| Value::Object(Map::new()));
    let usage_hook = usage_hook_status(paths, usage_hook);
    let (added, present) = merge(&mut root, &data_dir_string(paths), &config_dir_string(paths), usage_hook.wanted)
        .with_context(|| format!("Cannot add librarian's settings to {} (nothing was written)", file.display()))?;
    let changed = !added.is_empty();
    let mut backup = None;
    if apply && changed {
        backup = write_settings(&file, &root, created)?;
    }
    if apply {
        // On Linux an allowWrite path that does not exist yet has no effect.
        fs::create_dir_all(&paths.data_dir)
            .with_context(|| format!("Could not create {}", paths.data_dir.display()))?;
    }
    Ok(Report { settings_file: file, applied: apply, changed, created, backup, added, present, usage_hook })
}

/// What `usage connect` and `usage disconnect` did to the settings file.
#[derive(Debug, Clone, Serialize)]
pub struct HookEdit {
    pub settings_file: PathBuf,
    pub changed: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub backup: Option<PathBuf>,
}

/// Add the usage Stop hook (same backup and atomic write as `--apply`). Nothing else changes.
pub fn add_usage_hook(paths: &LibrarianPaths) -> Result<HookEdit> {
    let file = settings_file(paths);
    let existing = read_settings(&file)?;
    let created = existing.is_none();
    let mut root = existing.unwrap_or_else(|| Value::Object(Map::new()));
    let changed = add_hook(&mut root, "Stop", USAGE_HOOK_COMMAND, USAGE_HOOK_LINE)
        .with_context(|| format!("Cannot add the Stop hook to {} (nothing was written)", file.display()))?;
    let backup = if changed { write_settings(&file, &root, created)? } else { None };
    Ok(HookEdit { settings_file: file, changed, backup })
}

/// Put back the hooks librarian works from, the SessionStart one and, with a usage token, the Stop
/// one (same backup and atomic write as `--apply`). Permissions and sandbox entries are left as
/// they are. Used by background runs.
pub fn restore_hooks(paths: &LibrarianPaths) -> Result<HookEdit> {
    let file = settings_file(paths);
    let existing = read_settings(&file)?;
    let created = existing.is_none();
    let mut root = existing.unwrap_or_else(|| Value::Object(Map::new()));
    let context = || format!("Cannot add librarian's hooks to {} (nothing was written)", file.display());
    let start = !has_hook(&root, "SessionStart", crate::cloud::SESSION_MARKER)
        && add_hook(&mut root, "SessionStart", HOOK_COMMAND, HOOK_COMMAND).with_context(context)?;
    let stop = usage_hook_status(paths, false).wanted
        && add_hook(&mut root, "Stop", USAGE_HOOK_COMMAND, USAGE_HOOK_LINE).with_context(context)?;
    let changed = start || stop;
    let backup = if changed { write_settings(&file, &root, created)? } else { None };
    Ok(HookEdit { settings_file: file, changed, backup })
}

/// Make `command` (a `librarian cloud session …` line) the first SessionStart hook, with a
/// timeout, replacing any other `librarian cloud session` hook and the shell-script
/// `librarian-bootstrap` hook it supersedes. Same backup and atomic write as `--apply`; no write
/// when nothing changes.
pub fn set_session_hook(paths: &LibrarianPaths, command: &str, timeout_secs: u64) -> Result<HookEdit> {
    let file = settings_file(paths);
    let existing = read_settings(&file)?;
    let created = existing.is_none();
    let mut root = existing.unwrap_or_else(|| Value::Object(Map::new()));
    let before = root.clone();
    let first_is_it = root["hooks"]["SessionStart"][0]["hooks"]
        .as_array()
        .is_some_and(|hs| hs.len() == 1 && hs[0]["command"] == command && hs[0]["timeout"] == timeout_secs);
    if !first_is_it {
        remove_hook(&mut root, "SessionStart", crate::cloud::SESSION_MARKER);
        remove_exact_hook(&mut root, "SessionStart", crate::cloud::LEGACY_BOOTSTRAP);
        let list = array_at(&mut root, &["hooks", "SessionStart"])
            .with_context(|| format!("Cannot add the SessionStart hook to {} (nothing was written)", file.display()))?;
        let mut hook = Map::new();
        hook.insert("type".into(), "command".into());
        hook.insert("command".into(), command.into());
        hook.insert("timeout".into(), timeout_secs.into());
        let mut group = Map::new();
        group.insert("hooks".into(), Value::Array(vec![Value::Object(hook)]));
        list.insert(0, Value::Object(group));
    }
    let changed = root != before;
    let backup = if changed { write_settings(&file, &root, created)? } else { None };
    Ok(HookEdit { settings_file: file, changed, backup })
}

/// Remove hooks of `event` whose command is exactly `command` (then empty groups).
fn remove_exact_hook(root: &mut Value, event: &str, command: &str) {
    let Some(list) = root.get_mut("hooks").and_then(|h| h.get_mut(event)).and_then(Value::as_array_mut) else { return };
    list.retain_mut(|group| {
        let Some(inner) = group.get_mut("hooks").and_then(Value::as_array_mut) else { return true };
        let before = inner.len();
        inner.retain(|h| h["command"].as_str().map(str::trim) != Some(command));
        inner.len() == before || !inner.is_empty()
    });
}

/// Remove exactly the usage Stop hook: each hook whose command contains `librarian usage hook`,
/// then a group (and the `Stop` list) it leaves empty. Nothing else changes; no write when it is
/// not there.
pub fn remove_usage_hook(paths: &LibrarianPaths) -> Result<HookEdit> {
    let file = settings_file(paths);
    let Some(mut root) = read_settings(&file)? else {
        return Ok(HookEdit { settings_file: file, changed: false, backup: None });
    };
    let changed = remove_hook(&mut root, "Stop", USAGE_HOOK_COMMAND);
    let backup = if changed { write_settings(&file, &root, false)? } else { None };
    Ok(HookEdit { settings_file: file, changed, backup })
}

fn remove_hook(root: &mut Value, event: &str, command: &str) -> bool {
    let Some(hooks) = root.get_mut("hooks").and_then(Value::as_object_mut) else { return false };
    let Some(list) = hooks.get_mut(event).and_then(Value::as_array_mut) else { return false };
    let mut changed = false;
    list.retain_mut(|group| {
        let Some(inner) = group.get_mut("hooks").and_then(Value::as_array_mut) else { return true };
        let before = inner.len();
        inner.retain(|h| !h["command"].as_str().is_some_and(|c| c.contains(command)));
        if inner.len() == before {
            return true;
        }
        changed = true;
        !inner.is_empty()
    });
    if changed && list.is_empty() {
        hooks.remove(event);
    }
    changed
}

/// For the `usage.hook` check: a Stop hook runs `librarian usage hook`. False when the file is
/// missing or unreadable.
pub fn has_usage_hook(paths: &LibrarianPaths) -> bool {
    let Ok(Some(settings)) = read_settings(&settings_file(paths)) else { return false };
    settings["hooks"]["Stop"].as_array().is_some_and(|groups| {
        groups.iter().any(|g| {
            g["hooks"].as_array().is_some_and(|hs| {
                hs.iter().any(|h| h["command"].as_str().is_some_and(|c| c.contains(USAGE_HOOK_COMMAND)))
            })
        })
    })
}

/// True when an `excludedCommands` pattern takes every librarian command out of the sandbox:
/// `librarian`, `librarian *`, `librarian:*`, `librarian*` or `*`.
pub fn excludes_librarian(pattern: &str) -> bool {
    let p = pattern.trim();
    if p == "*" {
        return true;
    }
    let base = p
        .strip_suffix(":*")
        .or_else(|| p.strip_suffix(" *"))
        .or_else(|| p.strip_suffix('*'))
        .unwrap_or(p);
    base.trim_end() == "librarian"
}

/// For `doctor`: Claude Code's sandbox is on in the user settings and no `excludedCommands`
/// entry covers librarian. False when the file is missing or unreadable.
pub fn sandbox_blocks_librarian(paths: &LibrarianPaths) -> bool {
    let Ok(Some(settings)) = read_settings(&settings_file(paths)) else { return false };
    sandbox_blocks(&settings)
}

fn sandbox_blocks(settings: &Value) -> bool {
    let sandbox = &settings["sandbox"];
    if sandbox["enabled"] != Value::Bool(true) {
        return false;
    }
    !sandbox["excludedCommands"]
        .as_array()
        .is_some_and(|list| list.iter().filter_map(Value::as_str).any(excludes_librarian))
}

/// For `doctor`: Claude Code's file tools refuse writes outside the working folders
/// (`permissions.blockWritesOutsideWorkingDirectories: true`) and no
/// `permissions.additionalDirectories` entry covers the config folder, so an agent cannot edit a
/// personal skill. False when the file is missing or unreadable.
pub fn file_tools_block_config(paths: &LibrarianPaths) -> bool {
    let Ok(Some(settings)) = read_settings(&settings_file(paths)) else { return false };
    file_tools_block(paths, &settings)
}

fn file_tools_block(paths: &LibrarianPaths, settings: &Value) -> bool {
    let permissions = &settings["permissions"];
    if permissions["blockWritesOutsideWorkingDirectories"] != Value::Bool(true) {
        return false;
    }
    let config = std::path::absolute(&paths.config_dir).unwrap_or_else(|_| paths.config_dir.clone());
    !permissions["additionalDirectories"].as_array().is_some_and(|list| {
        list.iter().filter_map(Value::as_str).any(|dir| {
            let dir = dir.trim_end_matches(['/', '\\']);
            let dir = if dir == "~" {
                paths.home_dir.clone()
            } else if dir.starts_with("~/") || dir.starts_with("~\\") || Path::new(dir).is_absolute() {
                paths.resolve_user_path(dir)
            } else {
                // Relative entries depend on the session's folder: they never reliably cover it.
                return false;
            };
            config.starts_with(dir)
        })
    })
}

/// Why `sync`, `update` and `save` point at `claude-settings --apply`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "kebab-case")]
pub enum Gap {
    /// The Bash sandbox is on and does not exclude librarian (doctor's `claude.sandbox`).
    Sandbox,
    /// File tools may not write the config folder (doctor's `claude.file-tools`).
    FileTools,
    /// None of the `wanted` entries is there (or there is no settings file): `--apply` never ran.
    NotSetUp,
}

/// The warning `sync`, `update` and `save` print as one line, and carry in their JSON.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Nudge {
    pub reasons: Vec<Gap>,
    pub message: String,
}

/// Folders a sync creates under `~/.claude` whether or not Claude Code is installed.
const LIBRARIAN_CLAUDE_DIRS: &[&str] = &["skills", "commands", "rules"];

/// For `sync`, `update` and `save`: whether to point at `claude-settings --apply`. Only when
/// Claude Code is a target and in use. Never writes. None when the settings file is unreadable
/// or invalid (`doctor` and `claude-settings` report that), and when nothing blocks librarian and
/// at least one entry is there: someone who applied once and then removed an entry on purpose is
/// not nagged.
pub fn nudge(paths: &LibrarianPaths, config: &Config) -> Option<Nudge> {
    if !targets_claude(config) || !claude_code_in_use(paths) {
        return None;
    }
    let mut settings = read_settings(&settings_file(paths)).ok()?.unwrap_or_else(|| Value::Object(Map::new()));
    let mut reasons = Vec::new();
    if sandbox_blocks(&settings) {
        reasons.push(Gap::Sandbox);
    }
    if file_tools_block(paths, &settings) {
        reasons.push(Gap::FileTools);
    }
    // `merge` only changes this in-memory copy.
    let (_, present) = merge(&mut settings, &data_dir_string(paths), &config_dir_string(paths), false).ok()?;
    if present.is_empty() {
        reasons.push(Gap::NotSetUp);
    }
    if reasons.is_empty() {
        return None;
    }
    let message = nudge_message(&reasons);
    Some(Nudge { reasons, message })
}

/// `claude` is in `[defaults] targets` or in a source's `targets`.
pub fn targets_claude(config: &Config) -> bool {
    config.defaults.targets.contains(&Target::Claude)
        || config.sources.iter().any(|s| s.targets.as_ref().is_some_and(|t| t.contains(&Target::Claude)))
}

/// Claude Code has run here: `~/.claude` holds something besides the folders a sync creates
/// (and dotfiles such as `.DS_Store`).
pub fn claude_code_in_use(paths: &LibrarianPaths) -> bool {
    fs::read_dir(paths.claude_dir()).into_iter().flatten().flatten().any(|e| {
        let name = e.file_name().to_string_lossy().into_owned();
        !name.starts_with('.') && !LIBRARIAN_CLAUDE_DIRS.contains(&name.as_str())
    })
}

fn nudge_message(reasons: &[Gap]) -> String {
    let blocks: Vec<&str> = reasons
        .iter()
        .filter_map(|r| match r {
            Gap::Sandbox => Some("its Bash sandbox blocks librarian"),
            Gap::FileTools => Some("its file tools cannot write the config folder"),
            Gap::NotSetUp => None,
        })
        .collect();
    let why = if blocks.is_empty() {
        "agents' librarian commands may fail in its sandbox".to_string()
    } else {
        blocks.join(" and ")
    };
    format!("Claude Code is not set up for librarian ({why}); run `librarian claude-settings --apply`")
}

#[cfg(test)]
mod tests {
    use super::*;
    use tempfile::tempdir;

    fn setup() -> (tempfile::TempDir, LibrarianPaths) {
        let home = tempdir().unwrap();
        let paths = LibrarianPaths::with_home(home.path());
        (home, paths)
    }

    fn write(paths: &LibrarianPaths, text: &str) {
        let file = settings_file(paths);
        fs::create_dir_all(file.parent().unwrap()).unwrap();
        fs::write(file, text).unwrap();
    }

    fn read(paths: &LibrarianPaths) -> Value {
        serde_json::from_str(&fs::read_to_string(settings_file(paths)).unwrap()).unwrap()
    }

    fn strings(v: &Value) -> Vec<&str> {
        v.as_array().unwrap().iter().map(|s| s.as_str().unwrap()).collect()
    }

    #[test]
    fn print_only_writes_nothing() {
        let (_home, paths) = setup();
        let report = run(&paths, false, false).unwrap();
        assert!(report.changed && report.created && !report.applied);
        assert_eq!(report.added.len(), wanted("x", "y", false).len());
        assert!(!settings_file(&paths).exists());
    }

    #[test]
    fn adds_everything_to_a_missing_file() {
        let (_home, paths) = setup();
        let report = run(&paths, true, false).unwrap();
        assert!(report.created && report.backup.is_none() && report.present.is_empty());
        let s = read(&paths);
        assert_eq!(s["hooks"]["SessionStart"][0]["hooks"][0]["command"], HOOK_COMMAND);
        assert_eq!(s["hooks"]["SessionStart"][0]["hooks"][0]["type"], "command");
        assert_eq!(strings(&s["sandbox"]["excludedCommands"]), vec!["librarian *"]);
        assert_eq!(strings(&s["sandbox"]["filesystem"]["allowWrite"]), vec![data_dir_string(&paths)]);
        assert_eq!(strings(&s["permissions"]["additionalDirectories"]), vec![config_dir_string(&paths)]);
        let allow = strings(&s["permissions"]["allow"]);
        assert!(allow.contains(&"Bash(librarian status *)") && allow.contains(&"Bash(librarian save *)"));
        let ask = strings(&s["permissions"]["ask"]);
        assert!(ask.contains(&"Bash(librarian remove *)") && ask.contains(&"Bash(librarian sync *--force*)"));
        assert!(ask.contains(&"Bash(librarian claude-settings *--apply*)"));
    }

    #[test]
    fn empty_file_counts_as_empty_settings() {
        let (_home, paths) = setup();
        write(&paths, "\n");
        let report = run(&paths, true, false).unwrap();
        assert!(!report.created && report.backup.is_some());
        assert!(read(&paths)["permissions"]["allow"].is_array());
    }

    #[test]
    fn second_run_is_a_byte_identical_no_op() {
        let (_home, paths) = setup();
        write(&paths, "{\n    \"model\": \"opus\"\n}\n");
        run(&paths, true, false).unwrap();
        let first = fs::read(settings_file(&paths)).unwrap();
        let bak = fs::read(backup_file(&settings_file(&paths))).unwrap();
        let report = run(&paths, true, false).unwrap();
        assert!(!report.changed && report.added.is_empty() && report.backup.is_none());
        assert_eq!(report.present.len(), wanted("x", "y", false).len());
        assert_eq!(fs::read(settings_file(&paths)).unwrap(), first);
        assert_eq!(fs::read(backup_file(&settings_file(&paths))).unwrap(), bak, "backup untouched");
    }

    #[test]
    fn keeps_existing_settings_order_and_rules() {
        let (_home, paths) = setup();
        let before = r#"{
  "model": "opus",
  "permissions": {
    "deny": ["Bash(rm *)"],
    "allow": ["Bash(git status)", "Bash(librarian status *)"],
    "ask": ["Bash(git push *)"]
  },
  "hooks": {
    "SessionStart": [{ "hooks": [{ "type": "command", "command": "librarian status --warn --remote" }] }],
    "Stop": [{ "hooks": [{ "type": "command", "command": "say done" }] }]
  },
  "sandbox": { "enabled": true, "excludedCommands": ["docker *"] },
  "env": { "Z": "1", "A": "2" }
}"#;
        write(&paths, before);
        let report = run(&paths, true, false).unwrap();
        assert!(report.present.iter().any(|e| e.key == "hooks.SessionStart"));
        assert!(report.present.iter().any(|e| e.value == "Bash(librarian status *)"));

        let s = read(&paths);
        let keys: Vec<&String> = s.as_object().unwrap().keys().collect();
        assert_eq!(keys, ["model", "permissions", "hooks", "sandbox", "env"]);
        let env_keys: Vec<&String> = s["env"].as_object().unwrap().keys().collect();
        assert_eq!(env_keys, ["Z", "A"]);
        assert_eq!(strings(&s["permissions"]["deny"]), vec!["Bash(rm *)"]);
        let allow = strings(&s["permissions"]["allow"]);
        assert_eq!(&allow[..2], ["Bash(git status)", "Bash(librarian status *)"]);
        assert_eq!(allow.iter().filter(|a| **a == "Bash(librarian status *)").count(), 1);
        assert_eq!(strings(&s["permissions"]["ask"])[0], "Bash(git push *)");
        assert_eq!(s["hooks"]["SessionStart"].as_array().unwrap().len(), 1, "no second hook");
        assert_eq!(s["hooks"]["Stop"][0]["hooks"][0]["command"], "say done");
        assert_eq!(s["sandbox"]["enabled"], true);
        assert_eq!(strings(&s["sandbox"]["excludedCommands"]), vec!["docker *", "librarian *"]);

        let bak = fs::read_to_string(backup_file(&settings_file(&paths))).unwrap();
        assert_eq!(bak, before);
    }

    #[test]
    fn refuses_invalid_json_and_writes_nothing() {
        let (_home, paths) = setup();
        let broken = "{ \"model\": \"opus\", }";
        write(&paths, broken);
        let err = format!("{:#}", run(&paths, true, false).unwrap_err());
        assert!(err.contains("not valid JSON"), "{err}");
        assert_eq!(fs::read_to_string(settings_file(&paths)).unwrap(), broken);
        assert!(!backup_file(&settings_file(&paths)).exists());
    }

    #[test]
    fn refuses_unexpected_types_and_writes_nothing() {
        let (_home, paths) = setup();
        let odd = r#"{ "permissions": { "allow": "Bash(*)" } }"#;
        write(&paths, odd);
        let err = format!("{:#}", run(&paths, true, false).unwrap_err());
        assert!(err.contains("`permissions.allow` is not a JSON array"), "{err}");
        assert_eq!(fs::read_to_string(settings_file(&paths)).unwrap(), odd);
        assert!(!backup_file(&settings_file(&paths)).exists());
    }

    #[cfg(unix)]
    #[test]
    fn writes_through_a_symlinked_settings_file() {
        let (home, paths) = setup();
        let real = home.path().join("dotfiles/claude-settings.json");
        fs::create_dir_all(real.parent().unwrap()).unwrap();
        fs::write(&real, "{}").unwrap();
        fs::create_dir_all(home.path().join(".claude")).unwrap();
        std::os::unix::fs::symlink(&real, settings_file(&paths)).unwrap();
        run(&paths, true, false).unwrap();
        assert!(settings_file(&paths).is_symlink(), "link kept");
        assert!(fs::read_to_string(&real).unwrap().contains("librarian *"));
    }

    #[test]
    fn detects_a_sandbox_that_blocks_librarian() {
        let (_home, paths) = setup();
        assert!(!sandbox_blocks_librarian(&paths), "no settings file");
        write(&paths, r#"{ "sandbox": { "enabled": false } }"#);
        assert!(!sandbox_blocks_librarian(&paths));
        write(&paths, r#"{ "sandbox": { "enabled": true } }"#);
        assert!(sandbox_blocks_librarian(&paths));
        write(&paths, r#"{ "sandbox": { "enabled": true, "excludedCommands": ["librarian status *"] } }"#);
        assert!(sandbox_blocks_librarian(&paths), "one subcommand is not enough");
        for ok in ["librarian *", "librarian:*", "librarian", "*"] {
            write(&paths, &format!(r#"{{ "sandbox": {{ "enabled": true, "excludedCommands": ["{ok}"] }} }}"#));
            assert!(!sandbox_blocks_librarian(&paths), "{ok}");
        }
    }

    #[test]
    fn detects_file_tools_that_cannot_write_the_config_folder() {
        let (home, paths) = setup();
        let h = home.path().to_string_lossy().into_owned();
        assert!(!file_tools_block_config(&paths), "no settings file");
        write(&paths, r#"{ "permissions": { "additionalDirectories": [] } }"#);
        assert!(!file_tools_block_config(&paths), "writes outside are not blocked");
        write(&paths, r#"{ "permissions": { "blockWritesOutsideWorkingDirectories": true } }"#);
        assert!(file_tools_block_config(&paths));
        for miss in ["~/.config/librarian-old", "~/papercuts", ".config/librarian"] {
            write(&paths, &format!(r#"{{ "permissions": {{ "blockWritesOutsideWorkingDirectories": true, "additionalDirectories": ["{miss}"] }} }}"#));
            assert!(file_tools_block_config(&paths), "{miss}");
        }
        let absolute = config_dir_string(&paths).replace('\\', "/");
        for ok in ["~/.config/librarian", "~/.config/librarian/", "~/.config", "~", absolute.as_str(), h.as_str()] {
            let ok = ok.replace('\\', "/");
            write(&paths, &format!(r#"{{ "permissions": {{ "blockWritesOutsideWorkingDirectories": true, "additionalDirectories": ["{ok}"] }} }}"#));
            assert!(!file_tools_block_config(&paths), "{ok}");
        }
    }

    /// Claude Code has run: it made `~/.claude/projects`.
    fn claude_code_ran(paths: &LibrarianPaths) {
        fs::create_dir_all(paths.claude_dir().join("projects")).unwrap();
    }

    fn reasons(paths: &LibrarianPaths) -> Option<Vec<Gap>> {
        nudge(paths, &Config::default()).map(|n| n.reasons)
    }

    #[test]
    fn nudge_only_when_claude_code_is_in_use_and_targeted() {
        let (_home, paths) = setup();
        assert_eq!(reasons(&paths), None, "no ~/.claude");
        for dir in ["skills", "commands", "rules"] {
            fs::create_dir_all(paths.claude_dir().join(dir)).unwrap();
        }
        fs::write(paths.claude_dir().join(".DS_Store"), "").unwrap();
        assert_eq!(reasons(&paths), None, "only what a sync creates");

        claude_code_ran(&paths);
        assert_eq!(reasons(&paths), Some(vec![Gap::NotSetUp]));

        let mut config = Config::default();
        config.defaults.targets = vec![Target::Cursor];
        assert_eq!(nudge(&paths, &config), None, "claude is not a target");
        config.sources.push(crate::config::SourceConfig {
            name: "team".into(),
            targets: Some(vec![Target::Claude]),
            ..Default::default()
        });
        assert!(nudge(&paths, &config).is_some(), "a source targets claude");
        assert!(!settings_file(&paths).exists(), "the nudge never writes");
    }

    #[test]
    fn nudge_when_settings_were_never_applied() {
        let (_home, paths) = setup();
        claude_code_ran(&paths);
        let n = nudge(&paths, &Config::default()).expect("no settings file");
        assert_eq!(n.reasons, vec![Gap::NotSetUp]);
        assert_eq!(
            n.message,
            "Claude Code is not set up for librarian (agents' librarian commands may fail in its sandbox); run `librarian claude-settings --apply`"
        );
        write(&paths, r#"{ "model": "opus", "permissions": { "allow": ["Bash(git *)"] } }"#);
        assert_eq!(reasons(&paths), Some(vec![Gap::NotSetUp]), "none of librarian's entries");
        write(&paths, "");
        assert_eq!(reasons(&paths), Some(vec![Gap::NotSetUp]), "empty file");
    }

    #[test]
    fn nudge_when_the_sandbox_or_file_tools_block_librarian() {
        let (_home, paths) = setup();
        claude_code_ran(&paths);
        let one_entry = r#""allow": ["Bash(librarian status *)"]"#;
        write(&paths, &format!(r#"{{ "sandbox": {{ "enabled": true }}, "permissions": {{ {one_entry} }} }}"#));
        let n = nudge(&paths, &Config::default()).unwrap();
        assert_eq!(n.reasons, vec![Gap::Sandbox]);
        assert!(n.message.contains("(its Bash sandbox blocks librarian)"), "{}", n.message);

        write(&paths, &format!(r#"{{ "permissions": {{ "blockWritesOutsideWorkingDirectories": true, {one_entry} }} }}"#));
        assert_eq!(reasons(&paths), Some(vec![Gap::FileTools]));

        write(&paths, r#"{ "sandbox": { "enabled": true }, "permissions": { "blockWritesOutsideWorkingDirectories": true } }"#);
        let n = nudge(&paths, &Config::default()).unwrap();
        assert_eq!(n.reasons, vec![Gap::Sandbox, Gap::FileTools, Gap::NotSetUp]);
        assert!(
            n.message.contains("(its Bash sandbox blocks librarian and its file tools cannot write the config folder)"),
            "{}",
            n.message
        );
    }

    #[test]
    fn no_nudge_once_applied_even_after_removing_entries() {
        let (_home, paths) = setup();
        claude_code_ran(&paths);
        run(&paths, true, false).unwrap();
        assert_eq!(reasons(&paths), None);
        // Applied once, then trimmed by hand down to one entry: not nagged.
        write(&paths, r#"{ "hooks": { "SessionStart": [{ "hooks": [{ "type": "command", "command": "librarian status --warn" }] }] } }"#);
        assert_eq!(reasons(&paths), None);
        // The sandbox, off by default, needs no exclusion.
        write(&paths, r#"{ "sandbox": { "enabled": false }, "permissions": { "allow": ["Bash(librarian sync *)"] } }"#);
        assert_eq!(reasons(&paths), None);
    }

    #[test]
    fn no_nudge_when_settings_are_unreadable_or_invalid() {
        let (_home, paths) = setup();
        claude_code_ran(&paths);
        for broken in ["{ nope", "[1, 2]", r#"{ "sandbox": { "enabled": true }, "permissions": { "allow": "Bash(*)" } }"#] {
            write(&paths, broken);
            assert_eq!(reasons(&paths), None, "{broken}");
            assert_eq!(fs::read_to_string(settings_file(&paths)).unwrap(), broken);
        }
    }

    #[test]
    fn usage_hook_is_added_once_and_removed_alone() {
        let (_home, paths) = setup();
        let before = r#"{
  "hooks": {
    "Stop": [
      { "hooks": [{ "type": "command", "command": "say done" }, { "type": "command", "command": "librarian usage hook" }] }
    ],
    "SessionStart": [{ "hooks": [{ "type": "command", "command": "librarian status --warn" }] }]
  }
}
"#;
        write(&paths, before);
        assert!(has_usage_hook(&paths));
        assert!(!add_usage_hook(&paths).unwrap().changed, "already there");
        let edit = remove_usage_hook(&paths).unwrap();
        assert!(edit.changed && edit.backup.is_some());
        let s = read(&paths);
        assert_eq!(s["hooks"]["Stop"][0]["hooks"].as_array().unwrap().len(), 1);
        assert_eq!(s["hooks"]["Stop"][0]["hooks"][0]["command"], "say done");
        assert_eq!(s["hooks"]["SessionStart"][0]["hooks"][0]["command"], HOOK_COMMAND);
        assert!(!has_usage_hook(&paths));
        let unchanged = fs::read(settings_file(&paths)).unwrap();
        assert!(!remove_usage_hook(&paths).unwrap().changed);
        assert_eq!(fs::read(settings_file(&paths)).unwrap(), unchanged, "no write when absent");

        // Its own group (and an emptied Stop list) go with it.
        assert!(add_usage_hook(&paths).unwrap().changed);
        assert_eq!(read(&paths)["hooks"]["Stop"].as_array().unwrap().len(), 2);
        write(&paths, r#"{ "hooks": { "Stop": [{ "hooks": [{ "type": "command", "command": "librarian usage hook" }] }] } }"#);
        assert!(remove_usage_hook(&paths).unwrap().changed);
        assert_eq!(read(&paths), serde_json::json!({ "hooks": {} }));
    }

    #[test]
    fn stop_hook_is_wanted_only_with_a_token() {
        let wanted_keys = |usage: bool| wanted("d", "c", usage).iter().filter(|e| e.key == "hooks.Stop").count();
        assert_eq!((wanted_keys(false), wanted_keys(true)), (0, 1));
        let mut root = serde_json::json!({});
        let (added, _) = merge(&mut root, "d", "c", true).unwrap();
        assert!(added.iter().any(|e| e.value == USAGE_HOOK_LINE));
        assert_eq!(root["hooks"]["Stop"][0]["hooks"][0]["command"], USAGE_HOOK_LINE);
        let hook = UsageHook { wanted: false, reason: "no usage token (librarian usage connect)".into() };
        assert_eq!(hook.line(), "Stop hook (usage reporting): not wanted, no usage token (librarian usage connect)");
    }
}
