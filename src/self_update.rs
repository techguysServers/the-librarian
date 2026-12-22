//! `librarian self-update` and the once-a-day notice that a newer librarian is out.
//!
//! Releases live on GitHub. The latest version comes from the `/releases/latest` redirect
//! (`…/releases/tag/v1.4.0`), not the API, so there is no rate limit. Updating downloads that
//! exact release's dist installer and runs it with `THE_LIBRARIAN_UNMANAGED_INSTALL` set to the
//! running binary's folder: the new binary replaces this one in place, and the installer leaves
//! PATH and shell profiles alone. That works for installer and `cargo install` copies alike.
//!
//! Claude Code cloud has a second way: its GitHub proxy has refused release downloads from repos
//! not attached to the session. When GitHub fails there, the latest version comes from the
//! crates.io index and updating runs `cargo install the-librarian` (a build, about 40 s).

use anyhow::{Context, Result, bail};
use chrono::{DateTime, Duration, Utc};
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::Duration as StdDuration;

use crate::paths::LibrarianPaths;
use crate::state::{MachineState, ReleaseCheck};

/// Base URL of the releases (tests point it at a fake server).
pub const RELEASES_ENV: &str = "LIBRARIAN_RELEASES_URL";
/// Set to anything but `0` to turn the passive notice off (`self-update` still works).
pub const NO_CHECK_ENV: &str = "LIBRARIAN_NO_UPDATE_CHECK";
pub const DEFAULT_RELEASES: &str = "https://github.com/techguysServers/the-librarian/releases";
/// The crate's file in the crates.io sparse index (tests point it at a fake server).
pub const CRATES_INDEX_ENV: &str = "LIBRARIAN_CRATES_INDEX_URL";
pub const DEFAULT_CRATES_INDEX: &str = "https://index.crates.io/th/e-/the-librarian";
pub const CRATE: &str = "the-librarian";
pub const CURRENT: &str = env!("CARGO_PKG_VERSION");
/// How long a check is reused before the notice asks GitHub again.
pub const CHECK_TTL_HOURS: i64 = 24;
const CHECK_TIMEOUT: StdDuration = StdDuration::from_secs(3);
const SELF_UPDATE_TIMEOUT: StdDuration = StdDuration::from_secs(20);
const DOWNLOAD_TIMEOUT: StdDuration = StdDuration::from_secs(60);

/// A newer release than the running binary.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Notice {
    pub current: String,
    pub latest: String,
}

impl Notice {
    /// The `warn:` line of `status`, `sync`, `update`, `save` and `doctor`.
    pub fn warning(&self) -> String {
        if crate::usage::state::is_remote() {
            return self.cloud_hint();
        }
        format!(
            "librarian {} is available (this is {}): run `librarian self-update`",
            self.latest, self.current
        )
    }

    /// The SessionStart line (`status --warn`), read by the agent at the start of a session.
    pub fn session_line(&self) -> String {
        if crate::usage::state::is_remote() {
            return format!("librarian: {}", self.cloud_hint());
        }
        format!(
            "librarian: version {} is available (installed: {}). Run `librarian self-update`, then tell the user in one line that librarian was updated.",
            self.latest, self.current
        )
    }

    /// Claude Code cloud throws the container away, so an update would last one session.
    fn cloud_hint(&self) -> String {
        format!(
            "librarian {} is available (this cloud environment has {}). Tell the user to rebuild the environment: any edit to its setup script makes new sessions install the latest librarian",
            self.latest, self.current
        )
    }
}

pub fn releases_base() -> String {
    std::env::var(RELEASES_ENV)
        .ok()
        .map(|v| v.trim().trim_end_matches('/').to_string())
        .filter(|v| !v.is_empty())
        .unwrap_or_else(|| DEFAULT_RELEASES.to_string())
}

pub fn crates_index() -> String {
    std::env::var(CRATES_INDEX_ENV)
        .ok()
        .map(|v| v.trim().to_string())
        .filter(|v| !v.is_empty())
        .unwrap_or_else(|| DEFAULT_CRATES_INDEX.to_string())
}

/// True in Claude Code cloud, where crates.io stands in when GitHub refuses.
fn crates_fallback() -> bool {
    crate::usage::state::is_remote()
}

