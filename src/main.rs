use anyhow::{Context, Result, bail};
use chrono::Utc;
use clap::Parser;
use colored::Colorize;
use serde::Serialize;
use std::collections::BTreeSet;
use std::fs;
use std::path::Path;
use std::process::ExitCode;

use the_librarian::changes::compare_locks;
use the_librarian::cli::{Cli, Commands, WorktreeAction};
use the_librarian::config::{
    ArtifactKind, BUILTIN_SOURCE, Config, SourceConfig, Target, infer_source_name, normalize_repo_url, starter_toml,
};
use the_librarian::doctor::{Severity, run_doctor};
use the_librarian::frontmatter::parse_markdown;
use the_librarian::lock::Lockfile;
use the_librarian::paths::{LibrarianPaths, canonicalize, looks_like_local_path};
use the_librarian::refs::{RefContext, rewrite_refs};
use the_librarian::state::MachineState;
use the_librarian::status::RemoteCheck;
use the_librarian::sync::{SyncOptions, SyncReport};
use the_librarian::{builtin, claude_settings, explain, git, output, scaffold, stats, status, sync, worktree};

fn main() -> ExitCode {
    match run() {
        Ok(code) => code,
        Err(err) => {
            eprintln!("{} {:#}", "error:".red().bold(), err);
            if output::is_permission_error(&err) {
                eprintln!("{} {}", "hint:".cyan().bold(), output::PERMISSION_HINT);
            }
            ExitCode::FAILURE
        }
    }
}

fn run() -> Result<ExitCode> {
    let cli = Cli::parse();
    let paths = LibrarianPaths::detect()?;

    match cli.command {
        Commands::Init { force, remote, no_git } => cmd_init(&paths, force, remote.as_deref(), no_git),
        Commands::Status { remote, remote_ttl, all, check, quiet, warn, json } => {
            if warn {
                return Ok(cmd_status_warn(&paths, remote, remote_ttl.as_deref()));
            }
            cmd_status(&paths, remote, remote_ttl.as_deref(), all, check, quiet, json)
        }
        Commands::Save { message, no_push, json } => cmd_save(&paths, message.as_deref(), no_push, json),
        Commands::Sync { dry_run, force, json } => {
            cmd_sync(&paths, None, SyncOptions { dry_run, force }, json)
        }
        Commands::Update { sources, dry_run, force, json } => {
            cmd_sync(&paths, Some(sources), SyncOptions { dry_run, force }, json)
        }
        Commands::Diff { sources, patch, json } => cmd_diff(&paths, sources, patch, json),
        Commands::Add {
            repo,
            name,
            git_ref,
            local,
            plugins,
            skills,
            targets,
            no_commands,
            no_rules,
            dry_run,
            force,
            json,
        } => {
            let source = build_source(&paths, repo, name, git_ref, local, plugins, skills, targets, !no_commands, !no_rules)?;
            cmd_add(&paths, source, SyncOptions { dry_run, force }, json)
        }
        Commands::Remove { name, dry_run, force, json } => {
            cmd_remove(&paths, &name, SyncOptions { dry_run, force }, json)
        }
        Commands::New { kind, name, description, from, source, sync, json } => {
            cmd_new(&paths, kind, &name, description.as_deref(), from.as_deref(), &source, sync, json)
        }
        Commands::Adopt { names, from, kind, source, dry_run, force, json } => {
            cmd_adopt(&paths, &names, from, kind, &source, SyncOptions { dry_run, force }, json)
        }
        Commands::Doctor { remote, strict, json } => cmd_doctor(&paths, remote, strict, json),
        Commands::Explain { name, days, json } => cmd_explain(&paths, &name, days, json),
        Commands::Stats { days, json } => cmd_stats(&paths, days, json),
        Commands::Rules { target } => cmd_rules(&paths, target),
        Commands::ClaudeSettings { apply, json } => cmd_claude_settings(&paths, apply, json),
        Commands::Worktree { action } => cmd_worktree(&paths, action),
    }
}

fn print_json<T: Serialize>(value: &T) -> Result<()> {
    println!("{}", serde_json::to_string_pretty(value)?);
    Ok(())
}

fn load_config(paths: &LibrarianPaths) -> Result<Config> {
    let mut config = Config::load(&paths.config_file())?;
    warn_unknown_keys(paths);
    add_builtin_source(paths, &mut config)?;
    Ok(config)
}

