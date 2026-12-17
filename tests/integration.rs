use std::collections::BTreeSet;
use std::fs;
use std::path::Path;
use std::process::Command;
use tempfile::tempdir;

use the_librarian::config::{ArtifactKind, Config, Defaults, SourceConfig, Target};
use the_librarian::lock::Lockfile;
use the_librarian::paths::LibrarianPaths;
use the_librarian::state::MachineState;
use the_librarian::status::{CellState, build_status};
use the_librarian::sync::{SyncActionKind, SyncOptions, resolve_sources, run_sync};

fn git(dir: &Path, args: &[&str]) -> String {
    let out = Command::new("git")
        .args(args)
        .current_dir(dir)
        .env("GIT_AUTHOR_NAME", "Test")
        .env("GIT_AUTHOR_EMAIL", "test@example.com")
        .env("GIT_COMMITTER_NAME", "Test")
        .env("GIT_COMMITTER_EMAIL", "test@example.com")
        .output()
        .expect("git command failed");
    assert!(
        out.status.success(),
        "git {:?} failed: {}",
        args,
        String::from_utf8_lossy(&out.stderr)
    );
    String::from_utf8_lossy(&out.stdout).trim().to_string()
}

fn create_marketplace_repo(dir: &Path) -> String {
    git(dir, &["init", "-b", "main"]);
    fs::create_dir_all(dir.join(".claude-plugin")).unwrap();
    fs::write(
        dir.join(".claude-plugin/marketplace.json"),
        r#"{
  "name": "techguys",
  "plugins": [
    { "name": "engineering", "source": "./plugins/engineering" },
    { "name": "seo", "source": { "source": "github", "repo": "other/seo" } }
  ]
}"#,
    )
    .unwrap();

    fs::create_dir_all(dir.join("plugins/engineering/skills/grilling")).unwrap();
    fs::write(
        dir.join("plugins/engineering/skills/grilling/SKILL.md"),
        "---\nname: grilling\ndescription: Grill relentlessly\nmetadata:\n  version: 1.3.2\n---\nBody v1\n",
    )
    .unwrap();

    fs::create_dir_all(dir.join("plugins/engineering/commands")).unwrap();
    fs::write(
        dir.join("plugins/engineering/commands/build.md"),
        "---\ndescription: \"Build phase\"\ndisable-model-invocation: true\n---\nUse engineering:grilling for $ARGUMENTS.\n",
    )
    .unwrap();

    git(dir, &["add", "."]);
    git(dir, &["commit", "-m", "initial"]);
    git(dir, &["rev-parse", "HEAD"])
}

