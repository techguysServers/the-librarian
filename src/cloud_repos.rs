//! Each repo's own cloud setup: `scripts/cloud-setup.sh`.
//!
//! The environment's setup script is one box per environment, edited by hand, so a repo keeps what
//! it needs (packages, a first build) in a script of its own, changed in a pull request like any
//! other file. `cloud setup` runs those scripts, all at the same time. Claude Code then caches the
//! environment for about two days and does not look at the repos when it reuses the cache, so
//! `cloud session` compares each script and the repo's lockfiles with what last succeeded and
//! starts the ones that changed again.

use anyhow::{Context, Result, bail};
use serde::Serialize;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::Instant;

use crate::paths::LibrarianPaths;

/// The script, relative to the repo.
pub const SCRIPT: &str = "scripts/cloud-setup.sh";
/// The hash of the last successful run, in the repo's git folder: a repo cloned again has lost
/// its packages, and loses this with them.
const STAMP: &str = "librarian-cloud-setup";
/// Files that say which packages a repo needs. A change to one runs the script again.
const LOCKFILES: &[&str] = &[
    "Cargo.lock",
    "Gemfile.lock",
    "Pipfile.lock",
    "bun.lock",
    "bun.lockb",
    "composer.lock",
    "go.sum",
    "npm-shrinkwrap.json",
    "package-lock.json",
    "pnpm-lock.yaml",
    "poetry.lock",
    "requirements.txt",
    "uv.lock",
    "yarn.lock",
];
/// How much of a failed script's output is shown.
const TAIL_LINES: usize = 20;

/// A repo with a setup script.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Repo {
    pub name: String,
    pub dir: PathBuf,
    stamp: PathBuf,
    hash: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Outcome {
    /// Nothing changed since the last successful run.
    Unchanged,
    Done,
    Failed,
}

#[derive(Debug, Serialize)]
pub struct RepoRun {
    pub repo: String,
    pub outcome: Outcome,
    pub seconds: f64,
    pub log: String,
    /// The end of the output of a script that failed.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
}

impl Repo {
    pub fn changed(&self) -> bool {
        fs::read_to_string(&self.stamp).map_or(true, |s| s.trim() != self.hash)
    }

    fn open(dir: &Path) -> Result<Option<Repo>> {
        let script = dir.join(SCRIPT);
        if !crate::git::is_repo(dir) || !script.is_file() {
            return Ok(None);
        }
        let tracked = crate::git::run_in(dir, &["ls-files", "-z"])?;
        let mut files = vec![(SCRIPT.to_string(), fs::read(&script)?)];
        for file in tracked.split('\0') {
            if LOCKFILES.contains(&file.rsplit('/').next().unwrap_or(file))
                && let Ok(content) = fs::read(dir.join(file))
            {
                files.push((file.to_string(), content));
            }
        }
        let git_dir = dir.join(crate::git::run_in(dir, &["rev-parse", "--git-dir"])?);
        Ok(Some(Repo {
            name: dir.file_name().map_or_else(|| "repo".into(), |n| n.to_string_lossy().into_owned()),
            dir: dir.to_path_buf(),
            stamp: git_dir.join(STAMP),
            hash: crate::hash::hash_entries(files.iter().map(|(p, c)| (p.as_str(), c.as_slice()))),
        }))
    }

    fn run(&self, logs: &Path, without_env: &[&str]) -> RepoRun {
        let log = logs.join(format!("{}.log", self.name));
        let start = Instant::now();
        let result = self.run_script(&log, without_env);
        RepoRun {
            repo: self.name.clone(),
            outcome: if result.is_ok() { Outcome::Done } else { Outcome::Failed },
            seconds: (start.elapsed().as_secs_f64() * 10.0).round() / 10.0,
            log: log.display().to_string(),
            error: result.err().map(|e| format!("{e:#}")),
        }
    }