/// Keys of librarian.toml the Librarian ignores, on stderr once per run (a typo such as
/// `plugin` for `plugins` changes what gets installed). `doctor` reports them as findings.
fn warn_unknown_keys(paths: &LibrarianPaths) {
    static WARNED: std::sync::Once = std::sync::Once::new();
    WARNED.call_once(|| {
        for k in the_librarian::config::unknown_keys_in(&paths.config_file()) {
            eprintln!("{} librarian.toml: {}; {}", "warn:".yellow().bold(), k.message(), k.hint());
        }
    });
}

fn load_config_or_default(paths: &LibrarianPaths) -> Result<Config> {
    if paths.config_file().exists() {
        load_config(paths)
    } else {
        let mut config = Config::default();
        add_builtin_source(paths, &mut config)?;
        Ok(config)
    }
}

/// Add the built-in `librarian` source (the skill this binary carries) to the in-memory config.
/// An old `[[sources]]` entry named `librarian` pointing at a clone is dropped here and removed
/// from the file by the next command that writes it; a git source with that name is refused.
fn add_builtin_source(paths: &LibrarianPaths, config: &mut Config) -> Result<()> {
    if let Some(i) = config.sources.iter().position(|s| s.name == BUILTIN_SOURCE) {
        if !config.sources[i].is_local() {
            bail!(
                "The source name `{BUILTIN_SOURCE}` is reserved for the built-in librarian skill; rename that source in {}",
                paths.config_file().display()
            );
        }
        config.sources.remove(i);
    }
    match builtin::materialize(paths) {
        Ok(()) => config.sources.push(builtin::source(paths)),
        Err(e) => eprintln!("{} could not write the built-in `librarian` skill: {e:#}", "warn:".yellow().bold()),
    }
    Ok(())
}

/// The lockfile, plus the built-in source's entry (which is never written to it).
fn load_lock(paths: &LibrarianPaths) -> Result<Lockfile> {
    let mut lock = Lockfile::load_or_default(&paths.lock_file())?;
    builtin::add_to_lock(paths, &mut lock)?;
    Ok(lock)
}

/// Remove an old `librarian` source entry (from before the skill was built in) from
/// librarian.toml. Run by the commands that change files: init, sync, update.
fn remove_legacy_librarian_source(paths: &LibrarianPaths) -> Result<()> {
    let Ok(raw) = Config::load(&paths.config_file()) else {
        return Ok(());
    };
    if raw.sources.iter().any(|s| s.name == BUILTIN_SOURCE && s.is_local()) {
        raw.save(&paths.config_file())?; // save never writes the built-in source
        eprintln!(
            "Removed the `{BUILTIN_SOURCE}` source from librarian.toml: the librarian skill now comes with the binary."
        );
    }
    Ok(())
}

fn dir_is_empty(dir: &Path) -> bool {
    fs::read_dir(dir).map(|mut d| d.next().is_none()).unwrap_or(true)
}


fn cmd_init(paths: &LibrarianPaths, force: bool, remote: Option<&str>, no_git: bool) -> Result<ExitCode> {
    let config_path = paths.config_file();
    let dir = &paths.config_dir;

    // New machine: bring back an existing config repo and install everything in it.
    if let Some(url) = remote
        && !config_path.exists()
        && dir_is_empty(dir)
    {
        git::clone(url, dir)?;
        if config_path.exists() {
            println!("Cloned your config from {url} into {}", dir.display());
            remove_legacy_librarian_source(paths)?;
            return cmd_sync(paths, None, SyncOptions::default(), false);
        }
        println!("Cloned {url} (no librarian.toml in it yet); setting it up.");
    }

    let fresh = !config_path.exists() || force;
    if !fresh && remote.is_none() {
        bail!(
            "{} already exists (pass --force to overwrite, or --remote <url> to connect it to a git remote)",
            config_path.display()
        );
    }
    fs::create_dir_all(dir).with_context(|| format!("Failed to create {}", dir.display()))?;
    if fresh {
        fs::write(&config_path, starter_toml()).with_context(|| format!("Failed to write {}", config_path.display()))?;
        println!("Created {}", config_path.display());
    }

    if !no_git && !git::is_repo(dir) {
        git::run_in(dir, &["init", "-q"])?;
        // Store and check out personal content with \n endings on every OS.
        let attrs = dir.join(".gitattributes");
        if !attrs.exists() {
            fs::write(&attrs, "* text=auto eol=lf\n").with_context(|| format!("Failed to write {}", attrs.display()))?;
        }
        println!("Made {} a git repo: `librarian save` commits (and pushes) your skills.", dir.display());
    }
    if let Some(url) = remote
        && git::is_repo(dir)
    {
        if git::run_in(dir, &["remote", "get-url", "origin"]).is_err() {
            git::run_in(dir, &["remote", "add", "origin", url])?;
            println!("Added remote origin {url}");
        } else {
            println!("Remote origin already set (`git -C {} remote -v`); left as is.", dir.display());
        }
    }

    let mut code = ExitCode::SUCCESS;
    if fresh {
        let config = load_config(paths)?;
        let mut lock = load_lock(paths)?;
        let mut state = MachineState::load_or_default(&paths.state_file())?;
        let report = resolve_and_sync(paths, &config, &mut lock, &mut state, None, SyncOptions::default())?;
        lock.save(&paths.lock_file())?;
        state.save(&paths.state_file())?;
        code = sync_exit_code(Some(&report));
        println!("Installed the `librarian` skill: ask any agent to create, copy or save a skill.");
    }

    println!("\nNext:");
    println!("  librarian add anthropics/skills --name anthropic --plugin example-skills   # a marketplace (any repo works, --skill picks single ones)");
    println!("  librarian new skill my-first-skill -d \"What it does and when to use it\"");
    println!("  librarian save                                                             # commit (and push) your config");
    if remote.is_none() {
        println!("  librarian init --remote <your private repo URL>                            # back it up / use it on other machines");
    }
    println!("\nOptional, for Claude Code: a SessionStart hook that warns when something is stale, and settings so");
    println!("librarian works under its Bash sandbox without a prompt on every call:");
    println!("  librarian claude-settings           # show what it would add to ~/.claude/settings.json");
    println!("  librarian claude-settings --apply   # add it (only adds; backs the file up first)");
    Ok(code)
}

