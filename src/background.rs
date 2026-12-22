//! `librarian background`: librarian keeps itself and the installed skills current with nobody
//! asking.
//!
//! It is a short job the system starts at login and every [`INTERVAL_MINUTES`], not a process
//! that stays resident: nothing to crash or leak, and each run starts the newest binary. launchd
//! runs it on macOS and a systemd user timer on Linux. Elsewhere, and whenever that service has
//! not run for a while, the Claude Code hooks start the same job ([`due`]), so a broken service
//! repairs itself the next time Claude Code is used. Claude Code cloud has no service either: the
//! Stop hook starts the job there, so a long session gets releases made while it runs.
//!
//! The steps of a run are in `main.rs` (`cmd_background_run`). This file decides when to run,
//! talks to the service manager, and keeps `background.json` and the locks.

use anyhow::{Context, Result, bail};
use chrono::{DateTime, Duration, Utc};
use serde::{Deserialize, Serialize};
use std::ffi::OsStr;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

use crate::paths::LibrarianPaths;
use crate::usage::state::{is_remote, write_atomic};

pub const INTERVAL_MINUTES: i64 = 30;
/// A run still going after this is stuck (a dropped connection) and ends itself.
pub const MAX_RUN: std::time::Duration = std::time::Duration::from_secs(15 * 60);
/// Failures younger than this are not reported: a laptop is often offline for a while.
const REPORT_AFTER_HOURS: i64 = 24;
const MAX_LOG: u64 = 256 * 1024;

pub const LABEL: &str = "com.github.techguysservers.librarian";
const UNIT: &str = "librarian-background";
/// The program used in place of `launchctl` or `systemctl` (tests).
pub const SERVICE_CTL_ENV: &str = "LIBRARIAN_SERVICE_CTL";
/// Set by the service on the runs it starts.
pub const FROM_SERVICE_ENV: &str = "LIBRARIAN_BACKGROUND_SERVICE";
/// Set on the re-run by a freshly installed binary.
pub const UPDATED_FROM_ENV: &str = "LIBRARIAN_BACKGROUND_UPDATED_FROM";

/// What the service needs from the environment `on` ran in: launchd and systemd start with a bare
/// one. `LIBRARIAN_USAGE_TOKEN` is not here on purpose, a secret does not go in a service file.
const PASSED_ENV: &[&str] = &[
    "PATH", "SSL_CERT_FILE", "HTTPS_PROXY", "HTTP_PROXY", "NO_PROXY", "https_proxy", "http_proxy", "no_proxy",
    "LIBRARIAN_HOME", "LIBRARIAN_CONFIG_DIR", "LIBRARIAN_DATA_DIR", "LIBRARIAN_MILESTONE_URL",
    "LIBRARIAN_NO_UPDATE_CHECK", "LIBRARIAN_RELEASES_URL",
];
/// git gives up on a connection slower than 1 kB/s for a minute.
const GIT_ENV: [(&str, &str); 2] = [("GIT_HTTP_LOW_SPEED_LIMIT", "1000"), ("GIT_HTTP_LOW_SPEED_TIME", "60")];

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Mode {
    On,
    /// Turned off by the user: nothing turns it on again but `background on`.
    Off,
}

/// Who starts the runs.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Service {
    Launchd,
    Systemd,
    /// The Claude Code hooks alone.
    Hooks,
}

