use anyhow::{Result, bail};
use clap::Parser;
use colored::Colorize;
use serde::Serialize;
use std::collections::BTreeSet;
use std::fs;
use std::path::Path;
use std::process::ExitCode;

use the_librarian::changes::compare_locks;
use the_librarian::cli::{Cli, Commands};
use the_librarian::config::{
    ArtifactKind, Config, SourceConfig, Target, infer_source_name, normalize_repo_url, starter_toml,
};
use the_librarian::doctor::{Severity, run_doctor};
use the_librarian::frontmatter::parse_markdown;
use the_librarian::lock::Lockfile;
use the_librarian::paths::LibrarianPaths;
use the_librarian::refs::{RefContext, rewrite_refs};
use the_librarian::state::MachineState;
use the_librarian::sync::{SyncOptions, SyncReport};
use the_librarian::{explain, git, output, scaffold, stats, status, sync, view};

fn main() -> ExitCode {
    match run() {
        Ok(code) => code,
        Err(err) => {
            eprintln!("{} {:#}", "error:".red().bold(), err);
            ExitCode::FAILURE
        }
    }
}

fn run() -> Result<ExitCode> {
    let cli = Cli::parse();
    let paths = LibrarianPaths::detect()?;

    match cli.command {
        Commands::Init { force } => cmd_init(&paths, force),
        Commands::Status { remote, all, check, quiet, json } => {
            cmd_status(&paths, remote, all, check, quiet, json)
        }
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
            web,
            dry_run,
            force,
            json,
        } => {
            let source = build_source(&paths, repo, name, git_ref, local, plugins, skills, targets, !no_commands, !no_rules, web)?;
            cmd_add(&paths, source, SyncOptions { dry_run, force }, json)
        }
        Commands::Remove { name, dry_run, force, json } => {
            cmd_remove(&paths, &name, SyncOptions { dry_run, force }, json)
        }
        Commands::New { kind, name, description, source, sync, json } => {
            cmd_new(&paths, kind, &name, description.as_deref(), &source, sync, json)
        }
        Commands::Adopt { names, from, kind, source, dry_run, force, json } => {
            cmd_adopt(&paths, &names, from, kind, &source, SyncOptions { dry_run, force }, json)
        }
        Commands::Doctor { remote, strict, json } => cmd_doctor(&paths, remote, strict, json),
        Commands::Explain { name, days, json } => cmd_explain(&paths, &name, days, json),
        Commands::Stats { days, json } => cmd_stats(&paths, days, json),
        Commands::View { name, local, print, days } => cmd_view(&paths, &name, local, print, days),
        Commands::Rules { target } => cmd_rules(&paths, target),
    }
}

fn print_json<T: Serialize>(value: &T) -> Result<()> {
    println!("{}", serde_json::to_string_pretty(value)?);
    Ok(())
}

fn load_config(paths: &LibrarianPaths) -> Result<Config> {
    Config::load(&paths.config_file())
}

fn load_config_or_default(paths: &LibrarianPaths) -> Result<Config> {
    if paths.config_file().exists() {
        load_config(paths)
    } else {
        Ok(Config::default())
    }
}

fn cmd_init(paths: &LibrarianPaths, force: bool) -> Result<ExitCode> {
    let config_path = paths.config_file();
    if config_path.exists() && !force {
        bail!(
            "{} already exists (pass --force to overwrite)",
            config_path.display()
        );
    }
    fs::create_dir_all(&paths.config_dir)?;
    fs::write(&config_path, starter_toml())?;
    println!("Created {}", config_path.display());
    println!("Next:");
    println!("  librarian add techguysServers/skills --name techguys --plugin engineering,project-management --targets cursor,codex,gemini");
    println!("  librarian new skill my-first-skill -d \"What it does and when to use it\"");
    Ok(ExitCode::SUCCESS)
}

fn cmd_status(
    paths: &LibrarianPaths,
    remote: bool,
    all: bool,
    check: bool,
    quiet: bool,
    json: bool,
) -> Result<ExitCode> {
    let config = load_config(paths)?;
    let lock = Lockfile::load_or_default(&paths.lock_file())?;
    let state = MachineState::load_or_default(&paths.state_file())?;

    let report = status::build_status(paths, &config, &lock, &state, remote, all)?;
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

/// `sync` (update = None) or `update` (Some(source names), empty = all).
fn cmd_sync(
    paths: &LibrarianPaths,
    update: Option<Vec<String>>,
    opts: SyncOptions,
    json: bool,
) -> Result<ExitCode> {
    let config = load_config(paths)?;
    let filter = match &update {
        Some(names) => {
            check_source_names(&config, names)?;
            Some(names.iter().cloned().collect::<BTreeSet<String>>())
        }
        None => None,
    };
    let mut lock = Lockfile::load_or_default(&paths.lock_file())?;
    let mut state = MachineState::load_or_default(&paths.state_file())?;
    let report = resolve_and_sync(paths, &config, &mut lock, &mut state, filter.as_ref(), opts)?;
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
    Ok(ExitCode::SUCCESS)
}

fn cmd_diff(paths: &LibrarianPaths, sources: Vec<String>, patch: bool, json: bool) -> Result<ExitCode> {
    let config = load_config(paths)?;
    check_source_names(&config, &sources)?;
    let lock = Lockfile::load_or_default(&paths.lock_file())?;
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
    web: Option<String>,
) -> Result<SourceConfig> {
    let expanded = paths.resolve_user_path(&repo);
    let looks_local = local || repo.starts_with('~') || repo.starts_with('.') || repo.starts_with('/');
    let (repo_url, path) = if local {
        if !expanded.is_dir() {
            bail!("{} is not a directory", expanded.display());
        }
        (String::new(), Some(fs::canonicalize(&expanded)?.to_string_lossy().to_string()))
    } else if looks_local {
        let abs = fs::canonicalize(&expanded)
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
        web,
    })
}

