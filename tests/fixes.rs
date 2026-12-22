//! Regression tests for the bugs found on a real setup (v1.0.1).
mod common;

use std::collections::BTreeSet;
use std::fs;
use tempfile::tempdir;

use common::{commit_all, create_marketplace, git, write};
use the_librarian::config::{ArtifactKind, Config, Defaults, SourceConfig, Target};
use the_librarian::lock::Lockfile;
use the_librarian::paths::LibrarianPaths;
use the_librarian::state::MachineState;
use the_librarian::status::build_status;
use the_librarian::sync::{SyncActionKind, SyncOptions, resolve_sources, run_sync};

fn config_for(repo: &str, targets: Vec<Target>) -> Config {
    Config {
        version: 1,
        usage: Default::default(),
        defaults: Defaults { targets: targets.clone() },
        sources: vec![SourceConfig {
            name: "tg".into(),
            repo: repo.into(),
            plugins: vec!["engineering".into(), "pm".into()],
            targets: Some(targets),
            commands: true,
            rules: true,
            ..Default::default()
        }],
    }
}

#[test]
fn skills_get_plugin_refs_translated_but_templates_and_unknown_refs_do_not() {
    let repo = tempdir().unwrap();
    create_marketplace(repo.path());
    let home = tempdir().unwrap();
    let paths = LibrarianPaths::with_home(home.path());
    let config = config_for(&repo.path().to_string_lossy(), vec![Target::Cursor]);
    let mut lock = Lockfile::default();
    let mut state = MachineState::default();

    resolve_sources(&paths, &config, &mut lock, None).unwrap();
    run_sync(&paths, &config, &lock, &mut state, SyncOptions::default()).unwrap();

    let skill = paths.skill_install_path(Target::Cursor, "grilling");
    assert_eq!(
        fs::read_to_string(skill.join("SKILL.md")).unwrap().lines().last().unwrap(),
        "After grilling, run /review and load linear."
    );
    // CI templates are written into other repos where the namespaced name is right. Templates
    // are copied as checked out, so a Windows checkout has CRLF endings.
    assert_eq!(
        fs::read_to_string(skill.join("templates/ci.yml")).unwrap().replace("\r\n", "\n"),
        "prompt: /engineering:review\n"
    );
    // A reference to a skill that does not exist is left for `doctor` to report.
    let linear = paths.skill_install_path(Target::Cursor, "linear");
    assert!(fs::read_to_string(linear.join("SKILL.md")).unwrap().contains("engineering:coding-standards"));

    // Translated content is what gets recorded: the next sync is a no-op and status is clean.
    let again = run_sync(&paths, &config, &lock, &mut state, SyncOptions::default()).unwrap();
    assert_eq!(again.count(SyncActionKind::UpToDate), again.actions.len());
    let st = build_status(&paths, &config, &lock, &state, false, false).unwrap();
    assert!(st.problems().iter().all(|p| !p.contains("cursor")), "{:?}", st.problems());
}

#[test]
fn installs_made_before_translation_existed_are_upgraded_in_place() {
    let repo = tempdir().unwrap();
    create_marketplace(repo.path());
    let home = tempdir().unwrap();
    let paths = LibrarianPaths::with_home(home.path());
    let config = config_for(&repo.path().to_string_lossy(), vec![Target::Gemini]);
    let mut lock = Lockfile::default();
    resolve_sources(&paths, &config, &mut lock, None).unwrap();

    // v1.0 copied skills verbatim and recorded the source hash as the installed hash.
    let mut state = MachineState::default();
    run_sync(&paths, &config, &lock, &mut state, SyncOptions::default()).unwrap();
    let dest = paths.skill_install_path(Target::Gemini, "grilling");
    let raw = repo.path().join("plugins/engineering/skills/grilling");
    fs::remove_dir_all(&dest).unwrap();
    fs::create_dir_all(dest.join("templates")).unwrap();
    fs::copy(raw.join("SKILL.md"), dest.join("SKILL.md")).unwrap();
    fs::copy(raw.join("templates/ci.yml"), dest.join("templates/ci.yml")).unwrap();
    let key = MachineState::key(Target::Gemini, ArtifactKind::Skill, "grilling");
    let rec = state.installed.get_mut(&key).unwrap();
    rec.installed_hash = rec.source_hash.clone();

    let report = run_sync(&paths, &config, &lock, &mut state, SyncOptions::default()).unwrap();
    assert!(report.actions.iter().any(|a| a.name == "grilling" && a.action == SyncActionKind::Updated));
    assert!(fs::read_to_string(dest.join("SKILL.md")).unwrap().contains("run /review"));
}