pub fn check_disabled() -> bool {
    std::env::var(NO_CHECK_ENV).is_ok_and(|v| !v.trim().is_empty() && v.trim() != "0")
}

/// `1.4.0` from `v1.4.0`, `1.4.0` or `…/releases/tag/v1.4.0`.
pub fn parse_tag(s: &str) -> Option<String> {
    let last = s.trim().trim_end_matches('/').rsplit('/').next()?;
    let version = last.strip_prefix('v').unwrap_or(last);
    parse_version(version).map(|_| version.to_string())
}

fn parse_version(v: &str) -> Option<(u64, u64, u64)> {
    let core = v.split(['-', '+']).next()?;
    let mut parts = core.split('.');
    let version = (parts.next()?.parse().ok()?, parts.next()?.parse().ok()?, parts.next()?.parse().ok()?);
    parts.next().is_none().then_some(version)
}

/// True when `latest` is a higher `x.y.z` than `current` (a pre-release counts as its core).
pub fn is_newer(latest: &str, current: &str) -> bool {
    match (parse_version(latest), parse_version(current)) {
        (Some(l), Some(c)) => l > c,
        _ => false,
    }
}

/// `redirects` 0 returns a 3xx as is, which the version check reads.
fn agent(timeout: StdDuration, redirects: u32) -> ureq::Agent {
    crate::http::config()
        .timeout_global(Some(timeout))
        .http_status_as_error(false)
        .max_redirects(redirects)
        .build()
        .into()
}

/// The latest release's version, from the `/latest` redirect.
pub fn fetch_latest(base: &str, timeout: StdDuration) -> Result<String> {
    let url = format!("{base}/latest");
    let resp = agent(timeout, 0).get(&url).call().with_context(|| format!("Could not reach {url}"))?;
    let status = resp.status().as_u16();
    if !(300..400).contains(&status) {
        bail!("{url} answered HTTP {status} instead of a redirect to the latest release");
    }
    let location = resp
        .headers()
        .get("location")
        .and_then(|v| v.to_str().ok())
        .with_context(|| format!("{url} redirected without a Location"))?;
    parse_tag(location).with_context(|| format!("{url} redirected to {location}, which names no version"))
}

/// The newest version that is neither yanked nor a pre-release, from a sparse index file (one
/// JSON object per line).
pub fn parse_index(text: &str) -> Option<String> {
    text.lines()
        .filter_map(|l| serde_json::from_str::<serde_json::Value>(l).ok())
        .filter(|v| !v.get("yanked").and_then(serde_json::Value::as_bool).unwrap_or(false))
        .filter_map(|v| v.get("vers").and_then(serde_json::Value::as_str).map(str::to_string))
        .filter(|v| !v.contains('-'))
        .filter_map(|v| parse_version(&v).map(|n| (n, v)))
        .max()
        .map(|(_, v)| v)
}

/// The latest version on crates.io.
pub fn fetch_latest_crate(index: &str, timeout: StdDuration) -> Result<String> {
    let mut resp = agent(timeout, 5).get(index).call().with_context(|| format!("Could not reach {index}"))?;
    let status = resp.status().as_u16();
    if status != 200 {
        bail!("{index} answered HTTP {status}");
    }
    let text = resp.body_mut().read_to_string().with_context(|| format!("Could not read {index}"))?;
    parse_index(&text).with_context(|| format!("{index} lists no release"))
}

/// The latest version on GitHub, or on crates.io when GitHub fails in Claude Code cloud.
pub fn latest(timeout: StdDuration) -> Result<String> {
    let github = fetch_latest(&releases_base(), timeout);
    if github.is_err() && crates_fallback() {
        return fetch_latest_crate(&crates_index(), timeout);
    }
    github
}

/// The cached check when it is younger than the TTL (and not from the future).
fn fresh(check: Option<&ReleaseCheck>, now: DateTime<Utc>) -> Option<&ReleaseCheck> {
    check.filter(|c| c.checked_at <= now && now - c.checked_at < Duration::hours(CHECK_TTL_HOURS))
}