    fn run_script(&self, log: &Path, without_env: &[&str]) -> Result<()> {
        let _ = fs::remove_file(&self.stamp);
        let out = fs::File::create(log).with_context(|| format!("Could not write {}", log.display()))?;
        let mut cmd = Command::new("bash");
        cmd.arg(SCRIPT).current_dir(&self.dir).stdin(Stdio::null()).stdout(out.try_clone()?).stderr(out);
        for name in without_env {
            cmd.env_remove(name);
        }
        let status = cmd.status().context("Could not run bash")?;
        if !status.success() {
            let bytes = fs::read(log).unwrap_or_default();
            let text = String::from_utf8_lossy(&bytes);
            let lines: Vec<&str> = text.lines().collect();
            bail!("{SCRIPT} failed ({status})\n{}", lines[lines.len().saturating_sub(TAIL_LINES)..].join("\n"));
        }
        fs::write(&self.stamp, &self.hash).with_context(|| format!("Could not write {}", self.stamp.display()))
    }
}

/// The repos with a setup script: `cwd` when it is inside a repo, else the repos directly in it
/// (a cloud session with several repos starts in the folder that holds them).
pub fn find(cwd: &Path) -> Result<Vec<Repo>> {
    if let Ok(top) = crate::git::run_in(cwd, &["rev-parse", "--show-toplevel"]) {
        return Ok(Repo::open(Path::new(&top))?.into_iter().collect());
    }
    let mut dirs: Vec<PathBuf> = fs::read_dir(cwd)
        .with_context(|| format!("Could not read {}", cwd.display()))?
        .filter_map(|e| e.ok().map(|e| e.path()))
        .filter(|p| p.is_dir())
        .collect();
    dirs.sort();
    let mut repos = Vec::new();
    for dir in dirs {
        repos.extend(Repo::open(&dir)?);
    }
    Ok(repos)
}

/// Run the scripts of the repos that changed, all at the same time, and wait for them.
/// `without_env` names the variables they must not see (librarian's tokens).
pub fn run(paths: &LibrarianPaths, repos: &[Repo], without_env: &[&str]) -> Result<Vec<RepoRun>> {
    let logs = logs_dir(paths);
    fs::create_dir_all(&logs).with_context(|| format!("Could not create {}", logs.display()))?;
    Ok(std::thread::scope(|scope| {
        let running: Vec<_> = repos
            .iter()
            .map(|repo| {
                let logs = &logs;
                scope.spawn(move || {
                    if repo.changed() {
                        return repo.run(logs, without_env);
                    }
                    RepoRun {
                        repo: repo.name.clone(),
                        outcome: Outcome::Unchanged,
                        seconds: 0.0,
                        log: logs.join(format!("{}.log", repo.name)).display().to_string(),
                        error: None,
                    }
                })
            })
            .collect();
        running.into_iter().map(|t| t.join().expect("a setup script's thread panicked")).collect()
    }))
}

pub fn logs_dir(paths: &LibrarianPaths) -> PathBuf {
    paths.data_dir.join("cloud-repos")
}

/// Start `librarian cloud repos` and leave it running: a SessionStart hook must not hold the
/// session back while packages install. Its output goes to the returned file.
pub fn start_in_background(paths: &LibrarianPaths, cwd: &Path, without_env: &[&str]) -> Result<PathBuf> {
    let logs = logs_dir(paths);
    fs::create_dir_all(&logs).with_context(|| format!("Could not create {}", logs.display()))?;
    let summary = logs.join("summary.log");
    let out = fs::File::create(&summary).with_context(|| format!("Could not write {}", summary.display()))?;
    let mut cmd = Command::new(std::env::current_exe().context("Could not find the running librarian binary")?);
    cmd.args(["cloud", "repos"]).current_dir(cwd).stdin(Stdio::null()).stdout(out.try_clone()?).stderr(out);
    for name in without_env {
        cmd.env_remove(name);
    }
    // Its own process group, so it outlives the hook.
    #[cfg(unix)]
    std::os::unix::process::CommandExt::process_group(&mut cmd, 0);
    cmd.spawn().context("Could not start `librarian cloud repos`")?;
    Ok(summary)
}