#[test]
fn end_to_end_marketplace_sync_status_drift_update_and_prune() {
    let remote_repo = tempdir().unwrap();
    let initial_sha = create_marketplace_repo(remote_repo.path());

    let fake_home = tempdir().unwrap();
    let paths = LibrarianPaths::with_home(fake_home.path());

    // Simulate Claude native plugin cache for techguys engineering@techguys
    let claude_cache = fake_home
        .path()
        .join(".claude/plugins/cache/techguys/engineering")
        .join(&initial_sha[..12]);
    fs::create_dir_all(claude_cache.join("skills/grilling")).unwrap();
    fs::copy(
        remote_repo
            .path()
            .join("plugins/engineering/skills/grilling/SKILL.md"),
        claude_cache.join("skills/grilling/SKILL.md"),
    )
    .unwrap();
    fs::create_dir_all(claude_cache.join("commands")).unwrap();
    fs::copy(
        remote_repo
            .path()
            .join("plugins/engineering/commands/build.md"),
        claude_cache.join("commands/build.md"),
    )
    .unwrap();
    fs::create_dir_all(paths.claude_installed_plugins_file().parent().unwrap()).unwrap();
    fs::write(
        paths.claude_installed_plugins_file(),
        serde_json::json!({
            "version": 2,
            "plugins": { "engineering@techguys": [{ "installPath": claude_cache, "gitCommitSha": initial_sha }] }
        })
        .to_string(),
    )
    .unwrap();

    // Pre-seed identical unmanaged skill in Cursor to verify safe adoption
    let cursor_grilling = paths.skill_install_path(Target::Cursor, "grilling");
    fs::create_dir_all(&cursor_grilling).unwrap();
    fs::copy(
        remote_repo
            .path()
            .join("plugins/engineering/skills/grilling/SKILL.md"),
        cursor_grilling.join("SKILL.md"),
    )
    .unwrap();

    // Pre-seed an unrelated unmanaged skill in Cursor that must never be touched
    let cursor_other = paths.skill_install_path(Target::Cursor, "custom-local");
    fs::create_dir_all(&cursor_other).unwrap();
    fs::write(cursor_other.join("SKILL.md"), "---\nname: custom-local\n---\nMine\n").unwrap();

    let mut config = Config {
        version: 1,
        usage: Default::default(),
        defaults: Defaults {
            targets: vec![Target::Cursor, Target::Codex, Target::Gemini],
        },
        sources: vec![SourceConfig {
            name: "techguys".into(),
            repo: remote_repo.path().to_string_lossy().to_string(),
            git_ref: None,
            plugins: vec!["engineering".into()],
            skills: vec![],
            targets: Some(vec![Target::Cursor, Target::Codex, Target::Gemini]),
            commands: true,
            ..Default::default()
        }],
    };
    let mut lock = Lockfile::default();
    let mut state = MachineState::default();

    // 1. Resolve + sync
    resolve_sources(&paths, &config, &mut lock, None).unwrap();
    let report = run_sync(&paths, &config, &lock, &mut state, SyncOptions::default()).unwrap();

    // Identical cursor skill was adopted, rest installed
    assert!(report.actions.iter().any(|a| {
        a.target == Target::Cursor
            && a.kind == ArtifactKind::Skill
            && a.name == "grilling"
            && a.action == SyncActionKind::Adopted
    }));
    assert_eq!(report.count(SyncActionKind::Installed), 5); // cursor cmd + codex skill/cmd + gemini skill/cmd

    // Verify translations
    let cursor_cmd = fs::read_to_string(
        paths
            .command_install_path(Target::Cursor, "build")
            .unwrap()
            .join("SKILL.md"),
    )
    .unwrap();
    assert!(!cursor_cmd.contains("engineering:grilling"));
    assert!(cursor_cmd.contains("name: build\n"));
    assert!(cursor_cmd.contains("disable-model-invocation: true\n"));
    assert!(cursor_cmd.contains("Use grilling for $ARGUMENTS."));

    let gemini_cmd = fs::read_to_string(
        paths
            .command_install_path(Target::Gemini, "build")
            .unwrap(),
    )
    .unwrap();
    let gemini_toml: toml::Value = toml::from_str(&gemini_cmd).unwrap();
    assert_eq!(gemini_toml["description"].as_str(), Some("Build phase"));
    assert!(gemini_toml["prompt"]
        .as_str()
        .unwrap()
        .contains("Use grilling for {{args}}."));

    // 2. Status shows Synced on Cursor/Codex/Gemini and Plugin on Claude
    let st = build_status(&paths, &config, &lock, &state, true, false).unwrap();
    assert!(!st.sources[0].upstream_outdated);
    let grilling_row = st
        .rows
        .iter()
        .find(|r| r.kind == ArtifactKind::Skill && r.name == "grilling")
        .unwrap();
    assert_eq!(grilling_row.version.as_deref(), Some("1.3.2"));
    assert_eq!(grilling_row.cells[&Target::Claude].state, CellState::Plugin);
    assert_eq!(grilling_row.cells[&Target::Cursor].state, CellState::Synced);
    assert_eq!(grilling_row.cells[&Target::Codex].state, CellState::Synced);
    assert_eq!(grilling_row.cells[&Target::Gemini].state, CellState::Synced);

    // 3. Edit Cursor skill locally -> detected as Drifted, protected on sync
    fs::write(cursor_grilling.join("SKILL.md"), "locally hacked").unwrap();
    let st_drift = build_status(&paths, &config, &lock, &state, false, false).unwrap();
    let grilling_drift = st_drift
        .rows
        .iter()
        .find(|r| r.kind == ArtifactKind::Skill && r.name == "grilling")
        .unwrap();
    assert_eq!(
        grilling_drift.cells[&Target::Cursor].state,
        CellState::Drifted
    );

    let sync_no_force =
        run_sync(&paths, &config, &lock, &mut state, SyncOptions::default()).unwrap();
    assert_eq!(sync_no_force.count(SyncActionKind::SkippedDrifted), 1);
    assert_eq!(
        fs::read_to_string(cursor_grilling.join("SKILL.md")).unwrap(),
        "locally hacked"
    );

    // 4. Push an upstream bump to remote repo -> status --remote detects outdated -> update bumps
    fs::write(
        remote_repo
            .path()
            .join("plugins/engineering/skills/grilling/SKILL.md"),
        "---\nname: grilling\ndescription: Grill relentlessly\nmetadata:\n  version: 1.4.0\n---\nBody v2\n",
    )
    .unwrap();
    git(remote_repo.path(), &["add", "."]);
    git(remote_repo.path(), &["commit", "-m", "bump grilling to 1.4.0"]);

    let st_remote = build_status(&paths, &config, &lock, &state, true, false).unwrap();
    assert!(st_remote.sources[0].upstream_outdated);

    resolve_sources(&paths, &config, &mut lock, Some(&BTreeSet::new())).unwrap();
    let upd = run_sync(
        &paths,
        &config,
        &lock,
        &mut state,
        SyncOptions {
            dry_run: false,
            force: true,
        },
    )
    .unwrap();
    assert!(upd.count(SyncActionKind::Updated) >= 3);

    // Claude native plugin is still on 1.3.2 -> status reports PluginDiff!
    let st_after = build_status(&paths, &config, &lock, &state, false, false).unwrap();
    let grilling_after = st_after
        .rows
        .iter()
        .find(|r| r.kind == ArtifactKind::Skill && r.name == "grilling")
        .unwrap();
    assert_eq!(grilling_after.version.as_deref(), Some("1.4.0"));
    assert_eq!(
        grilling_after.cells[&Target::Claude].state,
        CellState::PluginDiff
    );

    // 5. Remove source -> owned files pruned, unmanaged `custom-local` untouched
    config.sources.clear();
    lock.sources.clear();
    let pruned = run_sync(&paths, &config, &lock, &mut state, SyncOptions::default()).unwrap();
    assert_eq!(pruned.count(SyncActionKind::Pruned), 6);
    assert!(!cursor_grilling.exists());
    assert!(cursor_other.exists());
}