/// The check to store after asking (or failing to ask) GitHub: a failure keeps the last answer.
fn record(previous: Option<&ReleaseCheck>, fetched: Option<String>, now: DateTime<Utc>) -> ReleaseCheck {
    ReleaseCheck {
        latest: fetched.or_else(|| previous.and_then(|c| c.latest.clone())),
        checked_at: now,
    }
}

fn notice_from(check: Option<&ReleaseCheck>, current: &str) -> Option<Notice> {
    let latest = check?.latest.as_deref()?;
    is_newer(latest, current).then(|| Notice { current: current.to_string(), latest: latest.to_string() })
}

/// The notice for the running binary, at most one GitHub request a day (3 s timeout, failures
/// are silent). `None` when up to date, unknown, or turned off with `LIBRARIAN_NO_UPDATE_CHECK`.
/// Call it after the command has saved `state.json`: it saves that file itself.
pub fn notice(paths: &LibrarianPaths) -> Option<Notice> {
    if check_disabled() {
        return None;
    }
    let path = paths.state_file();
    let mut state = MachineState::load_or_default(&path).ok()?;
    let now = Utc::now();
    if fresh(state.release_check.as_ref(), now).is_none() {
        let fetched = latest(CHECK_TIMEOUT).ok();
        state.release_check = Some(record(state.release_check.as_ref(), fetched, now));
        let _ = state.save_checks(&path);
    }
    notice_from(state.release_check.as_ref(), CURRENT)
}

/// Ask GitHub now (no cache) and remember the answer for the notice.
pub fn check_now(paths: &LibrarianPaths) -> Result<String> {
    let latest = latest(SELF_UPDATE_TIMEOUT)?;
    let path = paths.state_file();
    if let Ok(mut state) = MachineState::load_or_default(&path) {
        state.release_check = Some(ReleaseCheck { latest: Some(latest.clone()), checked_at: Utc::now() });
        let _ = state.save_checks(&path);
    }
    Ok(latest)
}

const EXE: &str = if cfg!(windows) { "librarian.exe" } else { "librarian" };

/// The folder of the running binary, symlinks resolved. Refuses a development build under
/// `target/debug` or `target/release`, which an installer must not overwrite.
pub fn install_dir() -> Result<PathBuf> {
    let exe = std::env::current_exe().context("Could not find the running librarian binary")?;
    let exe = crate::paths::canonicalize(&exe).unwrap_or(exe);
    let dir = exe.parent().context("The running librarian binary has no folder")?.to_path_buf();
    let names: Vec<String> = dir.components().map(|c| c.as_os_str().to_string_lossy().into_owned()).collect();
    if names.windows(2).any(|w| w[0] == "target" && (w[1] == "debug" || w[1] == "release")) {
        bail!(
            "{} is a development build; install a release with the command in the README instead",
            exe.display()
        );
    }
    Ok(dir)
}

pub fn binary_in(dir: &Path) -> PathBuf {
    dir.join(EXE)
}

fn installer_name() -> &'static str {
    if cfg!(windows) { "the-librarian-installer.ps1" } else { "the-librarian-installer.sh" }
}

/// Install release `version` into `dir` (the dist installer, or `cargo install` when that fails
/// in Claude Code cloud), then check that the binary there reports `version`. When it does not,
/// the binary that was there comes back: nobody may be watching a background update, and a
/// librarian that does not start could not repair itself.
pub fn install(version: &str, dir: &Path) -> Result<()> {
    let exe = binary_in(dir);
    let kept = dir.join(format!(".librarian-previous-{}", std::process::id()));
    // On Windows the running .exe is renamed instead (`run_installer`).
    let keep = cfg!(not(windows)) && std::fs::copy(&exe, &kept).is_ok();
    let result = install_and_check(version, dir);
    if keep {
        if result.is_err() {
            let _ = std::fs::rename(&kept, &exe);
        }
        let _ = std::fs::remove_file(&kept);
    }
    result
}

fn install_and_check(version: &str, dir: &Path) -> Result<()> {
    if let Err(e) = run_dist_installer(version, dir) {
        if !crates_fallback() {
            return Err(e);
        }
        cargo_install(version, dir).with_context(|| format!("The release installer failed too ({e:#})"))?;
    }
    let out = Command::new(binary_in(dir))
        .arg("--version")
        .output()
        .with_context(|| format!("Could not run the new {}", binary_in(dir).display()))?;
    let reported = String::from_utf8_lossy(&out.stdout).trim().to_string();
    if reported != format!("librarian {version}") {
        bail!("The install ran, but {} reports `{reported}` instead of librarian {version}", binary_in(dir).display());
    }
    Ok(())
}