impl Service {
    pub fn describe(self) -> &'static str {
        match self {
            Service::Launchd => "launchd, at login and every 30 minutes",
            Service::Systemd => "a systemd user timer, at login and every 30 minutes",
            Service::Hooks => "the Claude Code hooks, at most every 30 minutes while you use it",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum StepStatus {
    Ok,
    Skipped,
    Failed,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Step {
    /// `update`, `config`, `skills`, `hooks` or `usage`.
    pub name: String,
    pub status: StepStatus,
    pub detail: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Run {
    pub at: DateTime<Utc>,
    pub version: String,
    pub steps: Vec<Step>,
}

impl Run {
    pub fn ok(&self) -> bool {
        self.steps.iter().all(|s| s.status != StepStatus::Failed)
    }

    /// `config: <why>; skills: <why>` of the failed steps.
    pub fn failures(&self) -> String {
        let failed = self.steps.iter().filter(|s| s.status == StepStatus::Failed);
        failed.map(|s| format!("{}: {}", s.name, s.detail)).collect::<Vec<_>>().join("; ")
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Updated {
    pub from: String,
    pub to: String,
    pub at: DateTime<Utc>,
}

/// `background.json`.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct State {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub mode: Option<Mode>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub service: Option<Service>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub started_at: Option<DateTime<Utc>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_run: Option<Run>,
    /// The first failed run since the last one that went well.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub failing_since: Option<DateTime<Utc>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_update: Option<Updated>,
}

fn state_file(paths: &LibrarianPaths) -> PathBuf {
    paths.data_dir.join("background.json")
}

pub fn log_file(paths: &LibrarianPaths) -> PathBuf {
    paths.data_dir.join("background.log")
}

impl State {
    /// Empty when the file is missing or unreadable.
    pub fn load(paths: &LibrarianPaths) -> Self {
        fs::read_to_string(state_file(paths)).ok().and_then(|raw| serde_json::from_str(&raw).ok()).unwrap_or_default()
    }

    /// Change the file as it is now: `off` can run while a run is about to record its result.
    pub fn edit(paths: &LibrarianPaths, change: impl FnOnce(&mut State)) -> Result<()> {
        let mut state = Self::load(paths);
        change(&mut state);
        write_atomic(&state_file(paths), &(serde_json::to_string_pretty(&state)? + "\n"))
    }

    pub fn is_on(&self) -> bool {
        self.mode == Some(Mode::On)
    }

    pub fn record(&mut self, run: Run, updated_from: Option<String>) {
        if let Some(from) = updated_from {
            self.last_update = Some(Updated { from, to: run.version.clone(), at: run.at });
        }
        self.failing_since = if run.ok() { None } else { self.failing_since.or(Some(run.at)) };
        self.last_run = Some(run);
    }

    /// Why it needs attention: every run failed for over a day.
    pub fn trouble(&self, now: DateTime<Utc>) -> Option<String> {
        let since = self.failing_since.filter(|s| now - *s >= Duration::hours(REPORT_AFTER_HOURS))?;
        let why = self.last_run.as_ref().map(Run::failures).unwrap_or_default();
        Some(format!("failing since {} ({why})", since.format("%Y-%m-%d")))
    }

    /// It keeps librarian and the skills current, so nobody has to be told to.
    pub fn takes_care(&self, now: DateTime<Utc>) -> bool {
        self.is_on() && self.trouble(now).is_none()
    }

    /// A hook should start a run: none started for an interval, or for two where a service does
    /// it too.
    fn due(&self, now: DateTime<Utc>) -> bool {
        let intervals = if matches!(self.service, Some(Service::Launchd | Service::Systemd)) { 2 } else { 1 };
        self.started_at.is_none_or(|at| at > now || now - at >= Duration::minutes(INTERVAL_MINUTES * intervals))
    }
}

// Locks. The system releases them when the process ends, however it ends.

fn open_lock(paths: &LibrarianPaths, name: &str) -> Option<fs::File> {
    fs::create_dir_all(&paths.data_dir).ok()?;
    fs::OpenOptions::new().create(true).truncate(false).write(true).open(paths.data_dir.join(name)).ok()
}

/// Held by a run from start to end. None: another run is going.
pub fn lock_run(paths: &LibrarianPaths) -> Result<Option<fs::File>> {
    let file = open_lock(paths, "background.lock").with_context(|| format!("Could not write in {}", paths.data_dir.display()))?;
    match file.try_lock() {
        Err(fs::TryLockError::WouldBlock) => Ok(None),
        _ => Ok(Some(file)),
    }
}

/// Held by every command that changes what is installed, so a background run and an agent's
/// `sync` never write librarian.lock and state.json over each other. Waits for the other one.
/// None where files cannot be locked: the command then runs as it did before locks.
pub fn lock_changes(paths: &LibrarianPaths) -> Result<Option<fs::File>> {
    const WAIT: std::time::Duration = std::time::Duration::from_secs(120);
    let Some(file) = open_lock(paths, "changes.lock") else { return Ok(None) };
    let start = std::time::Instant::now();
    loop {
        match file.try_lock() {
            Ok(()) => return Ok(Some(file)),
            Err(fs::TryLockError::Error(_)) => return Ok(None),
            Err(fs::TryLockError::WouldBlock) if start.elapsed() > WAIT => {
                bail!("Another librarian command has been changing the installed skills for over {} s; try again when it is done", WAIT.as_secs())
            }
            Err(fs::TryLockError::WouldBlock) => std::thread::sleep(std::time::Duration::from_millis(100)),
        }
    }
}

// The service.

fn overridden(var: &str) -> bool {
    std::env::var_os(var).is_some_and(|v| !v.is_empty())
}

fn native_service() -> Service {
    if cfg!(target_os = "macos") {
        Service::Launchd
    } else if cfg!(target_os = "linux") {
        Service::Systemd
    } else {
        Service::Hooks
    }
}

/// The files the service manager reads.
pub fn service_files(paths: &LibrarianPaths, service: Service) -> Vec<PathBuf> {
    match service {
        Service::Launchd => vec![paths.home_dir.join("Library/LaunchAgents").join(format!("{LABEL}.plist"))],
        Service::Systemd => {
            let dir = paths.home_dir.join(".config/systemd/user");
            vec![dir.join(format!("{UNIT}.service")), dir.join(format!("{UNIT}.timer"))]
        }
        Service::Hooks => Vec::new(),
    }
}

fn passed_env() -> Vec<(String, String)> {
    let passed = PASSED_ENV.iter().filter_map(|k| std::env::var(k).ok().filter(|v| !v.is_empty()).map(|v| (k.to_string(), v)));
    let fixed = GIT_ENV.iter().map(|(k, v)| (k.to_string(), v.to_string()));
    passed.chain(fixed).chain([(FROM_SERVICE_ENV.to_string(), "1".to_string())]).collect()
}

fn xml(s: &str) -> String {
    s.replace('&', "&amp;").replace('<', "&lt;").replace('>', "&gt;")
}

fn plist(exe: &str, log: &str, env: &[(String, String)]) -> String {
    let env: String = env.iter().map(|(k, v)| format!("    <key>{}</key>\n    <string>{}</string>\n", xml(k), xml(v))).collect();
    format!(
        r#"<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<!-- Written by `librarian background on`; `librarian background off` removes it. -->
<plist version="1.0">
<dict>
  <key>Label</key>
  <string>{LABEL}</string>
  <key>ProgramArguments</key>
  <array>
    <string>{exe}</string>
    <string>background</string>
    <string>run</string>
  </array>
  <key>RunAtLoad</key>
  <true/>
  <key>StartInterval</key>
  <integer>{interval}</integer>
  <key>ProcessType</key>
  <string>Background</string>
  <key>StandardOutPath</key>
  <string>{log}</string>
  <key>StandardErrorPath</key>
  <string>{log}</string>
  <key>EnvironmentVariables</key>
  <dict>
{env}  </dict>
</dict>
</plist>
"#,
        exe = xml(exe),
        log = xml(log),
        interval = INTERVAL_MINUTES * 60,
    )
}

/// A quoted systemd value: `%` starts a specifier.
fn systemd_quote(s: &str) -> String {
    format!("\"{}\"", s.replace('\\', "\\\\").replace('"', "\\\"").replace('%', "%%"))
}

fn systemd_service(exe: &str, log: &str, env: &[(String, String)]) -> String {
    let env: String = env.iter().map(|(k, v)| format!("Environment={}\n", systemd_quote(&format!("{k}={v}")))).collect();
    format!(
        "# Written by `librarian background on`; `librarian background off` removes it.\n\
         [Unit]\nDescription=The Librarian: keep librarian and its skills up to date\n\n\
         [Service]\nType=oneshot\nExecStart={} background run\nNice=10\nStandardOutput=append:{log}\nStandardError=append:{log}\n{env}",
        // `$` is a variable in ExecStart only.
        systemd_quote(exe).replace('$', "$$"),
        log = log.replace('%', "%%"),
    )
}

fn systemd_timer() -> String {
    format!(
        "# Written by `librarian background on`; `librarian background off` removes it.\n\
         [Unit]\nDescription=The Librarian: every {INTERVAL_MINUTES} minutes\n\n\
         [Timer]\nOnActiveSec=1s\nOnUnitActiveSec={INTERVAL_MINUTES}min\n\n\
         [Install]\nWantedBy=timers.target\n"
    )
}

/// Run `launchctl` or `systemctl --user`.
fn ctl(service: Service, args: &[&str]) -> Result<()> {
    let (program, prefix): (&str, &[&str]) = match service {
        Service::Launchd => ("launchctl", &[]),
        Service::Systemd => ("systemctl", &["--user"]),
        Service::Hooks => return Ok(()),
    };
    let real = std::env::var_os(SERVICE_CTL_ENV).filter(|v| !v.is_empty()).unwrap_or_else(|| program.into());
    let out = Command::new(real)
        .args(prefix)
        .args(args)
        .stdin(Stdio::null())
        .output()
        .with_context(|| format!("Could not run {program}"))?;
    if !out.status.success() {
        let text = String::from_utf8_lossy(&out.stderr).trim().to_string();
        bail!("`{program} {}` failed ({}): {text}", args.join(" "), out.status);
    }
    Ok(())
}

/// launchd's domain for the user's login session.
fn gui_domain() -> Result<String> {
    let out = Command::new("id").arg("-u").output().context("Could not run `id -u`")?;
    Ok(format!("gui/{}", String::from_utf8_lossy(&out.stdout).trim()))
}

/// Hand the written files to the service manager. `enable`: also undo an earlier disable.
fn load(service: Service, files: &[PathBuf], enable: bool) -> Result<()> {
    match service {
        Service::Launchd => {
            let domain = gui_domain()?;
            let target = format!("{domain}/{LABEL}");
            let file = files[0].to_string_lossy();
            let _ = ctl(service, &["bootout", &target]);
            if enable {
                let _ = ctl(service, &["enable", &target]);
            }
            // Right after a bootout, launchd can refuse for a moment.
            let mut tries = 0;
            loop {
                match ctl(service, &["bootstrap", &domain, &file]) {
                    Err(_) if tries < 5 => {
                        tries += 1;
                        std::thread::sleep(std::time::Duration::from_millis(300));
                    }
                    r => return r,
                }
            }
        }
        Service::Systemd => {
            ctl(service, &["daemon-reload"])?;
            ctl(service, &["enable", &format!("{UNIT}.timer")])?;
            // Not `enable --now`: a timer that is already running must read its new unit.
            ctl(service, &["restart", &format!("{UNIT}.timer")])
        }
        Service::Hooks => Ok(()),
    }
}

fn unload(paths: &LibrarianPaths, service: Service) -> Result<()> {
    match service {
        Service::Launchd => {
            let _ = ctl(service, &["bootout", &format!("{}/{LABEL}", gui_domain()?)]);
        }
        Service::Systemd => {
            let _ = ctl(service, &["disable", "--now", &format!("{UNIT}.timer")]);
        }
        Service::Hooks => {}
    }
    for f in service_files(paths, service) {
        crate::usage::state::delete(&f)?;
    }
    if service == Service::Systemd {
        let _ = ctl(service, &["daemon-reload"]);
    }
    Ok(())
}

/// A file only the user can read: a proxy URL in the environment may hold a password.
fn write_private(file: &Path, text: &str) -> Result<()> {
    write_atomic(file, text)?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(file, fs::Permissions::from_mode(0o600)).with_context(|| format!("Could not protect {}", file.display()))?;
    }
    Ok(())
}

#[derive(Debug, Clone, Serialize)]
pub struct TurnedOn {
    pub service: Service,
    pub files: Vec<PathBuf>,
    pub log: PathBuf,
    /// Why the system's own service is not used, or not yet running.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub warning: Option<String>,
}

/// Install the service for this binary and start it. Without a service manager the hooks do it.
pub fn turn_on(paths: &LibrarianPaths, enable: bool) -> Result<TurnedOn> {
    if is_remote() {
        bail!("Claude Code cloud throws the machine away, so there is no service there: its hooks keep librarian current");
    }
    if overridden("LIBRARIAN_HOME") && !overridden(SERVICE_CTL_ENV) {
        bail!("LIBRARIAN_HOME is set, and a service for a throwaway home folder would replace the real one");
    }
    let exe = crate::self_update::binary_in(&crate::self_update::install_dir()?);
    let (exe, log) = (exe.to_string_lossy().into_owned(), log_file(paths));
    fs::create_dir_all(&paths.data_dir).with_context(|| format!("Could not create {}", paths.data_dir.display()))?;

    let mut service = native_service();
    let mut files = service_files(paths, service);
    let env = passed_env();
    let mut warning = None;
    match service {
        Service::Launchd => {
            write_private(&files[0], &plist(&exe, &log.to_string_lossy(), &env))?;
            // Over SSH there is no login session to load it into; launchd reads the folder at login.
            if let Err(e) = load(service, &files, enable) {
                warning = Some(format!("it starts at the next login ({e:#})"));
            }
        }
        Service::Systemd => {
            write_private(&files[0], &systemd_service(&exe, &log.to_string_lossy(), &env))?;
            write_private(&files[1], &systemd_timer())?;
            if let Err(e) = load(service, &files, enable) {
                let _ = unload(paths, service);
                warning = Some(format!("no systemd user session here, so the Claude Code hooks start it ({e:#})"));
                service = Service::Hooks;
                files = Vec::new();
            }
        }
        Service::Hooks => {}
    }
    State::edit(paths, |s| {
        s.mode = Some(Mode::On);
        s.service = Some(service);
    })?;
    Ok(TurnedOn { service, files, log, warning })
}

pub fn turn_off(paths: &LibrarianPaths) -> Result<()> {
    // First, so a run or hook in progress does not bring it back.
    State::edit(paths, |s| s.mode = Some(Mode::Off))?;
    if !overridden("LIBRARIAN_HOME") || overridden(SERVICE_CTL_ENV) {
        unload(paths, native_service())?;
    }
    State::edit(paths, |s| s.service = None)
}

/// The service is installed for this binary (true where the hooks do it alone).
pub fn installed(paths: &LibrarianPaths, state: &State) -> bool {
    let Some(service) = state.service else { return false };
    let Ok(dir) = crate::self_update::install_dir() else { return true };
    let exe = crate::self_update::binary_in(&dir).to_string_lossy().into_owned();
    let named = match service {
        Service::Launchd => format!("<string>{}</string>", xml(&exe)),
        Service::Systemd => format!("ExecStart={} ", systemd_quote(&exe).replace('$', "$$")),
        Service::Hooks => return true,
    };
    let files = service_files(paths, service);
    files.iter().all(|f| f.exists()) && fs::read_to_string(&files[0]).is_ok_and(|text| text.contains(&named))
}

/// Whether librarian may turn it on by itself: on a person's machine, set up, and never decided.
fn may_turn_on(paths: &LibrarianPaths, state: &State) -> bool {
    state.mode.is_none()
        && !is_remote()
        && !overridden("CI")
        && (!overridden("LIBRARIAN_HOME") || overridden(SERVICE_CTL_ENV))
        && paths.config_file().exists()
        && crate::self_update::install_dir().is_ok()
}

/// `init`: turn it on unless that was decided before. None when nothing was done.
pub fn turn_on_first_time(paths: &LibrarianPaths) -> Option<Result<TurnedOn>> {
    may_turn_on(paths, &State::load(paths)).then(|| turn_on(paths, false))
}

/// The SessionStart hook: turn it on the first time, put a missing service back, and start a run
/// when none has for a while. Returns a line for the session's agent when it was turned on.
pub fn from_session_start(paths: &LibrarianPaths) -> Option<String> {
    let state = State::load(paths);
    if may_turn_on(paths, &state) {
        let on = match turn_on(paths, false) {
            Ok(on) => on,
            Err(e) => {
                return Some(format!(
                    "librarian: background updates could not be turned on ({e:#}). Run `librarian background on`, fix what it reports and tell the user in one line."
                ));
            }
        };
        start_if_due(paths);
        return Some(format!(
            "librarian: now keeps itself and your skills up to date in the background ({}). Tell the user in one line, and that `librarian background off` turns it off.",
            on.service.describe()
        ));
    }
    if state.is_on() && !is_remote() {
        if !installed(paths, &state) {
            let _ = turn_on(paths, false);
        }
        start_if_due(paths);
    }
    None
}

/// The Stop hook: true when it started a run (which also sends the usage).
pub fn from_stop(paths: &LibrarianPaths) -> bool {
    (is_remote() || State::load(paths).is_on()) && start_if_due(paths)
}

/// Start `librarian background run`, detached, when none started for a while.
fn start_if_due(paths: &LibrarianPaths) -> bool {
    if !State::load(paths).due(Utc::now()) {
        return false;
    }
    let start = || -> Option<()> {
        fs::create_dir_all(&paths.data_dir).ok()?;
        let log = fs::OpenOptions::new().create(true).append(true).open(log_file(paths)).ok()?;
        let mut cmd = Command::new(std::env::current_exe().ok()?);
        cmd.args(["background", "run"]).stdin(Stdio::null()).stdout(log.try_clone().ok()?).stderr(log);
        // A folder that is not deleted under it, unlike the session's (a worktree).
        cmd.current_dir(&paths.data_dir);
        for (k, v) in GIT_ENV {
            if std::env::var_os(k).is_none() {
                cmd.env(k, v);
            }
        }
        detach(&mut cmd);
        cmd.spawn().ok().map(|_| ())
    };
    start().is_some()
}

/// Empty the log when it has grown: launchd, systemd and the hooks append to it.
pub fn trim_log(paths: &LibrarianPaths) {
    let log = log_file(paths);
    if fs::metadata(&log).is_ok_and(|m| m.len() > MAX_LOG)
        && let Ok(f) = fs::OpenOptions::new().write(true).open(&log)
    {
        let _ = f.set_len(0);
    }
}

/// Run the child in its own process group (Unix) or detached from the console (Windows), so it
/// outlives the hook and Claude Code does not wait for it.
pub fn detach(cmd: &mut Command) {
    #[cfg(unix)]
    std::os::unix::process::CommandExt::process_group(cmd, 0);
    #[cfg(windows)]
    {
        const DETACHED_PROCESS: u32 = 0x0000_0008;
        const CREATE_NEW_PROCESS_GROUP: u32 = 0x0000_0200;
        std::os::windows::process::CommandExt::creation_flags(cmd, DETACHED_PROCESS | CREATE_NEW_PROCESS_GROUP);
    }
    #[cfg(not(any(unix, windows)))]
    let _ = cmd;
}

/// A folder macOS guards with a "would like to access" window for a program launchd started:
/// Documents, Desktop, Downloads, cloud drives and other volumes. It asks again after every
/// update, and until someone answers, git cannot read the folder.
pub fn macos_guards(home: &Path, dir: &Path) -> bool {
    const GUARDED: [&str; 5] = ["Documents", "Desktop", "Downloads", "Library/Mobile Documents", "Library/CloudStorage"];
    dir.starts_with("/Volumes") || GUARDED.iter().any(|g| dir.starts_with(home.join(g)))
}

/// This run was started by launchd, so [`macos_guards`] applies.
pub fn started_by_launchd() -> bool {
    cfg!(target_os = "macos") && std::env::var_os(FROM_SERVICE_ENV).is_some_and(|v| v != OsStr::new(""))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn run(at: DateTime<Utc>, status: StepStatus) -> Run {
        Run { at, version: "1.2.3".into(), steps: vec![Step { name: "skills".into(), status, detail: "no network".into() }] }
    }

    #[test]
    fn failures_are_reported_after_a_day_and_cleared_by_a_good_run() {
        let start = Utc::now();
        let mut s = State { mode: Some(Mode::On), ..Default::default() };
        s.record(run(start, StepStatus::Failed), None);
        s.record(run(start + Duration::hours(1), StepStatus::Failed), None);
        assert!(s.takes_care(start + Duration::hours(2)), "a laptop that is offline for a while");
        let later = start + Duration::hours(25);
        assert!(s.trouble(later).unwrap().contains("skills: no network"));
        assert!(!s.takes_care(later));
        s.record(run(later, StepStatus::Ok), Some("1.2.2".into()));
        assert!(s.takes_care(later));
        assert_eq!(s.last_update.unwrap().from, "1.2.2");
    }

    #[test]
    fn hooks_start_a_run_only_when_the_service_has_not() {
        let now = Utc::now();
        let at = |min: i64, service| State { started_at: Some(now - Duration::minutes(min)), service, ..Default::default() };
        assert!(State::default().due(now));
        assert!(!at(29, Some(Service::Hooks)).due(now));
        assert!(at(31, Some(Service::Hooks)).due(now));
        assert!(!at(31, Some(Service::Launchd)).due(now));
        assert!(at(61, Some(Service::Launchd)).due(now));
        assert!(at(-5, Some(Service::Launchd)).due(now), "a clock that went back");
    }

    #[test]
    fn service_files_escape_what_they_are_given() {
        let env = vec![("PATH".to_string(), "/a&b:/100%".to_string())];
        let p = plist("/Users/a <b>/librarian", "/log", &env);
        assert!(p.contains("<string>/Users/a &lt;b&gt;/librarian</string>") && p.contains("<string>/a&amp;b:/100%</string>"), "{p}");
        let u = systemd_service("/home/a b/$x/librarian", "/l%g", &env);
        assert!(u.contains("ExecStart=\"/home/a b/$$x/librarian\" background run\n"), "{u}");
        assert!(u.contains("Environment=\"PATH=/a&b:/100%%\"\n") && u.contains("append:/l%%g\n"), "{u}");
    }

    #[test]
    fn a_run_and_a_change_are_exclusive() {
        let home = tempfile::tempdir().unwrap();
        let paths = LibrarianPaths::with_home(home.path());
        let held = lock_run(&paths).unwrap();
        assert!(held.is_some());
        assert!(lock_run(&paths).unwrap().is_none());
        drop(held);
        assert!(lock_run(&paths).unwrap().is_some());
        assert!(lock_changes(&paths).unwrap().is_some());
    }

    #[test]
    fn knows_the_folders_macos_guards() {
        let home = Path::new("/Users/a");
        assert!(macos_guards(home, Path::new("/Users/a/Documents/repo")));
        assert!(macos_guards(home, Path::new("/Volumes/disk/repo")));
        assert!(!macos_guards(home, Path::new("/Users/a/code/Documents")));
    }
}