#[test]
fn detects_unmanaged_conflict_and_claude_duplicate() {
    let remote_repo = tempdir().unwrap();
    let sha = create_marketplace_repo(remote_repo.path());

    let fake_home = tempdir().unwrap();
    let paths = LibrarianPaths::with_home(fake_home.path());

    // Pre-existing DIFFERENT unmanaged skill in Cursor -> must be skipped unless --force
    let cursor_grilling = paths.skill_install_path(Target::Cursor, "grilling");
    fs::create_dir_all(&cursor_grilling).unwrap();
    fs::write(cursor_grilling.join("SKILL.md"), "different local version").unwrap();

    // Also simulate Claude native plugin AND a local ~/.claude/skills/grilling copy -> Duplicate!
    let claude_cache = fake_home
        .path()
        .join(".claude/plugins/cache/techguys/engineering")
        .join(&sha[..12]);
    fs::create_dir_all(claude_cache.join("skills/grilling")).unwrap();
    fs::copy(
        remote_repo
            .path()
            .join("plugins/engineering/skills/grilling/SKILL.md"),
        claude_cache.join("skills/grilling/SKILL.md"),
    )
    .unwrap();
    fs::create_dir_all(paths.claude_installed_plugins_file().parent().unwrap()).unwrap();
    fs::write(
        paths.claude_installed_plugins_file(),
        serde_json::json!({
            "version": 2,
            "plugins": { "engineering@techguys": [{ "installPath": claude_cache, "gitCommitSha": sha }] }
        })
        .to_string(),
    )
    .unwrap();

    let claude_local = paths.skill_install_path(Target::Claude, "grilling");
    fs::create_dir_all(&claude_local).unwrap();
    fs::write(claude_local.join("SKILL.md"), "duplicate copy").unwrap();

    let config = Config {
        version: 1,
        usage: Default::default(),
        defaults: Defaults {
            targets: vec![Target::Cursor],
        },
        sources: vec![SourceConfig {
            name: "techguys".into(),
            repo: remote_repo.path().to_string_lossy().to_string(),
            git_ref: None,
            plugins: vec!["engineering".into()],
            skills: vec![],
            targets: Some(vec![Target::Cursor]),
            commands: false,
            ..Default::default()
        }],
    };
    let mut lock = Lockfile::default();
    let mut state = MachineState::default();

    resolve_sources(&paths, &config, &mut lock, None).unwrap();
    let report = run_sync(&paths, &config, &lock, &mut state, SyncOptions::default()).unwrap();
    assert_eq!(report.count(SyncActionKind::SkippedUnmanaged), 1);
    assert_eq!(
        fs::read_to_string(cursor_grilling.join("SKILL.md")).unwrap(),
        "different local version"
    );

    let st = build_status(&paths, &config, &lock, &state, false, false).unwrap();
    let grilling_row = st
        .rows
        .iter()
        .find(|r| r.kind == ArtifactKind::Skill && r.name == "grilling")
        .unwrap();
    assert_eq!(
        grilling_row.cells[&Target::Claude].state,
        CellState::Duplicate
    );
    // Targeted by the source but blocked by a different unmanaged copy
    assert_eq!(
        grilling_row.cells[&Target::Cursor].state,
        CellState::Conflict
    );
}

fn write_installed_plugin(paths: &LibrarianPaths, plugin_id: &str, cache: &Path, sha: &str) {
    fs::create_dir_all(paths.claude_installed_plugins_file().parent().unwrap()).unwrap();
    fs::write(
        paths.claude_installed_plugins_file(),
        serde_json::json!({
            "version": 2,
            "plugins": { plugin_id: [{ "installPath": cache, "gitCommitSha": sha }] }
        })
        .to_string(),
    )
    .unwrap();
}