fn resolve_remote_check(remote: bool, remote_ttl: Option<&str>) -> Result<RemoteCheck> {
    if remote {
        return Ok(RemoteCheck::Always);
    }
    match remote_ttl {
        Some(raw) => Ok(RemoteCheck::Ttl(status::parse_duration(raw)?)),
        None => Ok(RemoteCheck::Off),
    }
}

fn cmd_status(
    paths: &LibrarianPaths,
    remote: bool,
    remote_ttl: Option<&str>,
    all: bool,
    check: bool,
    quiet: bool,
    json: bool,
) -> Result<ExitCode> {
    let remote_mode = resolve_remote_check(remote, remote_ttl)?;
    let config = load_config(paths)?;
    let lock = load_lock(paths)?;
    let mut state = MachineState::load_or_default(&paths.state_file())?;

    let (report, cache_dirty) =
        status::build_status_with_remote(paths, &config, &lock, &mut state, remote_mode, all)?;
    if cache_dirty {
        state.save(&paths.state_file())?;
    }
    let problems = report.problems();
    if json {
        let mut value = serde_json::to_value(&report)?;
        value["problems"] = serde_json::to_value(&problems)?;
        print_json(&value)?;
    } else if !(check && quiet) {
        output::print_status(&report);
    }

    if !check {
        return Ok(ExitCode::SUCCESS);
    }
    if problems.is_empty() {
        if !quiet && !json {
            println!("\n{} nothing needs attention.", "ok".green().bold());
        }
        return Ok(ExitCode::SUCCESS);
    }
    if !json {
        eprintln!("{} {} problem(s):", "librarian:".yellow().bold(), problems.len());
        for p in &problems {
            eprintln!("  - {p}");
        }
    }
    Ok(ExitCode::from(1))
}

/// `status --warn`: one line for a SessionStart hook, never a failing exit code.
fn cmd_status_warn(paths: &LibrarianPaths, remote: bool, remote_ttl: Option<&str>) -> ExitCode {
    let result = (|| -> Result<Vec<String>> {
        let remote_mode = resolve_remote_check(remote, remote_ttl)?;
        let config = load_config(paths)?;
        let lock = load_lock(paths)?;
        let mut state = MachineState::load_or_default(&paths.state_file())?;
        let (report, cache_dirty) = status::build_status_with_remote(
            paths,
            &config,
            &lock,
            &mut state,
            remote_mode,
            false,
        )?;
        if cache_dirty {
            let _ = state.save(&paths.state_file());
        }
        Ok(report.problems())
    })();
    match result {
        Ok(problems) if problems.is_empty() => {}
        Ok(problems) => {
            let shown: Vec<&str> = problems.iter().take(3).map(String::as_str).collect();
            let more = problems.len().saturating_sub(shown.len());
            let tail = if more > 0 { format!("; and {more} more") } else { String::new() };
            println!(
                "librarian: {} skill problem(s): {}{tail}. Run `librarian doctor` for fixes.",
                problems.len(),
                shown.join("; ")
            );
        }
        Err(e) => println!("librarian: could not check skills ({e:#})"),
    }
    ExitCode::SUCCESS
}

