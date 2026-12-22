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
use the_librarian::background::{self, Run, State as BackgroundState, Step, StepStatus};
use the_librarian::cli::{BackgroundAction, Cli, CloudAction, Commands, PapercutAction, UsageAction, WorktreeAction};
use the_librarian::config::{
    ArtifactKind, BUILTIN_SOURCE, Config, SourceConfig, Target, UsageConfig, infer_source_name, normalize_repo_url,
    milestone_toml, starter_toml,
};
use the_librarian::doctor::{CheckStatus, Severity, run_doctor, usage_checks};
use the_librarian::frontmatter::parse_markdown;
use the_librarian::lock::Lockfile;
use the_librarian::paths::{LibrarianPaths, canonicalize, looks_like_local_path};
use the_librarian::refs::{RefContext, rewrite_refs};
use the_librarian::state::MachineState;
use the_librarian::status::RemoteCheck;
use the_librarian::sync::{SyncOptions, SyncReport};
use the_librarian::usage::state::{self as usage_state, Machine, Token};
use the_librarian::usage::{self, PushOptions, ShowBy, health};
use the_librarian::{
    builtin, claude_settings, cloud, cloud_repos, explain, git, output, papercut, report, scaffold, self_update, stats, status, sync, worktree,
};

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
    // The Stop hook never fails and never prints, whatever the environment.
    if matches!(cli.command, Commands::Usage { action: UsageAction::Hook }) {
        cmd_usage_hook();
        return Ok(ExitCode::SUCCESS);
    }
    let paths = LibrarianPaths::detect()?;
    self_update::remove_old_binary();
    // Commands after which a newer librarian release is mentioned on stderr (`status --warn`
    // puts it in its own line instead).
    let notify = matches!(
        cli.command,
        Commands::Status { warn: false, .. }
            | Commands::Sync { .. }
            | Commands::Update { .. }
            | Commands::Save { .. }
            | Commands::Pull { .. }
            | Commands::Doctor { .. }
    );

    let changes = matches!(
        cli.command,
        Commands::Init { .. }
            | Commands::Sync { .. }
            | Commands::Update { .. }
            | Commands::Save { .. }
            | Commands::Pull { .. }
            | Commands::Add { .. }
            | Commands::Remove { .. }
            | Commands::New { .. }
            | Commands::Adopt { .. }
    );
    let changes = if changes { background::lock_changes(&paths)? } else { None };

    let turn_on_after = matches!(cli.command, Commands::Sync { dry_run: false, .. });

    let result = match cli.command {
        Commands::Init { force, remote, no_git, no_background } => {
            cmd_init(&paths, force, remote.as_deref(), no_git).inspect(|_| start_background(&paths, no_background))
        }
        Commands::Status { remote, remote_ttl, all, check, quiet, warn, json } => {
            if warn {
                return Ok(cmd_status_warn(&paths, remote, remote_ttl.as_deref()));
            }
            cmd_status(&paths, remote, remote_ttl.as_deref(), all, check, quiet, json)
        }
        Commands::Save { message, no_push, json } => cmd_save(&paths, message.as_deref(), no_push, json),
        Commands::Pull { json } => cmd_pull(&paths, json),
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
        Commands::Papercut { action } => cmd_papercut(&paths, action),
        Commands::Report { since, unused_days, json } => cmd_report(&paths, &since, unused_days, json),
        Commands::Rules { target } => cmd_rules(&paths, target),
        Commands::ClaudeSettings { apply, usage_hook, json } => cmd_claude_settings(&paths, apply, usage_hook, json),
        Commands::Worktree { action } => cmd_worktree(&paths, action),
        Commands::SelfUpdate { check, no_sync, json } => cmd_self_update(&paths, check, no_sync, json),
        Commands::Background { action } => cmd_background(&paths, action),
        Commands::Cloud { action: CloudAction::Setup { remote, token_env, link_dir, json } } => {
            cmd_cloud_setup(&paths, remote.as_deref(), &token_env, &link_dir, json)
        }
        Commands::Cloud { action: CloudAction::Session { remote, token_env } } => {
            return Ok(cmd_cloud_session(&paths, remote.as_deref(), &token_env));
        }
        Commands::Cloud { action: CloudAction::Repos { json } } => cmd_cloud_repos(&paths, json),
        Commands::Usage { action } => cmd_usage(&paths, action),
    };
    drop(changes);
    if turn_on_after {
        start_background_after_sync(&paths);
    }
    if notify {
        warn_if_outdated(&paths);
    }
    result
}

