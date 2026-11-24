//! Personal content, rules, changelogs, doctor, explain and stats.
mod common;

use std::collections::BTreeSet;
use std::fs;
use tempfile::tempdir;

use common::{commit_all, create_marketplace, write};
use the_librarian::changes::{ChangeKind, compare_locks};
use the_librarian::config::{ArtifactKind, Config, Defaults, SourceConfig, Target};
use the_librarian::doctor::{Severity, run_doctor};
use the_librarian::explain::explain;
use the_librarian::lock::Lockfile;
use the_librarian::paths::LibrarianPaths;
use the_librarian::rules::BLOCK_BEGIN;
use the_librarian::scaffold;
use the_librarian::state::MachineState;
use the_librarian::stats::build_stats;
use the_librarian::status::{CellState, build_status};
use the_librarian::sync::{SyncActionKind, SyncOptions, resolve_sources, run_sync};

const ALL4: [Target; 4] = [Target::Claude, Target::Cursor, Target::Codex, Target::Gemini];

fn personal_config() -> Config {
    Config {
        version: 1,
        defaults: Defaults { targets: ALL4.to_vec() },
        sources: Vec::new(),
    }
}

fn sync_all(paths: &LibrarianPaths, config: &Config, lock: &mut Lockfile, state: &mut MachineState) -> the_librarian::sync::SyncReport {
    resolve_sources(paths, config, lock, None).unwrap();
    run_sync(paths, config, lock, state, SyncOptions::default()).unwrap()
}

#[test]
fn personal_skill_is_created_and_installed_everywhere_then_edits_propagate() {
    let home = tempdir().unwrap();
    let paths = LibrarianPaths::with_home(home.path());
    let mut config = personal_config();
    let dir = scaffold::ensure_local_source(&paths, &mut config, "personal", false).unwrap();
    assert_eq!(dir, paths.config_dir.join("personal"));
    let file = scaffold::create(&dir, ArtifactKind::Skill, "commit-chat", Some("Write commit messages from the chat.")).unwrap();
    assert!(scaffold::create(&dir, ArtifactKind::Skill, "commit-chat", None).is_err());
    assert!(scaffold::create(&dir, ArtifactKind::Skill, "Bad_Name", None).is_err());

    let (mut lock, mut state) = (Lockfile::default(), MachineState::default());
    let report = sync_all(&paths, &config, &mut lock, &mut state);
    assert_eq!(report.count(SyncActionKind::Installed), 4);
    for t in ALL4 {
        assert!(paths.skill_install_path(t, "commit-chat").join("SKILL.md").is_file(), "{t}");
    }
    assert_eq!(lock.sources["personal"].commit, "local");

    // Editing the source and syncing again updates every CLI; no git commit needed.
    fs::write(&file, "---\nname: commit-chat\ndescription: v2\n---\nv2\n").unwrap();
    let report = sync_all(&paths, &config, &mut lock, &mut state);
    assert_eq!(report.count(SyncActionKind::Updated), 4);
    let cursor = paths.skill_install_path(Target::Cursor, "commit-chat").join("SKILL.md");
    assert!(fs::read_to_string(cursor).unwrap().ends_with("v2\n"));
}

#[test]
fn adopt_takes_an_existing_skill_and_spreads_it() {
    let home = tempdir().unwrap();
    let paths = LibrarianPaths::with_home(home.path());
    let skill = "---\nname: excalidraw\ndescription: Draw diagrams.\n---\nBody\n";
    write(&paths.skill_install_path(Target::Cursor, "excalidraw").join("SKILL.md"), skill);
    write(&paths.skill_install_path(Target::Codex, "excalidraw").join("SKILL.md"), skill);

    let candidates = scaffold::find_candidates(&paths, "excalidraw", None, None);
    assert_eq!(candidates.len(), 2);
    let chosen = scaffold::choose_candidate("excalidraw", &candidates).unwrap();

    let mut config = personal_config();
    let dir = scaffold::ensure_local_source(&paths, &mut config, "personal", false).unwrap();
    scaffold::copy_into_source(&chosen, &dir, "excalidraw").unwrap();
    let (mut lock, mut state) = (Lockfile::default(), MachineState::default());
    let report = sync_all(&paths, &config, &mut lock, &mut state);
    assert_eq!(report.count(SyncActionKind::Adopted), 2, "existing identical copies become managed");
    assert_eq!(report.count(SyncActionKind::Installed), 2, "claude and gemini get it");

    // Differing copies need an explicit --from.
    write(&paths.skill_install_path(Target::Gemini, "other").join("SKILL.md"), "---\nname: other\n---\na\n");
    write(&paths.skill_install_path(Target::Cursor, "other").join("SKILL.md"), "---\nname: other\n---\nb\n");
    let err = scaffold::choose_candidate("other", &scaffold::find_candidates(&paths, "other", None, None)).unwrap_err();
    assert!(err.to_string().contains("--from"));
    assert_eq!(scaffold::find_candidates(&paths, "other", None, Some(Target::Cursor)).len(), 1);
}