#[derive(Serialize)]
struct Saved {
    sync: SyncReport,
    changed: Vec<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    commit: Option<String>,
    pushed: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    push_error: Option<String>,
}

fn cmd_save(paths: &LibrarianPaths, message: Option<&str>, no_push: bool, json: bool) -> Result<ExitCode> {
    let dir = &paths.config_dir;
    if !git::is_repo(dir) {
        bail!(
            "{} is not a git repo yet. Run `librarian init --remote <your private repo URL>` (sets up git and the remote) or `git -C {} init`, then `librarian save` again.",
            dir.display(),
            dir.display()
        );
    }
    let config = load_config(paths)?;
    let mut lock = load_lock(paths)?;
    let mut state = MachineState::load_or_default(&paths.state_file())?;
    let opts = SyncOptions::default();
    let mut report = resolve_and_sync(paths, &config, &mut lock, &mut state, None, opts)?;
    report.claude_settings = claude_settings::nudge(paths, &config);
    lock.save(&paths.lock_file())?;
    state.save(&paths.state_file())?;

    git::run_in(dir, &["add", "-A"])?;
    let porcelain = git::run_in(dir, &["status", "--porcelain"])?;
    let changed: Vec<String> = porcelain
        .lines()
        .filter_map(|l| l.get(3..))
        .map(|p| p.trim_matches('"').to_string())
        .collect();

    let mut commit = None;
    if !changed.is_empty() {
        let msg = match message {
            Some(m) => m.to_string(),
            None => default_save_message(&changed),
        };
        git::run_in(dir, &["commit", "-q", "-m", &msg])?;
        commit = Some(git::run_in(dir, &["rev-parse", "--short", "HEAD"])?);
    }

    let has_remote = !git::run_in(dir, &["remote"])?.trim().is_empty();
    let (mut pushed, mut push_error) = (false, None);
    if has_remote && !no_push {
        match git::run_in(dir, &["push", "-q", "-u", "origin", "HEAD"]) {
            Ok(_) => pushed = true,
            Err(e) => push_error = Some(format!("{e:#}")),
        }
    }

    let code = if push_error.is_some() { ExitCode::FAILURE } else { sync_exit_code(Some(&report)) };
    if json {
        print_json(&Saved { sync: report, changed, commit, pushed, push_error })?;
        return Ok(code);
    }
    output::print_sync_report(&report);
    match &commit {
        Some(c) => println!("{} {} file(s) in {} ({c})", "Committed".green().bold(), changed.len(), dir.display()),
        None => println!("Nothing new to commit in {}.", dir.display()),
    }
    if pushed {
        println!("{} to origin.", "Pushed".green().bold());
    } else if let Some(e) = &push_error {
        eprintln!("{} committed locally, but the push failed: {e}", "error:".red().bold());
    } else if !has_remote {
        println!("No remote yet: `librarian init --remote <url>` backs it up and lets other machines clone it.");
    }
    Ok(code)
}

/// "Save personal: skills/deploy-notes, rules/no-em-dash" from changed paths.
fn default_save_message(changed: &[String]) -> String {
    let mut items: Vec<String> = changed
        .iter()
        .map(|p| {
            let parts: Vec<&str> = p.split('/').collect();
            match parts.as_slice() {
                [_, kind @ ("skills" | "commands" | "rules"), name, ..] => {
                    format!("{kind}/{}", name.trim_end_matches(".md"))
                }
                _ => p.clone(),
            }
        })
        .collect();
    items.dedup();
    let n = items.len();
    let mut list = items.into_iter().take(5).collect::<Vec<_>>().join(", ");
    if n > 5 {
        list.push_str(&format!(" and {} more", n - 5));
    }
    format!("librarian save: {list}")
}

/// `sync` (update = None) or `update` (Some(source names), empty = all).
fn cmd_sync(
    paths: &LibrarianPaths,
    update: Option<Vec<String>>,
    opts: SyncOptions,
    json: bool,
) -> Result<ExitCode> {
    if !opts.dry_run {
        remove_legacy_librarian_source(paths)?;
    }
    let config = load_config(paths)?;
    let filter = match &update {
        Some(names) => {
            check_source_names(&config, names)?;
            Some(names.iter().cloned().collect::<BTreeSet<String>>())
        }
        None => None,
    };
    let mut lock = load_lock(paths)?;
    let mut state = MachineState::load_or_default(&paths.state_file())?;
    let mut report = resolve_and_sync(paths, &config, &mut lock, &mut state, filter.as_ref(), opts)?;
    report.claude_settings = claude_settings::nudge(paths, &config);
    finish(paths, None, &lock, &state, &report, opts, json)
}