/// A source that targets Claude gets no copy in ~/.claude of what Claude's native plugin already
/// loads (the organization's plugin on a laptop), and a full copy where that plugin is not
/// installed (Claude Code cloud, where organization plugins do not load).
#[test]
fn claude_copy_is_skipped_only_where_the_native_plugin_provides_it() {
    let remote_repo = tempdir().unwrap();
    let sha = create_marketplace_repo(remote_repo.path());
    let config = Config {
        version: 1,
        usage: Default::default(),
        defaults: Defaults {
            targets: vec![Target::Claude, Target::Cursor],
        },
        sources: vec![SourceConfig {
            name: "techguys".into(),
            repo: remote_repo.path().to_string_lossy().to_string(),
            plugins: vec!["engineering".into()],
            commands: true,
            ..Default::default()
        }],
    };
    let plugin_cache = |home: &Path| {
        let cache = home.join(".claude/plugins/cache/techguys/engineering").join(&sha[..12]);
        fs::create_dir_all(cache.join("skills/grilling")).unwrap();
        fs::copy(
            remote_repo.path().join("plugins/engineering/skills/grilling/SKILL.md"),
            cache.join("skills/grilling/SKILL.md"),
        )
        .unwrap();
        fs::create_dir_all(cache.join("commands")).unwrap();
        fs::copy(
            remote_repo.path().join("plugins/engineering/commands/build.md"),
            cache.join("commands/build.md"),
        )
        .unwrap();
        cache
    };

    // Laptop: engineering@techguys is installed natively.
    let laptop = tempdir().unwrap();
    let paths = LibrarianPaths::with_home(laptop.path());
    write_installed_plugin(&paths, "engineering@techguys", &plugin_cache(laptop.path()), &sha);
    let mut lock = Lockfile::default();
    let mut state = MachineState::default();
    resolve_sources(&paths, &config, &mut lock, None).unwrap();
    let report = run_sync(&paths, &config, &lock, &mut state, SyncOptions::default()).unwrap();
    assert!(report.actions.iter().all(|a| a.target != Target::Claude), "{report:?}");
    assert!(!paths.skill_install_path(Target::Claude, "grilling").exists());
    assert!(paths.skill_install_path(Target::Cursor, "grilling").exists());
    let st = build_status(&paths, &config, &lock, &state, false, false).unwrap();
    for row in st.rows.iter().filter(|r| r.source == "techguys") {
        assert_eq!(row.cells[&Target::Claude].state, CellState::Plugin, "{}", row.name);
    }

    // A plugin with another name that has a skill called `grilling` does not count.
    let other = tempdir().unwrap();
    let paths = LibrarianPaths::with_home(other.path());
    write_installed_plugin(&paths, "grill-kit@elsewhere", &plugin_cache(other.path()), &sha);
    let mut lock = Lockfile::default();
    let mut state = MachineState::default();
    resolve_sources(&paths, &config, &mut lock, None).unwrap();
    run_sync(&paths, &config, &lock, &mut state, SyncOptions::default()).unwrap();
    assert!(paths.skill_install_path(Target::Claude, "grilling").join("SKILL.md").is_file());

    // Cloud: no native plugin, so Claude gets the copies.
    let cloud = tempdir().unwrap();
    let paths = LibrarianPaths::with_home(cloud.path());
    let mut lock = Lockfile::default();
    let mut state = MachineState::default();
    resolve_sources(&paths, &config, &mut lock, None).unwrap();
    run_sync(&paths, &config, &lock, &mut state, SyncOptions::default()).unwrap();
    assert!(paths.skill_install_path(Target::Claude, "grilling").join("SKILL.md").is_file());
    assert!(paths.command_install_path(Target::Claude, "build").unwrap().is_file());
    let st = build_status(&paths, &config, &lock, &state, false, false).unwrap();
    let grilling = st.rows.iter().find(|r| r.name == "grilling").unwrap();
    assert_eq!(grilling.cells[&Target::Claude].state, CellState::Synced);

    // The plugin gets installed later: the next sync removes librarian's copies, so it loads once.
    write_installed_plugin(&paths, "engineering@techguys", &plugin_cache(cloud.path()), &sha);
    let report = run_sync(&paths, &config, &lock, &mut state, SyncOptions::default()).unwrap();
    assert_eq!(report.count(SyncActionKind::Pruned), 2, "{report:?}");
    assert!(!paths.skill_install_path(Target::Claude, "grilling").exists());
    assert!(!paths.command_install_path(Target::Claude, "build").unwrap().exists());
}