#[test]
fn noop_sync_leaves_lockfile_byte_identical() {
    let repo = tempdir().unwrap();
    create_marketplace(repo.path());
    let home = tempdir().unwrap();
    let paths = LibrarianPaths::with_home(home.path());
    let config = config_for(&repo.path().to_string_lossy(), vec![Target::Cursor]);

    let mut lock = Lockfile::default();
    resolve_sources(&paths, &config, &mut lock, None).unwrap();
    lock.save(&paths.lock_file()).unwrap();
    let first = fs::read_to_string(paths.lock_file()).unwrap();

    std::thread::sleep(std::time::Duration::from_millis(5));
    let mut reloaded = Lockfile::load_or_default(&paths.lock_file()).unwrap();
    resolve_sources(&paths, &config, &mut reloaded, None).unwrap();
    reloaded.save(&paths.lock_file()).unwrap();
    assert_eq!(first, fs::read_to_string(paths.lock_file()).unwrap());

    // An update that finds nothing new is also a no-op.
    resolve_sources(&paths, &config, &mut reloaded, Some(&BTreeSet::new())).unwrap();
    reloaded.save(&paths.lock_file()).unwrap();
    assert_eq!(first, fs::read_to_string(paths.lock_file()).unwrap());
}

#[test]
fn remote_check_is_not_fooled_by_annotated_tags() {
    let repo = tempdir().unwrap();
    create_marketplace(repo.path());
    git(repo.path(), &["tag", "-a", "v1.0", "-m", "release"]);
    let home = tempdir().unwrap();
    let paths = LibrarianPaths::with_home(home.path());
    let mut config = config_for(&repo.path().to_string_lossy(), vec![Target::Cursor]);
    config.sources[0].git_ref = Some("v1.0".into());

    let mut lock = Lockfile::default();
    resolve_sources(&paths, &config, &mut lock, None).unwrap();
    let st = build_status(&paths, &config, &lock, &MachineState::default(), true, false).unwrap();
    assert_eq!(st.sources[0].remote_error, None);
    assert!(!st.sources[0].upstream_outdated, "tag object sha mistaken for a new commit");

    // A real new commit on main does not move a tag pin either.
    write(&repo.path().join("plugins/engineering/skills/grilling/SKILL.md"), "---\nname: grilling\ndescription: v2\n---\nv2\n");
    commit_all(repo.path(), "v2");
    let st = build_status(&paths, &config, &lock, &MachineState::default(), true, false).unwrap();
    assert!(!st.sources[0].upstream_outdated);
}

#[test]
fn empty_plugins_warn_and_agents_dir_is_visible() {
    let repo = tempdir().unwrap();
    create_marketplace(repo.path());
    let home = tempdir().unwrap();
    let paths = LibrarianPaths::with_home(home.path());
    let config = config_for(&repo.path().to_string_lossy(), vec![Target::Cursor]);

    let mut lock = Lockfile::default();
    let warnings = resolve_sources(&paths, &config, &mut lock, None).unwrap();
    assert!(warnings.iter().any(|w| w.contains("Plugin 'pm'") && w.contains("nothing to install")), "{warnings:?}");

    write(&paths.skill_install_path(Target::Agents, "copywriting").join("SKILL.md"), "---\nname: copywriting\n---\nx\n");
    let st = build_status(&paths, &config, &lock, &MachineState::default(), false, true).unwrap();
    assert!(st.targets.contains(&Target::Agents));
    assert!(st.rows.iter().any(|r| r.name == "copywriting"));
}