fn check_source_names(config: &Config, names: &[String]) -> Result<()> {
    for name in names {
        if !config.sources.iter().any(|s| s.name == *name) {
            bail!("Unknown source '{}' in librarian.toml", name);
        }
    }
    Ok(())
}

fn resolve_and_sync(
    paths: &LibrarianPaths,
    config: &Config,
    lock: &mut Lockfile,
    state: &mut MachineState,
    filter: Option<&BTreeSet<String>>,
    opts: SyncOptions,
) -> Result<SyncReport> {
    let before = lock.clone();
    let warnings = sync::resolve_sources(paths, config, lock, filter)?;
    let now = Utc::now();
    for src in config.sources.iter().filter(|s| !s.is_local()) {
        let refreshed = filter.is_some_and(|f| f.is_empty() || f.contains(&src.name))
            || !before.sources.contains_key(&src.name);
        if refreshed && let Some(locked) = lock.sources.get(&src.name) {
            state.set_remote_commit(&src.name, &src.repo, src.git_ref.as_deref(), &locked.commit, now);
        }
    }
    let mut report = sync::run_sync(paths, config, lock, state, opts)?;
    report.warnings.extend(warnings);
    report.changes = compare_locks(paths, config, &before, lock, false);
    Ok(report)
}

/// Save what changed (unless dry-run) and print the report.
fn finish(
    paths: &LibrarianPaths,
    config: Option<&Config>,
    lock: &Lockfile,
    state: &MachineState,
    report: &SyncReport,
    opts: SyncOptions,
    json: bool,
) -> Result<ExitCode> {
    if !opts.dry_run {
        if let Some(config) = config {
            config.save(&paths.config_file())?;
        }
        lock.save(&paths.lock_file())?;
        state.save(&paths.state_file())?;
    }
    if json {
        print_json(report)?;
    } else {
        output::print_sync_report(report);
    }
    Ok(sync_exit_code(Some(report)))
}

/// Exit code 2 when a sync left something alone (an edited or unmanaged copy), so scripts and
/// agents notice even though nothing failed.
fn sync_exit_code(report: Option<&SyncReport>) -> ExitCode {
    match report.map(|r| r.skipped()).unwrap_or(0) {
        0 => ExitCode::SUCCESS,
        n => {
            eprintln!(
                "{} {n} item(s) skipped because a copy was edited or is not managed (exit code 2). `librarian doctor` says how to resolve each.",
                "librarian:".yellow().bold()
            );
            ExitCode::from(2)
        }
    }
}

fn cmd_diff(paths: &LibrarianPaths, sources: Vec<String>, patch: bool, json: bool) -> Result<ExitCode> {
    let config = load_config(paths)?;
    check_source_names(&config, &sources)?;
    let lock = load_lock(paths)?;
    let filter: BTreeSet<String> = sources.into_iter().collect();

    let mut preview = lock.clone();
    let resolved = sync::resolve_sources(paths, &config, &mut preview, Some(&filter));
    // Put the cached clones back on their locked commits whatever happened.
    for src in config.sources.iter().filter(|s| !s.is_local()) {
        if let Some(locked) = lock.sources.get(&src.name) {
            git::checkout_commit(&paths.source_dir(src), &locked.commit)?;
        }
    }
    let warnings = resolved?;
    let changes = compare_locks(paths, &config, &lock, &preview, patch);

    if json {
        print_json(&changes)?;
        return Ok(ExitCode::SUCCESS);
    }
    for w in &warnings {
        eprintln!("{} {}", "warn:".yellow().bold(), w);
    }
    if changes.is_empty() {
        println!("Everything is at the latest upstream commit.");
    } else {
        output::print_changes(&changes);
        println!("Run `librarian update` to install these changes.");
    }
    Ok(ExitCode::SUCCESS)
}