/// `cargo install the-librarian --version <v> --root <dir's parent>`: cargo puts the binary in
/// `<root>/bin`, so `dir` must be a `bin` folder (`~/.cargo/bin` for the installer's copies).
fn cargo_install(version: &str, dir: &Path) -> Result<()> {
    let root = match dir.file_name().and_then(|n| n.to_str()) {
        Some("bin") => dir.parent().context("The bin folder has no parent")?,
        _ => bail!("{} is not a bin folder, so `cargo install` cannot replace librarian there", dir.display()),
    };
    let out = Command::new("cargo")
        .args(["install", CRATE, "--locked", "--quiet", "--force", "--version", version, "--root"])
        .arg(root)
        .output()
        .context("Could not run `cargo install` (is cargo on PATH?)")?;
    if !out.status.success() {
        let text = String::from_utf8_lossy(&out.stderr);
        let last = text.lines().rev().find(|l| !l.trim().is_empty()).unwrap_or_default();
        bail!("`cargo install {CRATE} --version {version}` failed ({}): {last}", out.status);
    }
    Ok(())
}

/// Download release `version`'s dist installer and run it into `dir`.
fn run_dist_installer(version: &str, dir: &Path) -> Result<()> {
    let url = format!("{}/download/v{version}/{}", releases_base(), installer_name());
    // GitHub serves release files from a CDN through a redirect, so this one follows it.
    let mut resp = agent(DOWNLOAD_TIMEOUT, 5).get(&url).call().with_context(|| format!("Could not download {url}"))?;
    match resp.status().as_u16() {
        200 => {}
        404 => bail!("Release {version} has no installer yet (its build may still be running); try again in a few minutes"),
        status => bail!("Downloading {url} failed with HTTP {status}"),
    }
    let script = resp.body_mut().read_to_string().context("Could not read the installer")?;

    let file = std::env::temp_dir().join(format!("librarian-{}-{}", std::process::id(), installer_name()));
    std::fs::write(&file, script).with_context(|| format!("Could not write {}", file.display()))?;
    let result = run_installer(&file, dir);
    let _ = std::fs::remove_file(&file);
    result
}

fn installer_command(file: &Path, dir: &Path) -> Command {
    let mut cmd = if cfg!(windows) {
        let mut c = Command::new("powershell");
        c.args(["-NoProfile", "-NonInteractive", "-ExecutionPolicy", "Bypass", "-File"]).arg(file);
        c
    } else {
        let mut c = Command::new("sh");
        c.arg(file).arg("--quiet");
        c
    };
    cmd.env("THE_LIBRARIAN_UNMANAGED_INSTALL", dir).env("THE_LIBRARIAN_NO_MODIFY_PATH", "1");
    cmd
}

fn installer_failed(out: &std::process::Output) -> anyhow::Error {
    let mut text = String::from_utf8_lossy(&out.stderr).trim().to_string();
    if text.is_empty() {
        text = String::from_utf8_lossy(&out.stdout).trim().to_string();
    }
    anyhow::anyhow!("The installer failed ({}): {text}", out.status)
}

#[cfg(not(windows))]
fn run_installer(file: &Path, dir: &Path) -> Result<()> {
    let out = installer_command(file, dir).output().context("Could not run sh for the installer")?;
    if !out.status.success() {
        return Err(installer_failed(&out));
    }
    Ok(())
}

/// Windows will not overwrite a running .exe but lets it be renamed: move this one aside to
/// `librarian.exe.old` (deleted by the next run), and put it back if the installer fails.
#[cfg(windows)]
fn run_installer(file: &Path, dir: &Path) -> Result<()> {
    let exe = binary_in(dir);
    let old = dir.join("librarian.exe.old");
    let _ = std::fs::remove_file(&old);
    let moved = exe.exists() && std::fs::rename(&exe, &old).is_ok();
    let out = installer_command(file, dir).output().context("Could not run powershell for the installer");
    let failed = match &out {
        Ok(o) if o.status.success() => None,
        Ok(o) => Some(installer_failed(o)),
        Err(e) => Some(anyhow::anyhow!("{e:#}")),
    };
    if let Some(e) = failed {
        if moved && !exe.exists() {
            let _ = std::fs::rename(&old, &exe);
        }
        return Err(e);
    }
    Ok(())
}