#[test]
fn status_problems_drive_check_exit_code() {
    let repo = tempdir().unwrap();
    create_marketplace(repo.path());
    let home = tempdir().unwrap();
    let paths = LibrarianPaths::with_home(home.path());
    let config = config_for(&repo.path().to_string_lossy(), vec![Target::Cursor]);
    let mut lock = Lockfile::default();
    let mut state = MachineState::default();
    resolve_sources(&paths, &config, &mut lock, None).unwrap();
    run_sync(&paths, &config, &lock, &mut state, SyncOptions::default()).unwrap();
    assert!(build_status(&paths, &config, &lock, &state, false, false).unwrap().problems().is_empty());

    fs::write(paths.skill_install_path(Target::Cursor, "linear").join("SKILL.md"), "hacked").unwrap();
    let problems = build_status(&paths, &config, &lock, &state, false, false).unwrap().problems();
    assert_eq!(problems.len(), 1);
    assert!(problems[0].contains("'linear' on cursor: edited locally"));
}

#[test]
fn codex_skills_live_in_agents_folder_and_v1_installs_move_there() {
    use the_librarian::hash::hash_dir;
    use the_librarian::state::InstalledRecord;

    let repo = tempdir().unwrap();
    create_marketplace(repo.path());
    let home = tempdir().unwrap();
    let paths = LibrarianPaths::with_home(home.path());
    // Both codex and agents targeted: they share ~/.agents/skills, so one install each.
    let config = config_for(&repo.path().to_string_lossy(), vec![Target::Codex, Target::Agents]);
    let mut lock = Lockfile::default();
    resolve_sources(&paths, &config, &mut lock, None).unwrap();

    // A v1.0 install: grilling copied into ~/.codex/skills and recorded under codex.
    let legacy = home.path().join(".codex/skills/grilling");
    let src = repo.path().join("plugins/engineering/skills/grilling");
    fs::create_dir_all(legacy.join("templates")).unwrap();
    fs::copy(src.join("SKILL.md"), legacy.join("SKILL.md")).unwrap();
    fs::copy(src.join("templates/ci.yml"), legacy.join("templates/ci.yml")).unwrap();
    // An unmanaged skill of the user's in the legacy folder must stay.
    write(&home.path().join(".codex/skills/mine/SKILL.md"), "---\nname: mine\n---\nx\n");
    let mut state = MachineState::default();
    let art = lock.sources["tg"].artifacts.iter().find(|a| a.name == "grilling").unwrap();
    state.upsert(InstalledRecord {
        target: Target::Codex,
        kind: ArtifactKind::Skill,
        name: "grilling".into(),
        source: "tg".into(),
        plugin: Some("engineering".into()),
        commit: lock.sources["tg"].commit.clone(),
        version: art.version.clone(),
        source_hash: art.source_hash.clone(),
        installed_hash: hash_dir(&legacy).unwrap(),
        synced_at: chrono::Utc::now(),
    });

    let report = run_sync(&paths, &config, &lock, &mut state, SyncOptions::default()).unwrap();
    let installed_skills = report.actions.iter().filter(|a| a.kind == ArtifactKind::Skill && a.action == SyncActionKind::Installed).count();
    assert_eq!(installed_skills, 2, "grilling and linear, once each in ~/.agents/skills");
    assert!(home.path().join(".agents/skills/grilling/SKILL.md").is_file());
    assert!(!legacy.exists(), "the v1.0 copy is pruned from ~/.codex/skills");
    assert!(home.path().join(".codex/skills/mine").exists());
    assert!(home.path().join(".codex/prompts/review.md").is_file(), "commands stay Codex prompts");

    let st = build_status(&paths, &config, &lock, &state, false, false).unwrap();
    let row = st.rows.iter().find(|r| r.name == "grilling").unwrap();
    assert_eq!(row.cells[&Target::Codex].state, the_librarian::status::CellState::Synced);
    assert_eq!(row.cells[&Target::Agents].state, the_librarian::status::CellState::Synced);
    assert!(st.problems().is_empty(), "{:?}", st.problems());

    let again = run_sync(&paths, &config, &lock, &mut state, SyncOptions::default()).unwrap();
    assert_eq!(again.count(SyncActionKind::UpToDate), again.actions.len());
}