#[allow(clippy::too_many_arguments)]
fn build_source(
    paths: &LibrarianPaths,
    repo: String,
    name: Option<String>,
    git_ref: Option<String>,
    local: bool,
    plugins: Vec<String>,
    skills: Vec<String>,
    targets: Option<Vec<Target>>,
    commands: bool,
    rules: bool,
) -> Result<SourceConfig> {
    let expanded = paths.resolve_user_path(&repo);
    let looks_local = local || looks_like_local_path(&repo);
    let (repo_url, path) = if local {
        if !expanded.is_dir() {
            bail!("{} is not a directory", expanded.display());
        }
        (String::new(), Some(canonicalize(&expanded)?.to_string_lossy().to_string()))
    } else if looks_local {
        let abs = canonicalize(&expanded)
            .map_err(|_| anyhow::anyhow!("{} does not exist", expanded.display()))?;
        if !abs.join(".git").exists() {
            bail!(
                "{} is not a git repository. Pass --local to read it as-is (no pinning), or `git init` it.",
                abs.display()
            );
        }
        (abs.to_string_lossy().to_string(), None)
    } else {
        (normalize_repo_url(&repo), None)
    };
    let source_name = name.unwrap_or_else(|| {
        infer_source_name(path.as_deref().unwrap_or(&repo_url))
    });
    Ok(SourceConfig {
        name: source_name,
        repo: repo_url,
        path,
        git_ref,
        plugins,
        skills,
        targets,
        commands,
        rules,
    })
}

fn cmd_add(paths: &LibrarianPaths, source: SourceConfig, opts: SyncOptions, json: bool) -> Result<ExitCode> {
    if source.name == BUILTIN_SOURCE {
        bail!("The source name `{BUILTIN_SOURCE}` is reserved for the built-in librarian skill; pass --name <other>");
    }
    let mut config = load_config_or_default(paths)?;
    let name = source.name.clone();
    sync::add_source_to_config(&mut config, source)?;

    let mut lock = load_lock(paths)?;
    let mut state = MachineState::load_or_default(&paths.state_file())?;
    let filter = BTreeSet::from([name]);
    let report = resolve_and_sync(paths, &config, &mut lock, &mut state, Some(&filter), opts)?;
    finish(paths, Some(&config), &lock, &state, &report, opts, json)
}

fn cmd_remove(paths: &LibrarianPaths, name: &str, opts: SyncOptions, json: bool) -> Result<ExitCode> {
    if name == BUILTIN_SOURCE {
        bail!("The `{BUILTIN_SOURCE}` skill comes with the binary and cannot be removed; leave a CLI out of `[defaults] targets` to skip it there");
    }
    let mut config = load_config(paths)?;
    if !sync::remove_source_from_config(&mut config, name) {
        bail!("Source '{}' not found in {}", name, paths.config_file().display());
    }
    let mut lock = load_lock(paths)?;
    lock.sources.remove(name);
    let mut state = MachineState::load_or_default(&paths.state_file())?;
    let report = sync::run_sync(paths, &config, &lock, &mut state, opts)?;
    finish(paths, Some(&config), &lock, &state, &report, opts, json)
}

#[derive(Serialize)]
struct Created<'a> {
    kind: ArtifactKind,
    name: &'a str,
    source: &'a str,
    file: &'a Path,
    #[serde(skip_serializing_if = "Option::is_none")]
    from: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    forked_from: Option<String>,
    targets: Vec<Target>,
    #[serde(skip_serializing_if = "Option::is_none")]
    sync: Option<SyncReport>,
}