/// Delete the `librarian.exe.old` a Windows update leaves next to the binary.
pub fn remove_old_binary() {
    if cfg!(windows)
        && let Ok(exe) = std::env::current_exe()
        && let Some(dir) = exe.parent()
    {
        let _ = std::fs::remove_file(dir.join("librarian.exe.old"));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_the_newest_release_from_the_crates_index() {
        let index = [
            r#"{"name":"the-librarian","vers":"1.6.0","yanked":false}"#,
            r#"{"name":"the-librarian","vers":"1.10.0","yanked":false}"#,
            r#"{"name":"the-librarian","vers":"1.11.0","yanked":true}"#,
            r#"{"name":"the-librarian","vers":"2.0.0-rc.1","yanked":false}"#,
            "not json",
        ]
        .join("\n");
        assert_eq!(parse_index(&index).as_deref(), Some("1.10.0"));
        assert_eq!(parse_index(""), None);
    }

    #[test]
    fn reads_the_version_from_a_tag_or_redirect() {
        assert_eq!(parse_tag("https://github.com/o/r/releases/tag/v1.4.0").as_deref(), Some("1.4.0"));
        assert_eq!(parse_tag("v2.0.1").as_deref(), Some("2.0.1"));
        assert_eq!(parse_tag("1.5.0-rc.1").as_deref(), Some("1.5.0-rc.1"));
        assert_eq!(parse_tag("https://github.com/o/r/releases"), None);
        assert_eq!(parse_tag("v1.4"), None);
    }

    #[test]
    fn compares_versions_numerically() {
        assert!(is_newer("1.10.0", "1.9.9"));
        assert!(is_newer("2.0.0", "1.99.0"));
        assert!(!is_newer("1.4.0", "1.4.0"));
        assert!(!is_newer("1.3.9", "1.4.0"), "a local build ahead of the release");
        assert!(!is_newer("1.4.0-rc.1", "1.4.0"));
        assert!(!is_newer("garbage", "1.4.0"));
    }

    #[test]
    fn reuses_a_check_for_a_day() {
        let now = Utc::now();
        let check = |hours: i64| ReleaseCheck { latest: Some("9.0.0".into()), checked_at: now - Duration::hours(hours) };
        assert!(fresh(Some(&check(1)), now).is_some());
        assert!(fresh(Some(&check(CHECK_TTL_HOURS)), now).is_none());
        assert!(fresh(Some(&check(-1)), now).is_none(), "a clock that went back asks again");
        assert!(fresh(None, now).is_none());
    }

    #[test]
    fn a_failed_check_keeps_the_last_answer_and_waits_a_day() {
        let now = Utc::now();
        let old = ReleaseCheck { latest: Some("1.5.0".into()), checked_at: now - Duration::hours(30) };
        let kept = record(Some(&old), None, now);
        assert_eq!(kept.latest.as_deref(), Some("1.5.0"));
        assert_eq!(kept.checked_at, now);
        assert_eq!(record(Some(&old), Some("1.6.0".into()), now).latest.as_deref(), Some("1.6.0"));
        assert_eq!(record(None, None, now).latest, None);
    }

    #[test]
    fn notices_only_a_newer_release() {
        let at = |v: &str| ReleaseCheck { latest: Some(v.into()), checked_at: Utc::now() };
        assert_eq!(
            notice_from(Some(&at("1.5.0")), "1.4.0"),
            Some(Notice { current: "1.4.0".into(), latest: "1.5.0".into() })
        );
        assert_eq!(notice_from(Some(&at("1.4.0")), "1.4.0"), None);
        assert_eq!(notice_from(Some(&ReleaseCheck { latest: None, checked_at: Utc::now() }), "1.4.0"), None);
        assert_eq!(notice_from(None, "1.4.0"), None);
    }
}