/// Claude's native plugin cache for the `engineering` plugin at `sha`, with `grilling` as given.
fn fake_claude_plugin(home: &std::path::Path, sha: &str, grilling: &str) {
    let cache = home.join(".claude/plugins/cache/tg/engineering").join(&sha[..12]);
    write(&cache.join("skills/grilling/SKILL.md"), grilling);
    // Built with serde_json so Windows backslashes are escaped, as in Claude's real file.
    let installed = serde_json::json!({
        "version": 2,
        "plugins": { "engineering@tg": [{ "installPath": cache, "gitCommitSha": sha }] }
    });
    write(&home.join(".claude/plugins/installed_plugins.json"), &installed.to_string());
}

#[test]
fn plugin_differences_say_which_side_is_newer() {
    let repo = tempdir().unwrap();
    let old_sha = create_marketplace(repo.path());
    let old_grilling = fs::read_to_string(repo.path().join("plugins/engineering/skills/grilling/SKILL.md")).unwrap();
    let home = tempdir().unwrap();
    let paths = LibrarianPaths::with_home(home.path());
    let config = config_for(&repo.path().to_string_lossy(), vec![Target::Cursor]);
    let mut lock = Lockfile::default();
    resolve_sources(&paths, &config, &mut lock, None).unwrap();

    // Upstream moves on; Claude Code auto-updates its plugin; the lock (and cached clone) don't.
    let new_grilling = "---\nname: grilling\ndescription: Grill.\nmetadata:\n  version: 1.1.0\n---\nv2\n";
    write(&repo.path().join("plugins/engineering/skills/grilling/SKILL.md"), new_grilling);
    let new_sha = commit_all(repo.path(), "grilling 1.1.0");
    fake_claude_plugin(home.path(), &new_sha, new_grilling);

    let st = build_status(&paths, &config, &lock, &MachineState::default(), false, false).unwrap();
    let row = st.rows.iter().find(|r| r.name == "grilling").unwrap();
    assert_eq!(row.plugin_newer, Some(true));
    assert_eq!(row.cells[&Target::Claude].detail.as_deref(), Some("newer: 1.1.0 vs 1.0.0"));
    assert!(st.problems().iter().any(|p| p.contains("newer than librarian.lock (run `librarian update`)")));

    // After `update` the lock is ahead of a plugin still on the old commit.
    resolve_sources(&paths, &config, &mut lock, Some(&BTreeSet::new())).unwrap();
    fake_claude_plugin(home.path(), &old_sha, &old_grilling);
    let st = build_status(&paths, &config, &lock, &MachineState::default(), false, false).unwrap();
    let row = st.rows.iter().find(|r| r.name == "grilling").unwrap();
    assert_eq!(row.plugin_newer, Some(false));
    assert_eq!(row.cells[&Target::Claude].detail.as_deref(), Some("older: 1.0.0 vs 1.1.0"));
}