#[allow(clippy::too_many_arguments)]
fn cmd_new(
    paths: &LibrarianPaths,
    kind: ArtifactKind,
    name: &str,
    description: Option<&str>,
    from: Option<&str>,
    source: &str,
    sync_now: bool,
    json: bool,
) -> Result<ExitCode> {
    let mut config = load_config_or_default(paths)?;
    scaffold::validate_name(name)?;
    // Fail before writing anything when another source already provides this name.
    let lock_now = load_lock(paths)?;
    if let Some((other, _)) = lock_now.sources.iter().find(|(src, l)| {
        src.as_str() != source && l.artifacts.iter().any(|a| a.kind == kind && a.name == name)
    }) {
        bail!("Source '{other}' already provides {kind} '{name}'; pick another name (two sources cannot install the same name)");
    }
    let origin = match from {
        Some(q) => Some(the_librarian::fork::find_origin(paths, &config, &lock_now, kind, q)?),
        None => None,
    };
    let dir = scaffold::ensure_local_source(paths, &mut config, source, false)?;
    let file = match &origin {
        Some(o) => the_librarian::fork::fork(o, &dir, kind, name, description)?,
        None => scaffold::create(&dir, kind, name, description)?,
    };
    config.save(&paths.config_file())?;
    let targets = config
        .sources
        .iter()
        .find(|s| s.name == source)
        .map(|s| s.effective_targets(&config.defaults).to_vec())
        .unwrap_or_default();

    let report = if sync_now {
        let mut lock = load_lock(paths)?;
        let mut state = MachineState::load_or_default(&paths.state_file())?;
        let opts = SyncOptions::default();
        let report = resolve_and_sync(paths, &config, &mut lock, &mut state, None, opts)?;
        lock.save(&paths.lock_file())?;
        state.save(&paths.state_file())?;
        Some(report)
    } else {
        None
    };

    if json {
        let code = sync_exit_code(report.as_ref());
        print_json(&Created {
            kind,
            name,
            source,
            file: &file,
            from: origin.as_ref().map(|o| o.label.clone()),
            forked_from: origin.as_ref().and_then(|o| o.tracked.clone()),
            targets,
            sync: report,
        })?;
        return Ok(code);
    }
    match &origin {
        Some(o) => println!("{} {kind} {} in source '{source}' from {}", "Copied".green().bold(), file.display(), o.label),
        None => println!("{} {kind} {} in source '{source}'", "Created".green().bold(), file.display()),
    }
    let code = sync_exit_code(report.as_ref());
    match report {
        Some(r) => output::print_sync_report(&r),
        None => {
            let list: Vec<&str> = targets.iter().map(|t| t.as_str()).collect();
            println!("Edit it, then run `librarian sync` to install it for: {}", list.join(", "));
            if kind == ArtifactKind::Rule {
                println!("(Cursor has no global rules file: `librarian rules` prints the text for Settings > Rules.)");
            }
        }
    }
    Ok(code)
}

#[derive(Serialize)]
struct Adopted {
    adopted: Vec<AdoptedItem>,
    #[serde(skip_serializing_if = "Option::is_none")]
    sync: Option<SyncReport>,
}

#[derive(Serialize)]
struct AdoptedItem {
    name: String,
    candidate: scaffold::AdoptCandidate,
    into: std::path::PathBuf,
}

fn cmd_adopt(
    paths: &LibrarianPaths,
    names: &[String],
    from: Option<Target>,
    kind: Option<ArtifactKind>,
    source: &str,
    opts: SyncOptions,
    json: bool,
) -> Result<ExitCode> {
    let mut config = load_config_or_default(paths)?;
    let mut state = MachineState::load_or_default(&paths.state_file())?;
    let dir = scaffold::ensure_local_source(paths, &mut config, source, opts.dry_run)?;

    // Check every name before copying anything.
    let mut items = Vec::new();
    for name in names {
        let candidates = scaffold::find_candidates(paths, name, kind, from);
        let chosen = scaffold::choose_candidate(name, &candidates)?;
        scaffold::ensure_not_managed(&state, &chosen, name, source)?;
        let into = scaffold::artifact_source_path(&dir, chosen.kind, name);
        if into.exists() {
            bail!("{} already exists in source '{source}'", into.display());
        }
        items.push(AdoptedItem { name: name.clone(), candidate: chosen, into });
    }

    if opts.dry_run {
        if json {
            print_json(&Adopted { adopted: items, sync: None })?;
        } else {
            for i in &items {
                println!(
                    "[dry-run] would copy {} {} from {} into {}",
                    i.candidate.kind, i.name, i.candidate.path.display(), i.into.display()
                );
            }
            println!("[dry-run] then sync them to every target of '{source}'");
        }
        return Ok(ExitCode::SUCCESS);
    }

    for i in &items {
        scaffold::copy_into_source(&i.candidate, &dir, &i.name)?;
    }
    config.save(&paths.config_file())?;
    let mut lock = load_lock(paths)?;
    let report = resolve_and_sync(paths, &config, &mut lock, &mut state, None, opts)?;
    lock.save(&paths.lock_file())?;
    state.save(&paths.state_file())?;

    let code = sync_exit_code(Some(&report));
    if json {
        print_json(&Adopted { adopted: items, sync: Some(report) })?;
        return Ok(code);
    }
    for i in &items {
        println!(
            "{} {} {} from {} into {}",
            "Adopted".green().bold(), i.candidate.kind, i.name, i.candidate.target, i.into.display()
        );
    }
    output::print_sync_report(&report);
    if items.iter().any(|i| i.candidate.kind == ArtifactKind::Rule) {
        println!("Cursor has no global rules file: paste `librarian rules` into Cursor Settings > Rules > User Rules.");
    }
    Ok(code)
}