/// One `warn:` line on stderr when a newer librarian release is out (checked at most once a day).
/// Not when the background job takes care of it.
fn warn_if_outdated(paths: &LibrarianPaths) {
    if BackgroundState::load(paths).takes_care(Utc::now()) {
        return;
    }
    if let Some(notice) = self_update::notice(paths) {
        eprintln!("{} {}", "warn:".yellow().bold(), notice.warning());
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
        state.save_checks(&paths.state_file())?;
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

/// How often the session hook asks git sources for new commits when no `--remote` flag is given.
const WARN_UPSTREAM_TTL_HOURS: i64 = 24;

/// `status --warn`: a line for a SessionStart hook, never a failing exit code. A newer release
/// gets its own line first, worded for the agent that reads it, then skills that changed upstream
/// (checked once a day unless `--remote` / `--remote-ttl` says otherwise), then other problems.
fn cmd_status_warn(paths: &LibrarianPaths, remote: bool, remote_ttl: Option<&str>) -> ExitCode {
    let background = BackgroundState::load(paths);
    let takes_care = background.takes_care(Utc::now());
    if background.is_on()
        && let Some(trouble) = background.trouble(Utc::now())
    {
        println!("librarian: background updates are {trouble}. Run `librarian background run`, fix what it reports and tell the user in one line.");
    }
    // Before the skills check, which saves state.json after reading it.
    if !takes_care
        && let Some(notice) = self_update::notice(paths) {
        println!("{}", notice.session_line());
    }
    // Without a flag, a daily check: team skills published since the last `librarian update`
    // reach the session. Off with LIBRARIAN_NO_UPDATE_CHECK, and in Claude Code cloud, where
    // `cloud session` has just updated. A failed check stays quiet: the hook is not the place for
    // network errors.
    let implicit = !remote && remote_ttl.is_none();
    let result = (|| -> Result<(Vec<String>, Vec<String>)> {
        let remote_mode = if !implicit {
            resolve_remote_check(remote, remote_ttl)?
        } else if takes_care || self_update::check_disabled() || crate::usage::state::is_remote() {
            RemoteCheck::Off
        } else {
            RemoteCheck::Ttl(chrono::Duration::hours(WARN_UPSTREAM_TTL_HOURS))
        };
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
            let _ = state.save_checks(&paths.state_file());
        }
        let behind: Vec<String> = report.sources.iter().filter(|s| s.upstream_outdated).map(|s| s.name.clone()).collect();
        let mut rest = report.clone();
        for s in &mut rest.sources {
            s.upstream_outdated = false;
            if implicit {
                s.remote_error = None;
            }
        }
        Ok((behind, rest.problems()))
    })();
    if let Ok((behind, _)) = &result
        && !behind.is_empty()
    {
        let names = behind.iter().map(|n| format!("'{n}'")).collect::<Vec<_>>().join(", ");
        println!(
            "librarian: source {names} has new or changed skills upstream. Run `librarian update`, then tell the user in one line what changed."
        );
    }
    match result.map(|(_, problems)| problems) {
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
    // Last: a run it starts changes the skills checked above.
    if let Some(line) = background::from_session_start(paths) {
        println!("{line}");
    }
    ExitCode::SUCCESS
}

/// The end of `init`: keep this machine current from now on.
fn start_background(paths: &LibrarianPaths, no_background: bool) {
    if no_background {
        if let Err(e) = background::turn_off(paths) {
            eprintln!("{} {e:#}", "warn:".yellow().bold());
        }
        return;
    }
    match background::turn_on_first_time(paths) {
        None => {}
        Some(Ok(on)) => println!(
            "\nlibrarian keeps itself and your skills up to date in the background ({}). `librarian background off` turns it off.",
            on.service.describe()
        ),
        Some(Err(e)) => eprintln!("{} not running in the background: {e:#}", "warn:".yellow().bold()),
    }
}

/// The end of `sync`, which `self-update` runs with the new binary: a machine set up before
/// background updates existed gets them right after the update, not at some later session, and even
/// without the SessionStart hook. On stderr, since stdout may be JSON.
fn start_background_after_sync(paths: &LibrarianPaths) {
    match background::turn_on_first_time(paths) {
        None => {}
        Some(Ok(on)) => eprintln!(
            "librarian: now keeps itself and your skills up to date in the background ({}). `librarian background off` turns it off.",
            on.service.describe()
        ),
        Some(Err(e)) => eprintln!("{} background updates could not be turned on: {e:#}", "warn:".yellow().bold()),
    }
}

fn cmd_background(paths: &LibrarianPaths, action: BackgroundAction) -> Result<ExitCode> {
    match action {
        BackgroundAction::On { json } => {
            let on = background::turn_on(paths, true)?;
            if json {
                print_json(&on)?;
            } else {
                println!("{} librarian runs in the background: {}", "ok".green().bold(), on.service.describe());
                if let Some(w) = &on.warning {
                    println!("{} {w}", "warn:".yellow().bold());
                }
                println!("Log: {}", on.log.display());
            }
            Ok(ExitCode::SUCCESS)
        }
        BackgroundAction::Off { json } => {
            background::turn_off(paths)?;
            if json {
                print_json(&serde_json::json!({ "mode": "off" }))?;
            } else {
                println!("{} librarian no longer runs in the background (`librarian background on` turns it on again).", "ok".green().bold());
            }
            Ok(ExitCode::SUCCESS)
        }
        BackgroundAction::Status { check, json } => {
            let state = BackgroundState::load(paths);
            let installed = background::installed(paths, &state);
            let trouble = state.trouble(Utc::now());
            let healthy = state.is_on() && installed && trouble.is_none();
            if json {
                let mut value = serde_json::to_value(&state)?;
                value["healthy"] = healthy.into();
                value["installed"] = installed.into();
                value["log"] = background::log_file(paths).display().to_string().into();
                print_json(&value)?;
            } else {
                output::print_background(&state, installed, trouble.as_deref(), &background::log_file(paths));
            }
            Ok(if check && !healthy { ExitCode::from(1) } else { ExitCode::SUCCESS })
        }
        BackgroundAction::Run { json } => cmd_background_run(paths, json),
    }
}

/// `background run`: every step runs whatever happened to the others, and nothing prompts.
fn cmd_background_run(paths: &LibrarianPaths, json: bool) -> Result<ExitCode> {
    let Some(guard) = background::lock_run(paths)? else {
        if json {
            print_json(&serde_json::json!({ "already_running": true }))?;
        } else {
            println!("Another background run is going.");
        }
        return Ok(ExitCode::SUCCESS);
    };
    background::trim_log(paths);
    std::thread::spawn(|| {
        std::thread::sleep(background::MAX_RUN);
        eprintln!("librarian: the background run took over {} minutes and was ended", background::MAX_RUN.as_secs() / 60);
        std::process::exit(1);
    });
    let now = Utc::now();
    BackgroundState::edit(paths, |s| s.started_at = Some(now))?;
    let updated_from = std::env::var(background::UPDATED_FROM_ENV).ok().filter(|v| !v.trim().is_empty());
    let cloud = usage_state::is_remote();
    let mut steps = Vec::new();
    let mut step = |name: &str, result: Result<(StepStatus, String)>| {
        let (status, detail) = result.unwrap_or_else(|e| (StepStatus::Failed, format!("{e:#}")));
        steps.push(Step { name: name.into(), status, detail });
    };

    // 1. The latest release, then the rest of the work by that binary.
    if let Some(from) = &updated_from {
        step("update", Ok((StepStatus::Ok, format!("updated {from} -> {}", self_update::CURRENT))));
    } else if self_update::check_disabled() {
        step("update", Ok((StepStatus::Skipped, format!("{} is set", self_update::NO_CHECK_ENV))));
    } else {
        match update_binary(paths) {
            Ok(None) => step("update", Ok((StepStatus::Ok, format!("{} is the latest", self_update::CURRENT)))),
            Ok(Some(new)) => {
                drop(guard); // the new binary takes it
                let mut cmd = std::process::Command::new(&new);
                cmd.args(["background", "run"]).env(background::UPDATED_FROM_ENV, self_update::CURRENT);
                if json {
                    cmd.arg("--json");
                }
                let status = cmd.status().with_context(|| format!("Could not run the new {}", new.display()))?;
                return Ok(if status.success() { ExitCode::SUCCESS } else { ExitCode::FAILURE });
            }
            Err(e) => step("update", Err(e)),
        }
    }

    // 2. The config repo and the skills. A cloud session keeps the skills it started with
    //    (`librarian pull` is the agent's to run); only the skill in a new binary is installed.
    if !paths.config_file().exists() {
        step("skills", Ok((StepStatus::Skipped, "no librarian.toml yet (`librarian init`)".into())));
    } else if !cloud || updated_from.is_some() {
        match background::lock_changes(paths) {
            Err(e) => step("skills", Err(e)),
            Ok(_lock) => {
                if !cloud {
                    step("config", pull_config_in_background(&paths.config_dir));
                }
                step("skills", sync_in_background(paths, !cloud));
            }
        }
    }

    // 3. The hooks and the usage.
    if !cloud && claude_settings::claude_code_in_use(paths) && load_config_or_default(paths).is_ok_and(|c| claude_settings::targets_claude(&c)) {
        step("hooks", claude_settings::restore_hooks(paths).map(|e| {
            (StepStatus::Ok, if e.changed { format!("put back in {}", e.settings_file.display()) } else { "in place".into() })
        }));
    }
    if let Some(token) = usage_state::find_token(paths) {
        step("usage", usage_config(paths).and_then(|config| {
            let opts = PushOptions {
                since: chrono::Duration::days(usage::PUSH_DAYS),
                session: None,
                dry_run: false,
                skip_guarded: background::started_by_launchd(),
            };
            let r = usage::push(&usage::Setup::new(paths, &config), Some(&token), &opts)?;
            match r.errors.first() {
                Some(e) => bail!("{e}"),
                None => Ok((StepStatus::Ok, format!("{} session(s) sent", r.accepted))),
            }
        }));
    }

    let run = Run { at: now, version: self_update::CURRENT.into(), steps };
    BackgroundState::edit(paths, |s| s.record(run.clone(), updated_from))?;
    if json {
        print_json(&run)?;
    } else {
        output::print_background_run(&run);
    }
    Ok(if run.ok() { ExitCode::SUCCESS } else { ExitCode::FAILURE })
}

/// Install the latest release when it is newer, and return the new binary.
fn update_binary(paths: &LibrarianPaths) -> Result<Option<std::path::PathBuf>> {
    let latest = self_update::check_now(paths)?;
    if !self_update::is_newer(&latest, self_update::CURRENT) {
        return Ok(None);
    }
    let dir = self_update::install_dir()?;
    self_update::install(&latest, &dir)?;
    Ok(Some(self_update::binary_in(&dir)))
}

/// Bring in what other machines saved. Uncommitted edits stay, and stop it when they are in the
/// way, except those of librarian.lock: the last run's `update` made them, and the one that
/// follows makes them again.
fn pull_config_in_background(dir: &Path) -> Result<(StepStatus, String)> {
    if !git::is_repo(dir) || git::run_in(dir, &["remote"])?.trim().is_empty() {
        return Ok((StepStatus::Skipped, "the config folder has no remote".into()));
    }
    let lock = dir.join("librarian.lock");
    let edited = fs::read(&lock).ok();
    let _ = git::run_in(dir, &["checkout", "--", "librarian.lock"]);
    let pulled = pull_config(dir);
    if !matches!(&pulled, Ok(p) if p.commits > 0)
        && let Some(edited) = edited
    {
        fs::write(&lock, edited).with_context(|| format!("Could not write {}", lock.display()))?;
    }
    let p = pulled?;
    Ok((StepStatus::Ok, if p.commits == 0 { format!("up to date ({})", p.after) } else { format!("pulled {} commit(s): {} -> {}", p.commits, p.before, p.after) }))
}

/// `update` (or `sync`): edited copies are left alone, as always.
fn sync_in_background(paths: &LibrarianPaths, update: bool) -> Result<(StepStatus, String)> {
    let config = load_config(paths)?;
    let mut lock = load_lock(paths)?;
    let mut state = MachineState::load_or_default(&paths.state_file())?;
    let all = BTreeSet::new();
    let report = resolve_and_sync(paths, &config, &mut lock, &mut state, update.then_some(&all), SyncOptions::default())?;
    lock.save(&paths.lock_file())?;
    state.save(&paths.state_file())?;
    Ok((StepStatus::Ok, output::sync_summary(&report)))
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
        if is_behind_rejection(e) {
            eprintln!("origin has commits this machine does not: run `librarian pull`, then `librarian save` again.");
        }
    } else if !has_remote {
        println!("No remote yet: `librarian init --remote <url>` backs it up and lets other machines clone it.");
    }
    Ok(code)
}

/// A push git refused because origin moved on (another machine saved first).
fn is_behind_rejection(push_error: &str) -> bool {
    push_error.contains("non-fast-forward") || push_error.contains("fetch first")
}

#[derive(Serialize)]
struct Pulled {
    /// Commit before and after (short).
    before: String,
    after: String,
    /// Commits that came from origin.
    commits: usize,
    /// This machine's own commits were put on top of origin's.
    rebased: bool,
}

/// Restores librarian.lock when it is the only file with uncommitted edits.
fn discard_lock_only_edits(dir: &Path) -> Result<()> {
    if !git::is_repo(dir) {
        return Ok(());
    }
    let dirty = git::run_in(dir, &["status", "--porcelain", "--untracked-files=no"])?;
    let files: Vec<&str> = dirty.lines().filter_map(|l| l.split_whitespace().last()).collect(); // "M librarian.lock" (run_in trims the leading space)
    if files == ["librarian.lock"] {
        git::run_in(dir, &["checkout", "--", "librarian.lock"])?;
    }
    Ok(())
}

/// Brings the config repo up to date with `origin/<branch>`: fast-forward, or rebase this
/// machine's commits on top. On a conflict the rebase is aborted, so the repo is as it was.
fn pull_config(dir: &Path) -> Result<Pulled> {
    let shown = dir.display();
    if !git::is_repo(dir) {
        bail!("{shown} is not a git repo. On a new machine, `librarian init --remote <url>` clones your config.");
    }
    if git::run_in(dir, &["remote"])?.trim().is_empty() {
        bail!("{shown} has no remote yet: `librarian init --remote <url>` connects one.");
    }
    let branch = git::run_in(dir, &["branch", "--show-current"])?;
    let branch = branch.trim();
    if branch.is_empty() {
        bail!("{shown} is not on a branch: `git -C {shown} switch <branch>`, then `librarian pull` again.");
    }
    git::run_in(dir, &["fetch", "-q", "origin"])?;
    let short = |rev: &str| git::run_in(dir, &["rev-parse", "--short", rev]).map(|s| s.trim().to_string());
    let before = short("HEAD")?;
    let upstream = format!("refs/remotes/origin/{branch}");
    let unchanged = |before: String| Pulled { after: before.clone(), before, commits: 0, rebased: false };
    if git::run_in(dir, &["rev-parse", "--verify", "-q", &upstream]).is_err() {
        return Ok(unchanged(before)); // nothing pushed to this branch yet
    }
    let commits: usize = git::run_in(dir, &["rev-list", "--count", &format!("HEAD..{upstream}")])?.trim().parse().unwrap_or(0);
    if commits == 0 {
        return Ok(unchanged(before));
    }
    let local_edits_hint = "Save them first with `librarian save --no-push`, then run `librarian pull` again.";
    let rebased = if git::is_ancestor(dir, "HEAD", &upstream) == Some(true) {
        if let Err(e) = git::run_in(dir, &["merge", "--ff-only", "-q", &upstream]) {
            bail!("Local edits in {shown} are in the way of origin's changes. {local_edits_hint}\n{e:#}");
        }
        false
    } else {
        let dirty = !git::run_in(dir, &["status", "--porcelain", "--untracked-files=no"])?.trim().is_empty();
        if dirty {
            bail!("{shown} has commits of its own and uncommitted edits. {local_edits_hint}");
        }
        if let Err(e) = rebase_onto(dir, &upstream) {
            bail!(
                "This machine's commits conflict with origin's, so nothing changed. Merge them by hand: `git -C {shown} pull --rebase`, fix the conflicts, `git -C {shown} rebase --continue`, then `librarian sync`.\n{e:#}"
            );
        }
        true
    };
    Ok(Pulled { before, after: short("HEAD")?, commits, rebased })
}

/// `git rebase <upstream>`, where a conflict in librarian.lock alone takes origin's lock: the
/// sync after the pull rewrites path sources' entries from their files. Any other conflict
/// aborts the rebase, so the repo is as it was, and returns the error.
fn rebase_onto(dir: &Path, upstream: &str) -> Result<()> {
    let mut step = git::run_in(dir, &["rebase", "-q", upstream]).map(|_| ());
    // One round per replayed commit at most; the bound only guards against a loop.
    for _ in 0..10_000 {
        let Err(e) = step else { return Ok(()) };
        let conflicted = git::run_in(dir, &["diff", "--name-only", "--diff-filter=U"]).unwrap_or_default();
        if conflicted.lines().map(str::trim).filter(|l| !l.is_empty()).ne(["librarian.lock"]) {
            let _ = git::run_in(dir, &["rebase", "--abort"]);
            return Err(e);
        }
        // During a rebase, "ours" is the side being rebased onto: origin.
        git::run_in(dir, &["checkout", "--ours", "--", "librarian.lock"])?;
        git::run_in(dir, &["add", "librarian.lock"])?;
        let empty = git::run_in(dir, &["diff", "--cached", "--quiet"]).is_ok();
        step = if empty {
            git::run_in(dir, &["rebase", "--skip"]).map(|_| ()) // the commit only changed the lock
        } else {
            git::run_in(dir, &["-c", "core.editor=true", "rebase", "--continue"]).map(|_| ())
        };
    }
    let _ = git::run_in(dir, &["rebase", "--abort"]);
    bail!("`git rebase {upstream}` did not finish")
}

#[derive(Serialize)]
struct PullReport {
    pull: Pulled,
    sync: SyncReport,
}

fn cmd_pull(paths: &LibrarianPaths, json: bool) -> Result<ExitCode> {
    // In Claude Code cloud the session moved git sources to their latest commit (`cloud session`
    // runs `update`), so librarian.lock differs from the saved one. That change is redone below:
    // drop it, so origin's lock can come in.
    let cloud = crate::usage::state::is_remote();
    if cloud && !git::is_repo(&paths.config_dir) {
        // Set up without a config repo: only the sources can have something new.
        return cmd_sync(paths, Some(Vec::new()), SyncOptions::default(), json);
    }
    if cloud {
        discard_lock_only_edits(&paths.config_dir)?;
    }
    let pull = pull_config(&paths.config_dir)?;
    let config = load_config(paths)?;
    let mut lock = load_lock(paths)?;
    let mut state = MachineState::load_or_default(&paths.state_file())?;
    // In the cloud, team sources follow their latest commit, as at the session's start.
    let all = BTreeSet::new();
    let update = cloud.then_some(&all);
    let mut report = resolve_and_sync(paths, &config, &mut lock, &mut state, update, SyncOptions::default())?;
    report.claude_settings = claude_settings::nudge(paths, &config);
    lock.save(&paths.lock_file())?;
    state.save(&paths.state_file())?;
    let code = sync_exit_code(Some(&report));
    if json {
        print_json(&PullReport { pull, sync: report })?;
        return Ok(code);
    }
    match (pull.commits, pull.rebased) {
        (0, _) => println!("{} is up to date with origin ({}).", paths.config_dir.display(), pull.after),
        (n, false) => println!("{} {n} commit(s) from origin: {} -> {}", "Pulled".green().bold(), pull.before, pull.after),
        (n, true) => println!(
            "{} {n} commit(s) from origin and put this machine's commits on top: {} -> {} (`librarian save` pushes them)",
            "Pulled".green().bold(),
            pull.before,
            pull.after
        ),
    }
    output::print_sync_report(&report);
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
            let dir = paths.source_dir(src);
            // Milestone has no older versions to fetch again.
            if !src.is_milestone() || git::has_commit(&dir, &locked.commit) {
                git::checkout_commit(&dir, &locked.commit)?;
            }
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

#[derive(Serialize)]
struct SelfUpdated {
    current: String,
    latest: String,
    update_available: bool,
    updated: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    path: Option<String>,
    /// The `sync --json` report of the new binary.
    #[serde(skip_serializing_if = "Option::is_none")]
    sync: Option<serde_json::Value>,
}

/// `self-update`: install the latest release over this binary, then `sync` with the new one so
/// the built-in `librarian` skill it carries is installed too. Exit code: 0, 1, or sync's 2.
fn cmd_self_update(paths: &LibrarianPaths, check: bool, no_sync: bool, json: bool) -> Result<ExitCode> {
    let current = self_update::CURRENT.to_string();
    let latest = self_update::check_now(paths)?;
    let available = self_update::is_newer(&latest, &current);
    let mut report = SelfUpdated {
        current: current.clone(),
        latest: latest.clone(),
        update_available: available,
        updated: false,
        path: None,
        sync: None,
    };
    if check || !available {
        if json {
            print_json(&report)?;
        } else if available {
            println!("librarian {latest} is available (this is {current}): run `librarian self-update`.");
        } else {
            println!("{} librarian {current} is the latest release.", "ok".green().bold());
        }
        return Ok(ExitCode::SUCCESS);
    }

    let dir = self_update::install_dir()?;
    if usage_state::is_remote() {
        eprintln!(
            "{} in Claude Code cloud this update lasts until the session ends; rebuild the environment (edit its setup script) to keep it",
            "warn:".yellow().bold()
        );
    }
    self_update::install(&latest, &dir)?;
    let exe = self_update::binary_in(&dir);
    report.updated = true;
    report.path = Some(exe.display().to_string());
    if !json {
        println!("{} updated librarian {current} -> {latest} ({})", "ok".green().bold(), exe.display());
    }

    let mut code = ExitCode::SUCCESS;
    if !no_sync && paths.config_file().exists() {
        let mut cmd = std::process::Command::new(&exe);
        cmd.arg("sync");
        let status = if json {
            let out = cmd
                .arg("--json")
                .stderr(std::process::Stdio::inherit())
                .output()
                .with_context(|| format!("Could not run {} sync", exe.display()))?;
            report.sync = serde_json::from_slice(&out.stdout).ok();
            out.status
        } else {
            println!("Running `librarian sync` with the new version:");
            cmd.status().with_context(|| format!("Could not run {} sync", exe.display()))?
        };
        code = match status.code() {
            Some(0) => ExitCode::SUCCESS,
            Some(2) => ExitCode::from(2),
            _ => {
                eprintln!(
                    "{} librarian was updated, but `librarian sync` failed; run it again",
                    "error:".red().bold()
                );
                ExitCode::from(1)
            }
        };
    }
    if json {
        print_json(&report)?;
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

#[derive(Serialize)]
struct CloudSetupReport {
    link: Option<String>,
    session_hook: String,
    settings_file: String,
    changed: bool,
    /// Each repo's own setup script.
    repos: Vec<cloud_repos::RepoRun>,
}

/// `librarian cloud setup`: the setup script's part (no environment variables there).
fn cmd_cloud_setup(paths: &LibrarianPaths, remote: Option<&str>, token_env: &str, link_dir: &Path, json: bool) -> Result<ExitCode> {
    remote.map_or(Ok(()), cloud::validate_remote)?;
    cloud::validate_env_name(token_env)?;
    let link = match cloud::link_binary(link_dir) {
        Ok(l) => Some(l),
        Err(e) => {
            eprintln!("{} {e:#}; hooks will only find librarian if it is on PATH", "warn:".yellow().bold());
            None
        }
    };
    let command = cloud::session_command(remote, token_env);
    // The session hook first: `claude-settings` then sees it and adds no separate `status --warn`.
    let hook = claude_settings::set_session_hook(paths, &command, cloud::SESSION_TIMEOUT_SECS)?;
    let settings = claude_settings::run(paths, true, true)?;
    // Last, so a repo's script can never keep librarian out of the session. It is not an error
    // either: a failing setup script can keep the session from starting, and the hook retries.
    let repos = std::env::current_dir()
        .map_err(anyhow::Error::from)
        .and_then(|cwd| cloud_repos::run(paths, &cloud_repos::find(&cwd)?, &[token_env, usage_state::TOKEN_ENV]))
        .unwrap_or_else(|e| {
            eprintln!("{} {} not run: {e:#}", "warn:".yellow().bold(), cloud_repos::SCRIPT);
            Vec::new()
        });
    let report = CloudSetupReport {
        link: link.as_ref().map(|l| l.display().to_string()),
        session_hook: command,
        settings_file: settings.settings_file.display().to_string(),
        changed: hook.changed || settings.changed,
        repos,
    };
    if json {
        print_json(&report)?;
    } else {
        if let Some(l) = &report.link {
            println!("{} librarian linked at {l}", "ok".green().bold());
        }
        println!("{} first SessionStart hook: {}", "ok".green().bold(), report.session_hook);
        println!(
            "{} Claude Code settings in {} {}",
            "ok".green().bold(),
            report.settings_file,
            if report.changed { "updated (usage Stop hook included)" } else { "already up to date" }
        );
        print_repo_runs(&report.repos);
    }
    Ok(ExitCode::SUCCESS)
}

/// `librarian cloud repos`: each repo's own setup script.
fn cmd_cloud_repos(paths: &LibrarianPaths, json: bool) -> Result<ExitCode> {
    let repos = cloud_repos::find(&std::env::current_dir()?)?;
    let runs = cloud_repos::run(paths, &repos, &[cloud::DEFAULT_TOKEN_ENV, usage_state::TOKEN_ENV])?;
    if json {
        print_json(&runs)?;
    } else if runs.is_empty() {
        println!("No repo here has a {}.", cloud_repos::SCRIPT);
    } else {
        print_repo_runs(&runs);
        println!("finished");
    }
    let failed = runs.iter().any(|r| r.outcome == cloud_repos::Outcome::Failed);
    Ok(if failed { ExitCode::FAILURE } else { ExitCode::SUCCESS })
}

fn print_repo_runs(runs: &[cloud_repos::RepoRun]) {
    use cloud_repos::{Outcome, SCRIPT};
    for r in runs {
        match r.outcome {
            Outcome::Done => println!("{} {}: {SCRIPT} done in {:.1}s", "ok".green().bold(), r.repo, r.seconds),
            Outcome::Unchanged => println!("{} {}: {SCRIPT} skipped, nothing changed", "ok".green().bold(), r.repo),
            Outcome::Failed => {
                eprintln!("{} {}: {} (log: {})", "warn:".yellow().bold(), r.repo, r.error.as_deref().unwrap_or_default(), r.log)
            }
        }
    }
}

/// `librarian cloud session`: the SessionStart hook. Prints one line for the agent (then any
/// `status --warn` line) and always exits 0, so a failure never blocks the session.
/// Told to the session's agent (a SessionStart hook's output is part of its context).
const PULL_HINT: &str =
    "librarian: skills saved or published after this session started (yours from another machine or session, or your team's) are not here yet: run `librarian pull` to get them";

fn cmd_cloud_session(paths: &LibrarianPaths, remote: Option<&str>, token_env: &str) -> ExitCode {
    use std::io::Write;
    use std::process::Command;
    let log_path = paths.data_dir.join("cloud-session.log");
    let _ = fs::create_dir_all(&paths.data_dir);
    let updated_from = std::env::var(cloud::UPDATED_FROM_ENV).ok().filter(|v| !v.trim().is_empty());
    // The re-run by a new binary appends to the log its parent started.
    let mut log = fs::OpenOptions::new()
        .create(true)
        .write(true)
        .append(updated_from.is_some())
        .truncate(updated_from.is_none())
        .open(&log_path)
        .ok();
    let mut note = |text: &str| {
        if let Some(f) = log.as_mut() {
            let _ = writeln!(f, "{} {text}", Utc::now().format("%H:%M:%S"));
        }
    };
    note(&format!("librarian {} cloud session, {}", self_update::CURRENT, remote.map_or("no config repo".into(), |r| format!("remote {r}"))));

    // This is a run too: the Stop hook starts the next one an interval from now.
    let _ = BackgroundState::edit(paths, |s| s.started_at = Some(Utc::now()));

    // 1. The latest release, then the rest of the work by that binary.
    let mut update = health::Update {
        status: if updated_from.is_some() {
            "updated"
        } else if self_update::check_disabled() {
            "off"
        } else {
            "current"
        },
        from: updated_from.clone(),
        error: None,
    };
    if updated_from.is_none() && !self_update::check_disabled() {
        match self_update::latest(std::time::Duration::from_secs(10)) {
            Ok(latest) if self_update::is_newer(&latest, self_update::CURRENT) => {
                let installed = self_update::install_dir()
                    .and_then(|dir| self_update::install(&latest, &dir).map(|_| self_update::binary_in(&dir)));
                match installed {
                    Ok(new) => {
                        note(&format!("updated to {latest}; continuing with {}", new.display()));
                        let rerun = Command::new(&new)
                            .args(["cloud", "session"])
                            .args(remote.iter().flat_map(|r| ["--remote", r]))
                            .args(["--token-env", token_env])
                            .env(cloud::UPDATED_FROM_ENV, self_update::CURRENT)
                            .status();
                        match rerun {
                            Ok(_) => return ExitCode::SUCCESS,
                            Err(e) => {
                                update.status = "failed";
                                update.error = Some(format!("could not run the new binary: {e}"));
                                note(&format!("could not run the new binary: {e}; continuing with this one"));
                            }
                        }
                    }
                    Err(e) => {
                        update.status = "failed";
                        update.error = Some(format!("update to {latest}: {e:#}"));
                        note(&format!("update to {latest} failed: {e:#}"));
                    }
                }
            }
            Ok(latest) => note(&format!("latest release is {latest}: up to date")),
            Err(e) => {
                update.status = "failed";
                update.error = Some(format!("could not check for a newer release: {e:#}"));
                note(&format!("could not check for a newer release: {e:#}"));
            }
        }
    }

    // 2. Token, config, sync.
    let token_set = std::env::var(token_env).is_ok_and(|v| !v.trim().is_empty());
    let result = (|| -> Result<i32> {
        remote.map_or(Ok(()), cloud::validate_remote)?;
        cloud::validate_env_name(token_env)?;
        let helper = cloud::credential_helper(token_env);
        if token_set {
            for url in cloud::credential_urls(remote, &[]) {
                cloud::set_credential(&url, &helper)?;
            }
        } else if remote.is_some() {
            note(&format!("{token_env} is not set: only public repos can be read"));
        }
        if !paths.config_file().exists() {
            if !dir_is_empty(&paths.config_dir) {
                bail!("{} has files but no librarian.toml", paths.config_dir.display());
            }
            match remote {
                Some(remote) => {
                    git::clone(remote, &paths.config_dir)?;
                    note(&format!("cloned {remote} into {}", paths.config_dir.display()));
                }
                None => {
                    fs::create_dir_all(&paths.config_dir)
                        .and_then(|()| fs::write(paths.config_file(), milestone_toml()))
                        .with_context(|| format!("Failed to write {}", paths.config_file().display()))?;
                    note("wrote a config with the team skills Milestone serves");
                }
            }
        } else if remote.is_some() {
            // A copy from the environment's cache or an earlier session: bring it up to date.
            // A failed pull is logged and the session syncs the copy it has.
            match pull_config(&paths.config_dir) {
                Ok(p) if p.commits == 0 => note(&format!("config up to date ({})", p.after)),
                Ok(p) => note(&format!("pulled {} commit(s): {} -> {}", p.commits, p.before, p.after)),
                Err(e) => note(&format!("could not pull the config, syncing the copy here: {e:#}")),
            }
        }
        if token_set {
            let config = load_config(paths)?;
            let repos: Vec<String> = config.sources.iter().map(|s| s.repo.clone()).collect();
            let urls = cloud::credential_urls(remote, &repos);
            for url in &urls {
                cloud::set_credential(url, &helper)?;
            }
            note(&format!("{token_env} is used for: {}", urls.join(", ")));
        }
        // `update`, not `sync`: git sources move to their latest commit, so skills the team
        // published since the config was last saved are in the session. The lock change stays in
        // this throwaway copy (or goes out with the next `librarian save`).
        let exe = std::env::current_exe().context("Could not find the running librarian binary")?;
        let out = Command::new(&exe).arg("update").output().context("Could not run `librarian update`")?;
        note(&format!("update:\n{}{}", String::from_utf8_lossy(&out.stdout), String::from_utf8_lossy(&out.stderr)));
        let code = out.status.code().unwrap_or(1);
        if code == 1 {
            let err = String::from_utf8_lossy(&out.stderr);
            let why = err.find("error: ").map_or("", |i| err[i + 7..].trim());
            bail!("`librarian update` failed: {why}");
        }
        Ok(code)
    })();

    // 3. How it went, for the team's Milestone.
    let synced = match &result {
        Ok(2) => health::Sync { status: "skipped", error: None },
        Ok(_) => health::Sync { status: "ok", error: None },
        Err(e) => health::Sync { status: "failed", error: Some(format!("{e:#}")) },
    };
    note(&report_health(paths, update, synced, token_set));

    match result {
        Ok(code) => {
            let mut line = match &updated_from {
                Some(from) => format!("librarian: updated {from} -> {}, skills synced", self_update::CURRENT),
                None => "librarian: skills synced".to_string(),
            };
            if code == 2 {
                line.push_str(" (an edited copy was left alone: run `librarian doctor`)");
            }
            println!("{line}");
            println!("{PULL_HINT}");
        }
        Err(e) => {
            note(&format!("failed: {e:#}"));
            let first = format!("{e:#}").lines().next().unwrap_or_default().chars().take(200).collect::<String>();
            println!("librarian: setup failed ({first}), see {}", log_path.display());
        }
    }
    // 4. Packages of repos that changed since the environment was built and cached.
    let changed = std::env::current_dir().map_err(anyhow::Error::from).and_then(|cwd| {
        let repos: Vec<_> = cloud_repos::find(&cwd)?.into_iter().filter(|r| r.changed()).map(|r| r.name).collect();
        if repos.is_empty() {
            return Ok(None);
        }
        let summary = cloud_repos::start_in_background(paths, &cwd, &[token_env, usage_state::TOKEN_ENV])?;
        Ok(Some((repos.join(", "), summary)))
    });
    match changed {
        Ok(None) => {}
        Ok(Some((repos, summary))) => println!(
            "librarian: installing the packages of {repos} in the background ({} is new or changed). Before you build or test there, wait until {} ends with `finished`",
            cloud_repos::SCRIPT,
            summary.display()
        ),
        Err(e) => println!("librarian: could not check {} ({e:#})", cloud_repos::SCRIPT),
    }
    drop(log);
    if let Ok(exe) = std::env::current_exe()
        && let Ok(out) = Command::new(exe).args(["status", "--warn"]).output()
    {
        print!("{}", String::from_utf8_lossy(&out.stdout));
    }
    ExitCode::SUCCESS
}

/// Send the session's health to Milestone, when this environment has a usage token and the
/// command runs as a hook. Returns the log line: nothing here may fail or delay the session by
/// more than a few seconds.
fn report_health(paths: &LibrarianPaths, update: health::Update, sync: health::Sync, github_token: bool) -> String {
    let Some(token) = usage_state::find_token(paths) else {
        return format!("health not reported: no usage token ({})", usage_state::TOKEN_ENV);
    };
    let Some(hook) = health::read_hook() else {
        return "health not reported: not run as a SessionStart hook".into();
    };
    // Without a config yet (the clone failed) there is no `exclude` to read. A config that is
    // there and invalid may have one: the report then goes without the repos.
    let config = usage_config(paths);
    let setup = usage::Setup::new(paths, config.as_ref().unwrap_or(&UsageConfig::default()));
    let Some(mut report) = health::build(&setup, &hook, update, sync, github_token) else {
        return "health not reported: this session's repos are in `[usage] exclude`".into();
    };
    if config.is_err() {
        report.repos.clear();
    }
    let sent = serde_json::to_string(&report)
        .map_err(anyhow::Error::from)
        .and_then(|body| setup.client().health(&token.value, &body));
    match sent {
        Ok(r) if r.ok() => format!("health reported to {}", setup.endpoint.url),
        Ok(r) => format!("health not reported: Milestone answered {}", r.error_message()),
        Err(e) => format!("health not reported: {e:#}"),
    }
}

fn cmd_claude_settings(paths: &LibrarianPaths, apply: bool, usage_hook: bool, json: bool) -> Result<ExitCode> {
    let report = claude_settings::run(paths, apply, usage_hook)?;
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

fn cmd_papercut(paths: &LibrarianPaths, action: PapercutAction) -> Result<ExitCode> {
    let now = Utc::now();
    match action {
        PapercutAction::Add {
            title,
            kind,
            target,
            owner,
            tried,
            expected,
            happened,
            workaround,
            suggested_fix,
            json,
        } => {
            let repo = std::env::current_dir()
                .ok()
                .and_then(|dir| git::run_in(&dir, &["remote", "get-url", "origin"]).ok())
                .and_then(|url| usage::normalize_remote(&url));
            let new = papercut::NewPapercut {
                title,
                kind,
                target,
                owner,
                repo,
                tried,
                expected,
                happened,
                workaround,
                suggested_fix,
            };
            print_logged(&papercut::add(paths, &new, now)?, json)?;
        }
        PapercutAction::Seen { id, note, json } => {
            print_logged(&papercut::seen(paths, &id, note.as_deref(), now)?, json)?;
        }
        PapercutAction::List { all, json } => {
            let mut found = papercut::load(paths)?;
            let closed = found.items.iter().filter(|p| !p.open).count();
            if !all {
                found.items.retain(|p| p.open);
            }
            if json {
                print_json(&found)?;
            } else {
                output::print_papercuts(&found, if all { 0 } else { closed });
            }
        }
        PapercutAction::Close { id, outcome, link, why, json } => {
            let closed = papercut::close(paths, &id, outcome, link.as_deref(), why.as_deref(), now)?;
            if json {
                print_json(&closed)?;
            } else {
                println!("{} {} closed as {}", "ok".green().bold(), closed.id, outcome.as_str());
            }
        }
    }
    Ok(ExitCode::SUCCESS)
}

fn print_logged(logged: &papercut::Logged, json: bool) -> Result<()> {
    if json {
        print_json(logged)?;
    } else {
        output::print_logged(logged);
    }
    if usage_state::is_remote() {
        eprintln!(
            "{} this cloud container is thrown away after the session, and {} with it: file it in the issue tracker too",
            "warn:".yellow().bold(),
            logged.papercut.file.display()
        );
    }
    Ok(())
}

fn cmd_report(paths: &LibrarianPaths, since: &str, unused_days: u32, json: bool) -> Result<ExitCode> {
    let since = status::parse_duration(since)?;
    let report = report::build(paths, &load_lock(paths)?, since, unused_days, Utc::now())?;
    if json {
        print_json(&report)?;
    } else {
        print!("{}", report.markdown());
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

fn cmd_usage(paths: &LibrarianPaths, action: UsageAction) -> Result<ExitCode> {
    match action {
        UsageAction::Connect { token_stdin, endpoint, name, no_backfill, json } => {
            cmd_usage_connect(paths, token_stdin, endpoint.as_deref(), name.as_deref(), no_backfill, json)
        }
        UsageAction::Disconnect { json } => cmd_usage_disconnect(paths, json),
        UsageAction::Push { since, session, dry_run, json } => cmd_usage_push(paths, &since, session, dry_run, json),
        UsageAction::Hook => {
            cmd_usage_hook();
            Ok(ExitCode::SUCCESS)
        }
        UsageAction::Status { check, json } => cmd_usage_status(paths, check, json),
        UsageAction::Show { since, by, json } => cmd_usage_show(paths, &since, by, json),
    }
}

/// `[usage]` of librarian.toml (empty without a librarian.toml). An invalid file is an error:
/// its `exclude` list must not be skipped.
fn usage_config(paths: &LibrarianPaths) -> Result<UsageConfig> {
    if !paths.config_file().exists() {
        return Ok(UsageConfig::default());
    }
    let config = Config::load(&paths.config_file())?;
    warn_unknown_keys(paths);
    Ok(config.usage)
}

fn print_json_line<T: Serialize>(value: &T) -> Result<()> {
    use std::io::Write;
    println!("{}", serde_json::to_string(value)?);
    std::io::stdout().flush()?;
    Ok(())
}

fn cmd_usage_connect(
    paths: &LibrarianPaths,
    token_stdin: bool,
    endpoint: Option<&str>,
    name: Option<&str>,
    no_backfill: bool,
    json: bool,
) -> Result<ExitCode> {
    use std::io::Read;
    let config = usage_config(paths)?;
    let mut machine = Machine::load(paths);
    if let Some(e) = endpoint {
        machine.endpoint = Some(usage_state::validate_endpoint(e)?);
    }
    if let Some(n) = name {
        let n = n.trim();
        if n.is_empty() || n.chars().count() > 100 {
            bail!("--name must be 1 to 100 characters");
        }
        machine.name = Some(n.to_string());
    }
    let setup = usage::Setup::with_machine(paths, &config, machine.clone());
    let client = setup.client();

    let token = if token_stdin {
        let mut buf = String::new();
        std::io::stdin().read_to_string(&mut buf).context("Could not read the token from stdin")?;
        let t = buf.trim().to_string();
        if t.is_empty() {
            bail!("--token-stdin: stdin is empty; pipe the token in, e.g. `printf %s \"$TOKEN\" | librarian usage connect --token-stdin`");
        }
        t
    } else if setup.remote {
        bail!(
            "In Claude Code cloud nothing is saved (the container is thrown away), so there is no device code here: {}",
            usage_state::cloud_token_hint(&setup.endpoint.url)
        );
    } else {
        let code = usage::device_start(&client, &format!("librarian on {}", setup.host))?;
        eprintln!(
            "Open {} to approve this machine (code {}). Waiting…",
            code.verification_uri_complete, code.user_code
        );
        if json {
            print_json_line(&serde_json::json!({ "event": "device_code", "device": code }))?;
        }
        usage::device_wait(&client, &code)?
    };
    let identity = usage::check_token(&client, &token)?;

    if setup.remote {
        let instructions = format!(
            "In Claude Code cloud nothing is saved: set {} in this environment's settings. The setup script cannot read that variable, so it adds the Stop hook with `librarian claude-settings --apply --usage-hook`.",
            usage_state::TOKEN_ENV
        );
        if json {
            print_json_line(&serde_json::json!({
                "event": "connected", "cloud": true, "saved": false, "endpoint": setup.endpoint,
                "host": setup.host, "identity": identity, "instructions": instructions,
            }))?;
        } else {
            println!("{} the token works: {}", "ok".green().bold(), identity.describe());
            println!("{instructions}");
        }
        return Ok(ExitCode::SUCCESS);
    }

    let token_file = usage_state::save_token(paths, &token)?;
    if machine != Machine::default() {
        machine.save(paths)?;
    }
    let hook = claude_settings::add_usage_hook(paths)?;
    let env_wins = std::env::var(usage_state::TOKEN_ENV).is_ok_and(|v| !v.trim().is_empty() && v.trim() != token);
    let backfill = (!no_backfill).then(|| {
        let saved = Token { value: token.clone(), file: Some(token_file.clone()) };
        let opts = PushOptions { since: chrono::Duration::days(usage::BACKFILL_DAYS), session: None, dry_run: false, skip_guarded: false };
        usage::push(&setup, Some(&saved), &opts)
    });
    let (backfill, backfill_error) = match backfill {
        None => (None, None),
        Some(Ok(r)) => {
            let err = r.errors.first().cloned();
            (Some(r), err)
        }
        Some(Err(e)) => (None, Some(format!("{e:#}"))),
    };
    if json {
        print_json_line(&serde_json::json!({
            "event": "connected", "cloud": false, "saved": true, "endpoint": setup.endpoint,
            "host": setup.host, "identity": identity, "token_file": token_file, "hook": hook,
            "env_token_wins": env_wins, "backfill": backfill, "backfill_error": backfill_error,
        }))?;
    } else {
        println!("{} connected to {} as {}", "ok".green().bold(), setup.endpoint.url, identity.describe());
        let access = if cfg!(unix) { " (readable only by you)" } else { "" };
        println!("Token saved to {}{access}; this machine reports as '{}'.", token_file.display(), setup.host);
        if hook.changed {
            println!("Added the Stop hook `librarian usage hook` to {}.", hook.settings_file.display());
            if let Some(b) = &hook.backup {
                println!("Backup of the previous file: {}", b.display());
            }
        } else {
            println!("The Stop hook `librarian usage hook` is already in {}.", hook.settings_file.display());
        }
        if env_wins {
            println!("{} {} is set in this environment and wins over the saved token", "warn:".yellow().bold(), usage_state::TOKEN_ENV);
        }
        match (&backfill, &backfill_error) {
            (_, Some(e)) => println!("{} sending the last {} days failed: {e}; run `librarian usage push` later", "error:".red().bold(), usage::BACKFILL_DAYS),
            (Some(r), None) => println!(
                "Sent the last {} days: {} session(s) accepted, {} unchanged, {} excluded.",
                usage::BACKFILL_DAYS, r.accepted, r.unchanged, r.excluded
            ),
            (None, None) => println!("No backfill (--no-backfill): sessions are sent from the next turn on."),
        }
        let has_skills = || load_config_or_default(paths).is_ok_and(|c| c.sources.iter().any(|s| s.is_milestone()));
        if identity.scope == "librarian" && !has_skills() {
            println!("This machine can also install your team's skills: `librarian add milestone`.");
        }
    }
    Ok(if backfill_error.is_some() { ExitCode::from(1) } else { ExitCode::SUCCESS })
}

fn cmd_usage_disconnect(paths: &LibrarianPaths, json: bool) -> Result<ExitCode> {
    let token_file = usage_state::token_file(paths);
    let token_deleted = usage_state::delete(&token_file)?;
    let machine_deleted = usage_state::delete(&usage_state::machine_file(paths))?;
    let hook = claude_settings::remove_usage_hook(paths)?;
    let env_token = std::env::var(usage_state::TOKEN_ENV).is_ok_and(|v| !v.trim().is_empty());
    if json {
        print_json(&serde_json::json!({
            "token_file": token_file, "token_deleted": token_deleted, "machine_file_deleted": machine_deleted,
            "hook_removed": hook.changed, "settings_file": hook.settings_file, "backup": hook.backup,
            "env_token_set": env_token,
        }))?;
    } else {
        if token_deleted {
            println!("Deleted {}.", token_file.display());
        } else {
            println!("No token file ({}).", token_file.display());
        }
        if hook.changed {
            println!("Removed the Stop hook `librarian usage hook` from {}.", hook.settings_file.display());
        } else {
            println!("No `librarian usage hook` Stop hook in {}.", hook.settings_file.display());
        }
        if env_token {
            println!("{} {} is still set, so reporting stays on until you unset it", "warn:".yellow().bold(), usage_state::TOKEN_ENV);
        } else {
            println!("{} usage reporting is off on this machine.", "ok".green().bold());
        }
    }
    Ok(ExitCode::SUCCESS)
}

fn cmd_usage_push(paths: &LibrarianPaths, since: &str, session: Option<String>, dry_run: bool, json: bool) -> Result<ExitCode> {
    let since = status::parse_duration(since)?;
    let config = usage_config(paths)?;
    let setup = usage::Setup::new(paths, &config);
    let token = usage_state::find_token(paths);
    let report = usage::push(&setup, token.as_ref(), &PushOptions { since, session, dry_run, skip_guarded: false })?;
    if json {
        print_json(&report)?;
    } else if dry_run {
        for p in &report.payloads {
            print_json(p)?;
        }
        eprintln!(
            "Dry run: {} session(s) in {} request(s) would go to {}; {} unchanged, {} excluded. Nothing was sent.",
            report.sent, report.requests, report.endpoint, report.unchanged, report.excluded
        );
    } else {
        output::print_usage_push(&report);
    }
    Ok(if report.errors.is_empty() { ExitCode::SUCCESS } else { ExitCode::from(1) })
}

/// The Stop hook: start `usage push --session <id>` detached and return at once. Every failure
/// (no stdin, bad JSON, no token, spawn error) is silent.
fn cmd_usage_hook() {
    use std::io::{IsTerminal, Read};
    let spawn = || -> Option<()> {
        if std::io::stdin().is_terminal() {
            return None;
        }
        let mut buf = String::new();
        std::io::stdin().take(1 << 20).read_to_string(&mut buf).ok()?;
        let v: serde_json::Value = serde_json::from_str(&buf).ok()?;
        let id = v.get("session_id")?.as_str()?.trim().to_string();
        if id.is_empty() || id.len() > 200 || !id.chars().all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_') {
            return None;
        }
        let paths = LibrarianPaths::detect().ok()?;
        // It sends the usage too, with the newest librarian. Two pushes at once could leave the
        // older one's numbers in Milestone.
        if background::from_stop(&paths) {
            return Some(());
        }
        usage_state::find_token(&paths)?;
        let mut cmd = std::process::Command::new(std::env::current_exe().ok()?);
        // The whole backlog, not only this session: a turn the user interrupted fires no Stop,
        // and subagents can write after it. Sessions unchanged since their last push are not read.
        cmd.args(["usage", "push", "--since", "7d"])
            .stdin(std::process::Stdio::null())
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null());
        background::detach(&mut cmd);
        cmd.spawn().ok()?;
        Some(())
    };
    let _ = spawn();
}

fn cmd_usage_status(paths: &LibrarianPaths, check: bool, json: bool) -> Result<ExitCode> {
    let config = usage_config(paths)?;
    let checks = usage_checks(paths, &config, true);
    let failing = checks.iter().any(|c| c.status == CheckStatus::Fail);
    if json {
        print_json(&serde_json::json!({ "ok": !failing, "checks": checks }))?;
    } else {
        output::print_usage_checks(&checks);
    }
    Ok(if check && failing { ExitCode::from(1) } else { ExitCode::SUCCESS })
}

fn cmd_usage_show(paths: &LibrarianPaths, since: &str, by: ShowBy, json: bool) -> Result<ExitCode> {
    let since = status::parse_duration(since)?;
    let config = usage_config(paths)?;
    let report = usage::show(paths, &config, since, by);
    if json {
        print_json(&report)?;
    } else {
        output::print_usage_show(&report);
    }
    Ok(ExitCode::SUCCESS)
}