fn cmd_add(paths: &LibrarianPaths, source: SourceConfig, opts: SyncOptions, json: bool) -> Result<ExitCode> {
    let mut config = load_config_or_default(paths)?;
    let name = source.name.clone();
    sync::add_source_to_config(&mut config, source)?;

    let mut lock = Lockfile::load_or_default(&paths.lock_file())?;
    let mut state = MachineState::load_or_default(&paths.state_file())?;
    let filter = BTreeSet::from([name]);
    let report = resolve_and_sync(paths, &config, &mut lock, &mut state, Some(&filter), opts)?;
    finish(paths, Some(&config), &lock, &state, &report, opts, json)
}

fn cmd_remove(paths: &LibrarianPaths, name: &str, opts: SyncOptions, json: bool) -> Result<ExitCode> {
    let mut config = load_config(paths)?;
    if !sync::remove_source_from_config(&mut config, name) {
        bail!("Source '{}' not found in {}", name, paths.config_file().display());
    }
    let mut lock = Lockfile::load_or_default(&paths.lock_file())?;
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
    targets: Vec<Target>,
    #[serde(skip_serializing_if = "Option::is_none")]
    sync: Option<SyncReport>,
}

fn cmd_new(
    paths: &LibrarianPaths,
    kind: ArtifactKind,
    name: &str,
    description: Option<&str>,
    source: &str,
    sync_now: bool,
    json: bool,
) -> Result<ExitCode> {
    let mut config = load_config_or_default(paths)?;
    let dir = scaffold::ensure_local_source(paths, &mut config, source, false)?;
    let file = scaffold::create(&dir, kind, name, description)?;
    config.save(&paths.config_file())?;
    let targets = config
        .sources
        .iter()
        .find(|s| s.name == source)
        .map(|s| s.effective_targets(&config.defaults).to_vec())
        .unwrap_or_default();

    let report = if sync_now {
        let mut lock = Lockfile::load_or_default(&paths.lock_file())?;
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
        print_json(&Created { kind, name, source, file: &file, targets, sync: report })?;
        return Ok(ExitCode::SUCCESS);
    }
    println!("{} {kind} {} in source '{source}'", "Created".green().bold(), file.display());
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
    Ok(ExitCode::SUCCESS)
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
    let mut lock = Lockfile::load_or_default(&paths.lock_file())?;
    let report = resolve_and_sync(paths, &config, &mut lock, &mut state, None, opts)?;
    lock.save(&paths.lock_file())?;
    state.save(&paths.state_file())?;

    if json {
        print_json(&Adopted { adopted: items, sync: Some(report) })?;
        return Ok(ExitCode::SUCCESS);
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
    Ok(ExitCode::SUCCESS)
}

fn cmd_doctor(paths: &LibrarianPaths, remote: bool, strict: bool, json: bool) -> Result<ExitCode> {
    let config = load_config(paths)?;
    let lock = Lockfile::load_or_default(&paths.lock_file())?;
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
    let lock = Lockfile::load_or_default(&paths.lock_file())?;
    let state = MachineState::load_or_default(&paths.state_file())?;
    let e = explain::explain(paths, &config, &lock, &state, name, days)?;
    if json {
        print_json(&e)?;
    } else {
        output::print_explain(&e);
    }
    Ok(ExitCode::SUCCESS)
}

fn cmd_stats(paths: &LibrarianPaths, days: u32, json: bool) -> Result<ExitCode> {
    let lock = Lockfile::load_or_default(&paths.lock_file())?;
    let report = stats::build_stats(paths, &lock, days)?;
    if json {
        print_json(&report)?;
    } else {
        output::print_stats(&report);
    }
    Ok(ExitCode::SUCCESS)
}

fn cmd_view(paths: &LibrarianPaths, name: &str, local: bool, print: bool, days: u32) -> Result<ExitCode> {
    let config = load_config_or_default(paths)?;
    let lock = Lockfile::load_or_default(&paths.lock_file())?;
    let state = MachineState::load_or_default(&paths.state_file())?;
    let items = view::collect_items(paths, &config, &lock, &state, days)?;
    let Some(item) = view::find(&items, name) else {
        bail!("'{name}' is not a skill, command or rule your CLIs load. `librarian status --all` lists them.");
    };

    let (target, what) = match (&item.web_url, local) {
        (Some(url), false) => (url.clone(), format!("on {}", view::web_label(url))),
        _ => {
            let page = view::render_item_page(
                &paths.data_dir.join("view"),
                item,
                &items,
                &RefContext::from_lock(&lock),
                days,
            )?;
            (page.display().to_string(), "as a local page".to_string())
        }
    };

    if print {
        println!("{target}");
        return Ok(ExitCode::SUCCESS);
    }
    match view::open_in_browser(&target) {
        Ok(()) => println!("Opened {} {what}: {target}", item.name),
        Err(e) => println!("Could not open a browser ({e}). Open this yourself:\n{target}"),
    }
    Ok(ExitCode::SUCCESS)
}

/// Rules for one CLI as plain text (for CLIs where they must be pasted into settings).
fn cmd_rules(paths: &LibrarianPaths, target: Target) -> Result<ExitCode> {
    let config = load_config(paths)?;
    let lock = Lockfile::load_or_default(&paths.lock_file())?;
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
