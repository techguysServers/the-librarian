use anyhow::{Result, bail};
use clap::Parser;
use colored::Colorize;
use std::collections::BTreeSet;
use std::fs;
use std::process::ExitCode;

use the_librarian::cli::{Cli, Commands};
use the_librarian::config::{
    Config, SourceConfig, Target, infer_source_name, normalize_repo_url, starter_toml,
};
use the_librarian::lock::Lockfile;
use the_librarian::paths::LibrarianPaths;
use the_librarian::state::MachineState;
use the_librarian::sync::SyncOptions;
use the_librarian::{output, status, sync};

fn main() -> ExitCode {
    match run() {
        Ok(()) => ExitCode::SUCCESS,
        Err(err) => {
            eprintln!("{} {:#}", "error:".red().bold(), err);
            ExitCode::FAILURE
        }
    }
}

fn run() -> Result<()> {
    let cli = Cli::parse();
    let paths = LibrarianPaths::detect()?;

    match cli.command {
        Commands::Init { force } => cmd_init(&paths, force),
        Commands::Status { remote, all, json } => cmd_status(&paths, remote, all, json),
        Commands::Sync {
            dry_run,
            force,
            json,
        } => cmd_sync(&paths, SyncOptions { dry_run, force }, json),
        Commands::Update {
            sources,
            dry_run,
            force,
            json,
        } => cmd_update(&paths, sources, SyncOptions { dry_run, force }, json),
        Commands::Add {
            repo,
            name,
            git_ref,
            plugins,
            skills,
            targets,
            no_commands,
            dry_run,
            force,
        } => cmd_add(
            &paths,
            repo,
            name,
            git_ref,
            plugins,
            skills,
            targets,
            !no_commands,
            SyncOptions { dry_run, force },
        ),
        Commands::Remove {
            name,
            dry_run,
            force,
        } => cmd_remove(&paths, &name, SyncOptions { dry_run, force }),
    }
}

fn cmd_init(paths: &LibrarianPaths, force: bool) -> Result<()> {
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
    println!("Next: `librarian add techguysServers/skills --name techguys --plugin engineering,project-management --targets cursor,codex,gemini`");
    Ok(())
}

fn cmd_status(paths: &LibrarianPaths, remote: bool, all: bool, json: bool) -> Result<()> {
    let config = Config::load(&paths.config_file())?;
    let lock = Lockfile::load_or_default(&paths.lock_file())?;
    let state = MachineState::load_or_default(&paths.state_file())?;

    let report = status::build_status(paths, &config, &lock, &state, remote, all)?;
    if json {
        println!("{}", serde_json::to_string_pretty(&report)?);
    } else {
        output::print_status(&report);
    }
    Ok(())
}

fn cmd_sync(paths: &LibrarianPaths, opts: SyncOptions, json: bool) -> Result<()> {
    let config = Config::load(&paths.config_file())?;
    let mut lock = Lockfile::load_or_default(&paths.lock_file())?;
    let mut state = MachineState::load_or_default(&paths.state_file())?;

    let lock_warnings = sync::resolve_sources(paths, &config, &mut lock, None)?;
    if !opts.dry_run {
        lock.save(&paths.lock_file())?;
    }

    let mut report = sync::run_sync(paths, &config, &lock, &mut state, opts)?;
    report.warnings.extend(lock_warnings);

    if !opts.dry_run {
        state.save(&paths.state_file())?;
    }

    if json {
        println!("{}", serde_json::to_string_pretty(&report)?);
    } else {
        output::print_sync_report(&report);
    }
    Ok(())
}

fn cmd_update(
    paths: &LibrarianPaths,
    sources: Vec<String>,
    opts: SyncOptions,
    json: bool,
) -> Result<()> {
    let config = Config::load(&paths.config_file())?;
    for name in &sources {
        if !config.sources.iter().any(|s| s.name == *name) {
            bail!("Unknown source '{}' in librarian.toml", name);
        }
    }

    let mut lock = Lockfile::load_or_default(&paths.lock_file())?;
    let mut state = MachineState::load_or_default(&paths.state_file())?;

    let filter: BTreeSet<String> = sources.into_iter().collect();
    let lock_warnings = sync::resolve_sources(paths, &config, &mut lock, Some(&filter))?;
    if !opts.dry_run {
        lock.save(&paths.lock_file())?;
    }

    let mut report = sync::run_sync(paths, &config, &lock, &mut state, opts)?;
    report.warnings.extend(lock_warnings);

    if !opts.dry_run {
        state.save(&paths.state_file())?;
    }

    if json {
        println!("{}", serde_json::to_string_pretty(&report)?);
    } else {
        output::print_sync_report(&report);
    }
    Ok(())
}

#[allow(clippy::too_many_arguments)]
fn cmd_add(
    paths: &LibrarianPaths,
    repo: String,
    name: Option<String>,
    git_ref: Option<String>,
    plugins: Vec<String>,
    skills: Vec<String>,
    targets: Option<Vec<Target>>,
    commands: bool,
    opts: SyncOptions,
) -> Result<()> {
    let config_path = paths.config_file();
    let mut config = if config_path.exists() {
        Config::load(&config_path)?
    } else {
        Config::default()
    };

    let normalized_repo = normalize_repo_url(&repo);
    let source_name = name.unwrap_or_else(|| infer_source_name(&normalized_repo));

    sync::add_source_to_config(
        &mut config,
        SourceConfig {
            name: source_name.clone(),
            repo: normalized_repo,
            git_ref,
            plugins,
            skills,
            targets,
            commands,
        },
    )?;

    let mut lock = Lockfile::load_or_default(&paths.lock_file())?;
    let mut state = MachineState::load_or_default(&paths.state_file())?;

    let mut filter = BTreeSet::new();
    filter.insert(source_name.clone());
    let lock_warnings = sync::resolve_sources(paths, &config, &mut lock, Some(&filter))?;

    let mut report = sync::run_sync(paths, &config, &lock, &mut state, opts)?;
    report.warnings.extend(lock_warnings);

    if !opts.dry_run {
        config.save(&config_path)?;
        lock.save(&paths.lock_file())?;
        state.save(&paths.state_file())?;
    }

    output::print_sync_report(&report);
    Ok(())
}

fn cmd_remove(paths: &LibrarianPaths, name: &str, opts: SyncOptions) -> Result<()> {
    let config_path = paths.config_file();
    let mut config = Config::load(&config_path)?;
    if !sync::remove_source_from_config(&mut config, name) {
        bail!("Source '{}' not found in {}", name, config_path.display());
    }

    let mut lock = Lockfile::load_or_default(&paths.lock_file())?;
    lock.sources.remove(name);

    let mut state = MachineState::load_or_default(&paths.state_file())?;
    let report = sync::run_sync(paths, &config, &lock, &mut state, opts)?;

    if !opts.dry_run {
        config.save(&config_path)?;
        lock.save(&paths.lock_file())?;
        state.save(&paths.state_file())?;
    }

    output::print_sync_report(&report);
    Ok(())
}