#[test]
fn rules_reach_claude_codex_and_gemini_and_never_touch_user_text() {
    let home = tempdir().unwrap();
    let paths = LibrarianPaths::with_home(home.path());
    // A Cursor rule the user already has, and their own AGENTS.md notes.
    write(
        &home.path().join(".cursor/rules/no-em-dash.mdc"),
        "---\ndescription: Never use em dashes\nalwaysApply: true\n---\n\n# Never use em dashes\n",
    );
    let agents_md = home.path().join(".codex/AGENTS.md");
    write(&agents_md, "# My Codex notes\n\nKeep me.\n");

    let mut config = personal_config();
    let dir = scaffold::ensure_local_source(&paths, &mut config, "personal", false).unwrap();
    let rule = scaffold::find_candidates(&paths, "no-em-dash", Some(ArtifactKind::Rule), None);
    scaffold::copy_into_source(&scaffold::choose_candidate("no-em-dash", &rule).unwrap(), &dir, "no-em-dash").unwrap();
    scaffold::create(&dir, ArtifactKind::Rule, "small-diffs", Some("Prefer small diffs")).unwrap();

    let (mut lock, mut state) = (Lockfile::default(), MachineState::default());
    sync_all(&paths, &config, &mut lock, &mut state);

    let claude_rule = home.path().join(".claude/rules/no-em-dash.md");
    assert_eq!(fs::read_to_string(&claude_rule).unwrap(), "# Never use em dashes\n");
    let codex = fs::read_to_string(&agents_md).unwrap();
    assert!(codex.starts_with("# My Codex notes\n\nKeep me.\n\n<!-- librarian:begin -->"));
    assert!(codex.contains("<!-- rule: no-em-dash -->") && codex.contains("<!-- rule: small-diffs -->"));
    let gemini = fs::read_to_string(home.path().join(".gemini/GEMINI.md")).unwrap();
    assert!(gemini.starts_with(BLOCK_BEGIN));

    let st = build_status(&paths, &config, &lock, &state, false, false).unwrap();
    let row = st.rows.iter().find(|r| r.kind == ArtifactKind::Rule && r.name == "no-em-dash").unwrap();
    assert_eq!(row.cells[&Target::Claude].state, CellState::Synced);
    assert_eq!(row.cells[&Target::Codex].state, CellState::Synced);
    assert_eq!(row.cells[&Target::Cursor].state, CellState::Manual);

    // Editing inside the block is drift: reported and protected.
    fs::write(&agents_md, codex.replace("Never use em dashes", "Use em dashes")).unwrap();
    let st = build_status(&paths, &config, &lock, &state, false, false).unwrap();
    let row = st.rows.iter().find(|r| r.name == "small-diffs").unwrap();
    assert_eq!(row.cells[&Target::Codex].state, CellState::Drifted);
    let report = run_sync(&paths, &config, &lock, &mut state, SyncOptions::default()).unwrap();
    assert!(report.actions.iter().any(|a| a.target == Target::Codex && a.action == SyncActionKind::SkippedDrifted));

    // Removing every rule removes the block and keeps the user's notes.
    let forced = SyncOptions { dry_run: false, force: true };
    fs::remove_dir_all(dir.join("rules")).unwrap();
    resolve_sources(&paths, &config, &mut lock, None).unwrap();
    run_sync(&paths, &config, &lock, &mut state, forced).unwrap();
    assert_eq!(fs::read_to_string(&agents_md).unwrap(), "# My Codex notes\n\nKeep me.\n");
    assert!(!home.path().join(".gemini/GEMINI.md").exists(), "a file we created and emptied is removed");
    assert!(!claude_rule.exists());
}

#[test]
fn update_reports_removed_and_changed_items_with_their_commits() {
    let repo = tempdir().unwrap();
    create_marketplace(repo.path());
    let home = tempdir().unwrap();
    let paths = LibrarianPaths::with_home(home.path());
    let config = Config {
        version: 1,
        defaults: Defaults { targets: vec![Target::Cursor] },
        sources: vec![SourceConfig {
            name: "tg".into(),
            repo: repo.path().to_string_lossy().into(),
            plugins: vec!["engineering".into()],
            commands: true,
            rules: true,
            ..Default::default()
        }],
    };
    let mut lock = Lockfile::default();
    resolve_sources(&paths, &config, &mut lock, None).unwrap();

    fs::remove_dir_all(repo.path().join("plugins/engineering/skills/linear")).unwrap();
    commit_all(repo.path(), "Fold linear into grilling");
    write(
        &repo.path().join("plugins/engineering/skills/grilling/SKILL.md"),
        "---\nname: grilling\ndescription: Grill.\nmetadata:\n  version: 1.1.0\n---\nNew body\n",
    );
    commit_all(repo.path(), "grilling 1.1.0");

    let before = lock.clone();
    resolve_sources(&paths, &config, &mut lock, Some(&BTreeSet::new())).unwrap();
    let changes = compare_locks(&paths, &config, &before, &lock, true);
    assert_eq!(changes.len(), 1);
    let items = &changes[0].items;
    let linear = items.iter().find(|i| i.name == "linear").unwrap();
    assert_eq!(linear.change, ChangeKind::Removed);
    assert!(linear.commits.iter().any(|c| c.ends_with("Fold linear into grilling")));
    let grilling = items.iter().find(|i| i.name == "grilling").unwrap();
    assert_eq!(grilling.change, ChangeKind::Changed);
    assert_eq!(grilling.to_version.as_deref(), Some("1.1.0"));
    assert!(grilling.patch.as_deref().unwrap().contains("+New body"));
}