/// The team's plugin moved to another repo while the source still points at the old one: "run
/// `librarian update`" could never bring them level.
#[test]
fn a_plugin_from_another_repo_is_not_called_newer() {
    let repo = tempdir().unwrap();
    create_marketplace(repo.path());
    let home = tempdir().unwrap();
    let paths = LibrarianPaths::with_home(home.path());
    let config = config_for(&repo.path().to_string_lossy(), vec![Target::Cursor]);
    let mut lock = Lockfile::default();
    resolve_sources(&paths, &config, &mut lock, None).unwrap();
    fake_claude_plugin(home.path(), &"a1".repeat(20), "---\nname: grilling\ndescription: Grill.\nmetadata:\n  version: 1.1.0\n---\nv2\n");
    write(
        &home.path().join(".claude/plugins/known_marketplaces.json"),
        r#"{ "tg": { "source": { "source": "github", "repo": "Acme/Monorepo" } } }"#,
    );

    let st = build_status(&paths, &config, &lock, &MachineState::default(), false, false).unwrap();
    let row = st.rows.iter().find(|r| r.name == "grilling").unwrap();
    assert_eq!(row.plugin_newer, None);
    assert_eq!(row.plugin_repo.as_deref(), Some("acme/monorepo"));
    assert_eq!(row.cells[&Target::Claude].detail.as_deref(), Some("from acme/monorepo"));
    assert!(!st.problems().iter().any(|p| p.contains("grilling") && p.contains("plugin")), "{:?}", st.problems());

    let report = the_librarian::doctor::run_doctor(&paths, &config, &lock, &MachineState::default(), false).unwrap();
    let finding = report.findings.iter().find(|f| f.code == "claude.plugin-other-repo").expect("doctor says where it comes from");
    assert!(!finding.hint.as_deref().unwrap_or_default().contains("librarian update"));
}

#[test]
fn cursor_commands_install_as_manual_skills_and_migrate_legacy_commands() {
    use the_librarian::doctor::run_doctor;
    use the_librarian::hash::hash_file;
    use the_librarian::state::InstalledRecord;
    use the_librarian::stats::build_stats;

    let repo = tempdir().unwrap();
    create_marketplace(repo.path());
    let home = tempdir().unwrap();
    let paths = LibrarianPaths::with_home(home.path());
    let config = config_for(&repo.path().to_string_lossy(), vec![Target::Cursor]);
    let mut lock = Lockfile::default();
    resolve_sources(&paths, &config, &mut lock, None).unwrap();

    // Seed a legacy ~/.cursor/commands/review.md recorded in state (prior version install)
    // plus an unmanaged ~/.cursor/commands/mine.md that must not be touched.
    let legacy = home.path().join(".cursor/commands/review.md");
    write(&legacy, "---\ndescription: \"Review.\"\n---\nRun grilling.\n");
    let unmanaged = home.path().join(".cursor/commands/mine.md");
    write(&unmanaged, "---\ndescription: \"Mine.\"\n---\nKeep me.\n");

    let mut state = MachineState::default();
    let art = lock.sources["tg"]
        .artifacts
        .iter()
        .find(|a| a.kind == ArtifactKind::Command && a.name == "review")
        .unwrap();
    state.upsert(InstalledRecord {
        target: Target::Cursor,
        kind: ArtifactKind::Command,
        name: "review".into(),
        source: "tg".into(),
        plugin: Some("engineering".into()),
        commit: lock.sources["tg"].commit.clone(),
        version: None,
        source_hash: art.source_hash.clone(),
        installed_hash: hash_file(&legacy).unwrap(),
        synced_at: chrono::Utc::now(),
    });

    run_sync(&paths, &config, &lock, &mut state, SyncOptions::default()).unwrap();

    // Migrated to ~/.cursor/skills/review/SKILL.md with disable-model-invocation: true
    let migrated = home.path().join(".cursor/skills/review/SKILL.md");
    assert!(migrated.is_file());
    let content = fs::read_to_string(&migrated).unwrap();
    assert!(content.contains("name: review\n"), "{content}");
    assert!(content.contains("disable-model-invocation: true\n"), "{content}");
    assert!(!legacy.exists(), "untouched legacy ~/.cursor/commands/review.md is removed");
    assert!(unmanaged.is_file(), "unmanaged legacy command is preserved");

    // Status is clean and does not misclassify `review` as an unmanaged skill
    let st = build_status(&paths, &config, &lock, &state, false, false).unwrap();
    assert!(st.problems().is_empty(), "{:?}", st.problems());
    let review_row = st
        .rows
        .iter()
        .find(|r| r.kind == ArtifactKind::Command && r.name == "review")
        .unwrap();
    assert_eq!(review_row.cells[&Target::Cursor].state, the_librarian::status::CellState::Synced);
    let cursor_unmanaged = st.unmanaged.iter().find(|u| u.target == Target::Cursor);
    assert!(
        cursor_unmanaged.is_none_or(|u| !u.skills.contains(&"review".to_string())),
        "migrated command must not show up as an unmanaged skill"
    );
    assert!(
        cursor_unmanaged.is_some_and(|u| u.commands.contains(&"mine".to_string())),
        "unmanaged ~/.cursor/commands/mine.md stays visible"
    );

    // Stats does not count `review` as a skill or add listing context cost for it
    let stats = build_stats(&paths, &lock, 30).unwrap();
    assert!(!stats.skills.iter().any(|s| s.name == "review"));

    // Doctor flags the remaining unmanaged ~/.cursor/commands/mine.md as legacy
    let doc = run_doctor(&paths, &config, &lock, &state, false).unwrap();
    assert!(
        doc.findings.iter().any(|f| f.code == "cursor.legacy-commands" && f.message.contains("mine")),
        "{:?}",
        doc.findings
    );

    // Second sync is a no-op
    let again = run_sync(&paths, &config, &lock, &mut state, SyncOptions::default()).unwrap();
    assert_eq!(again.count(SyncActionKind::UpToDate), again.actions.len());
}