fn cmd_doctor(paths: &LibrarianPaths, remote: bool, strict: bool, json: bool) -> Result<ExitCode> {
    // Not load_config: doctor reports unknown keys as findings, not as stderr warnings.
    let mut config = Config::load(&paths.config_file())?;
    add_builtin_source(paths, &mut config)?;
    let lock = load_lock(paths)?;
    let state = MachineState::load_or_default(&paths.state_file())?;
    let report = run_doctor(paths, &config, &lock, &state, remote)?;
    if json {
        print_json(&report)?;
    } else {
        output::print_doctor(&report);
    }
    let failing = report.count(Severity::Error) > 0 || (strict && report.count(Severity::Warn) > 0);
    Ok(if failing { ExitCode::from(1) } else { ExitCode::SUCCESS })
}

fn cmd_explain(paths: &LibrarianPaths, name: &str, days: u32, json: bool) -> Result<ExitCode> {
    let config = load_config_or_default(paths)?;
    let lock = load_lock(paths)?;
    let state = MachineState::load_or_default(&paths.state_file())?;
    let e = explain::explain(paths, &config, &lock, &state, name, days)?;
    if json {
        print_json(&e)?;
    } else {
        output::print_explain(&e);
    }
    Ok(ExitCode::SUCCESS)
}

fn cmd_claude_settings(paths: &LibrarianPaths, apply: bool, json: bool) -> Result<ExitCode> {
    let report = claude_settings::run(paths, apply)?;
    if json {
        print_json(&report)?;
    } else {
        output::print_claude_settings(&report);
    }
    Ok(ExitCode::SUCCESS)
}

fn cmd_stats(paths: &LibrarianPaths, days: u32, json: bool) -> Result<ExitCode> {
    let lock = load_lock(paths)?;
    let report = stats::build_stats(paths, &lock, days)?;
    if json {
        print_json(&report)?;
    } else {
        output::print_stats(&report);
    }
    Ok(ExitCode::SUCCESS)
}

/// Rules for one CLI as plain text (for CLIs where they must be pasted into settings).
fn cmd_rules(paths: &LibrarianPaths, target: Target) -> Result<ExitCode> {
    let config = load_config(paths)?;
    let lock = load_lock(paths)?;
    let ctx = RefContext::from_lock(&lock);
    let mut sections = Vec::new();
    for src in &config.sources {
        if !src.effective_targets(&config.defaults).contains(&target) {
            continue;
        }
        let Some(locked) = lock.sources.get(&src.name) else { continue };
        let dir = paths.source_dir(src);
        for a in locked.artifacts.iter().filter(|a| a.kind == ArtifactKind::Rule) {
            let raw = fs::read_to_string(dir.join(&a.rel_path))?;
            let parsed = parse_markdown(&rewrite_refs(&raw, &ctx));
            let scope = if parsed.frontmatter.paths.is_empty() {
                String::new()
            } else {
                format!("(Applies when working on files matching {}.)\n", parsed.frontmatter.paths.join(", "))
            };
            sections.push((a.name.clone(), format!("{scope}{}", parsed.body.trim())));
        }
    }
    if sections.is_empty() {
        eprintln!("No rules target {target}. Create one with `librarian new rule <name>`.");
        return Ok(ExitCode::SUCCESS);
    }
    sections.sort_by(|a, b| a.0.cmp(&b.0));
    let body: Vec<String> = sections.into_iter().map(|(_, s)| s).collect();
    println!("{}", body.join("\n\n"));
    Ok(ExitCode::SUCCESS)
}

fn cmd_worktree(paths: &LibrarianPaths, action: WorktreeAction) -> Result<ExitCode> {
    let config = load_config(paths)?;
    match action {
        WorktreeAction::Add {
            target,
            branch,
            base,
            path,
            json,
        } => {
            let lock = load_lock(paths)?;
            let created = worktree::add_worktree(
                paths,
                &config,
                &lock,
                &target,
                &branch,
                base.as_deref(),
                path.as_deref(),
            )?;
            if json {
                print_json(&created)?;
            } else {
                output::print_worktree_created(&created);
            }
        }
        WorktreeAction::List { source, json } => {
            let list = worktree::list_worktrees(paths, &config, source.as_deref())?;
            if json {
                print_json(&list)?;
            } else {
                output::print_worktree_list(&list);
            }
        }
        WorktreeAction::Remove {
            target,
            force,
            json,
        } => {
            let removed = worktree::remove_worktree(paths, &config, &target, force)?;
            if json {
                print_json(&removed)?;
            } else {
                output::print_worktree_removed(&removed);
            }
        }
    }
    Ok(ExitCode::SUCCESS)
}