#[test]
fn doctor_explain_and_stats_on_a_realistic_setup() {
    let repo = tempdir().unwrap();
    create_marketplace(repo.path());
    write(
        &repo.path().join("plugins/engineering/flow.yaml"),
        "nodes:\n  review:\n    command: review\n    loads:\n      - skill: grilling\n        when: the plan is unclear\n",
    );
    commit_all(repo.path(), "flow");
    let home = tempdir().unwrap();
    let paths = LibrarianPaths::with_home(home.path());
    let config = Config {
        version: 1,
        defaults: Defaults { targets: vec![Target::Cursor, Target::Gemini] },
        sources: vec![SourceConfig {
            name: "tg".into(),
            repo: repo.path().to_string_lossy().into(),
            plugins: vec!["engineering".into()],
            // linear is filtered out, but grilling references it
            skills: vec!["grilling".into()],
            commands: true,
            rules: true,
            ..Default::default()
        }],
    };
    let (mut lock, mut state) = (Lockfile::default(), MachineState::default());
    sync_all(&paths, &config, &mut lock, &mut state);

    // A hand-made skill with a spec problem, the same skill in ~/.agents/skills (Gemini reads
    // both), and a Cursor rule file Cursor ignores.
    write(&paths.skill_install_path(Target::Gemini, "notes").join("SKILL.md"), "---\nname: Notes\ndescription: x\n---\nold\n");
    write(&paths.skill_install_path(Target::Agents, "notes").join("SKILL.md"), "---\nname: Notes\ndescription: x\n---\nnew\n");
    write(&home.path().join(".cursor/rules/x.mdc"), "x");

    let report = run_doctor(&paths, &config, &lock, &state, false).unwrap();
    let codes: Vec<(&str, Option<Target>)> = report.findings.iter().map(|f| (f.code, f.target)).collect();
    assert!(codes.contains(&("spec.name-mismatch", None)), "{codes:?}");
    assert!(codes.contains(&("refs.filtered-out", None)), "{codes:?}");
    // Gemini keeps one copy per name (~/.agents/skills wins), so differing copies are shadowed.
    assert!(codes.contains(&("readers.shadowed", Some(Target::Gemini))), "{codes:?}");
    assert!(!codes.contains(&("readers.duplicate", Some(Target::Gemini))), "{codes:?}");
    assert!(codes.contains(&("rules.cursor-home", Some(Target::Cursor))), "{codes:?}");
    assert!(report.count(Severity::Error) >= 1);

    let e = explain(&paths, &config, &lock, &state, "engineering:grilling", 30).unwrap();
    assert_eq!(e.kind, ArtifactKind::Skill);
    assert_eq!(e.version.as_deref(), Some("1.0.0"));
    assert_eq!(e.references, vec!["review"]);
    assert_eq!(e.unknown_references, vec!["engineering:linear"], "filtered out, so not resolvable");
    assert_eq!(e.referenced_by, vec!["/review"]);
    assert_eq!(e.loaded_by, vec![("/review".to_string(), Some("the plan is unclear".to_string()))]);
    assert!(e.installs.iter().any(|i| i.target == Target::Cursor && i.state == CellState::Synced));

    // Usage from a Claude Code transcript
    let now = chrono::Utc::now().to_rfc3339();
    write(
        &home.path().join(".claude/projects/p/s.jsonl"),
        &format!(r#"{{"timestamp":"{now}","message":{{"content":[{{"type":"tool_use","id":"t1","name":"Skill","input":{{"skill":"engineering:grilling"}}}},{{"type":"tool_use","id":"t2","name":"Skill","input":{{"skill":"engineering:coding-standards"}}}}]}}}}"#),
    );
    let stats = build_stats(&paths, &lock, 30).unwrap();
    let grilling = stats.skills.iter().find(|s| s.name == "grilling").unwrap();
    assert_eq!(grilling.total_uses, 1);
    assert_eq!(grilling.visible_in, vec![Target::Cursor, Target::Gemini]);
    assert_eq!(stats.used_but_missing[0].name, "coding-standards");
    assert!(stats.used_but_missing[0].removed_upstream);
    let gemini = stats.tools.iter().find(|t| t.tool == Target::Gemini).unwrap();
    assert_eq!(gemini.duplicates, vec!["notes"]);
    assert!(gemini.first_wins);
    assert_eq!(gemini.skills, 2, "grilling + notes, the shadowed copy is not counted");
}