#[test]
fn skills_a_plugin_also_provides_are_one_doctor_warning() {
    use the_librarian::doctor::run_doctor;

    let repo = tempdir().unwrap();
    let sha = create_marketplace(repo.path());
    let home = tempdir().unwrap();
    let paths = LibrarianPaths::with_home(home.path());
    let config = config_for(&repo.path().to_string_lossy(), vec![Target::Claude]);
    let mut lock = Lockfile::default();
    resolve_sources(&paths, &config, &mut lock, None).unwrap();
    let mut state = MachineState::default();
    run_sync(&paths, &config, &lock, &mut state, SyncOptions::default()).unwrap();
    assert!(home.path().join(".claude/skills/grilling/SKILL.md").is_file());
    assert!(home.path().join(".claude/skills/linear/SKILL.md").is_file());

    // Claude Code also has the plugin, with the same two skills.
    let grilling = fs::read_to_string(repo.path().join("plugins/engineering/skills/grilling/SKILL.md")).unwrap();
    fake_claude_plugin(home.path(), &sha, &grilling);
    let linear = fs::read_to_string(repo.path().join("plugins/engineering/skills/linear/SKILL.md")).unwrap();
    write(&home.path().join(".claude/plugins/cache/tg/engineering").join(&sha[..12]).join("skills/linear/SKILL.md"), &linear);

    let report = run_doctor(&paths, &config, &lock, &state, false).unwrap();
    let dups: Vec<_> = report.findings.iter().filter(|f| f.code == "readers.duplicate").collect();
    assert_eq!(dups.len(), 1, "one warning for the plugin, not one per skill: {dups:?}");
    let f = dups[0];
    assert_eq!((f.subject.as_str(), f.target), ("engineering@tg", Some(Target::Claude)));
    assert!(f.message.contains("loads 2 skills more than once") && f.message.contains("grilling, linear"), "{}", f.message);
    let hint = f.hint.as_deref().unwrap();
    assert!(hint.contains("`/plugin`") && hint.contains("managed settings") && hint.contains("leave claude out of its `targets`"), "{hint}");
}
