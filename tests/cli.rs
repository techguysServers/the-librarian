//! The real binary, end to end, in a throwaway home folder (LIBRARIAN_HOME, which works on
//! Windows too, where $HOME is ignored).
mod common;

use std::fs;
use std::path::Path;
use std::process::Command;
use tempfile::tempdir;

use common::{commit_all, create_marketplace, git, write};

fn librarian(home: &Path, args: &[&str]) -> (i32, String, String) {
    let out = Command::new(env!("CARGO_BIN_EXE_librarian"))
        .args(args)
        .env("LIBRARIAN_HOME", home)
        .env("HOME", home)
        .env("GIT_AUTHOR_NAME", "Test")
        .env("GIT_AUTHOR_EMAIL", "test@example.com")
        .env("GIT_COMMITTER_NAME", "Test")
        .env("GIT_COMMITTER_EMAIL", "test@example.com")
        .env("NO_COLOR", "1")
        .env_remove("LIBRARIAN_CONFIG_DIR")
        .env_remove("LIBRARIAN_DATA_DIR")
        .output()
        .expect("run librarian");
    (
        out.status.code().unwrap_or(-1),
        String::from_utf8_lossy(&out.stdout).into_owned(),
        String::from_utf8_lossy(&out.stderr).into_owned(),
    )
}

fn mdc(description: &str, body: &str) -> String {
    format!("---\ndescription: {description}\nalwaysApply: true\n---\n\n{body}\n")
}

#[test]
fn cursor_rules_become_personal_rules_in_one_command() {
    let home = tempdir().unwrap();
    let h = home.path();
    write(&h.join(".cursor/rules/no-em-dash.mdc"), &mdc("No em dash", "# Never use em dashes"));
    write(&h.join(".cursor/rules/granola-on-request-only.mdc"), &mdc("Granola", "# Use Granola only when asked"));
    write(&h.join(".cursor/rules/project-types.mdc"), &mdc("Types", "Use the types in this project."));

    assert_eq!(librarian(h, &["init"]).0, 0);
    let (_, doctor, _) = librarian(h, &["doctor"]);
    assert!(doctor.contains("not applied anywhere: granola-on-request-only, no-em-dash, project-types"), "{doctor}");

    // A typo in one name copies nothing.
    let (code, _, err) = librarian(h, &["adopt", "no-em-dash", "nope", "--kind", "rule", "--from", "cursor"]);
    assert_eq!(code, 1);
    assert!(err.contains("No unmanaged skill, command or rule named 'nope'"), "{err}");
    assert!(!h.join(".config/librarian/personal/rules/no-em-dash.md").exists());

    let (code, out, err) = librarian(h, &["adopt", "no-em-dash", "granola-on-request-only", "--kind", "rule", "--from", "cursor"]);
    assert_eq!(code, 0, "{out}{err}");
    assert!(out.contains("paste `librarian rules`"), "{out}");
    assert_eq!(fs::read_to_string(h.join(".claude/rules/no-em-dash.md")).unwrap(), "# Never use em dashes\n");
    let agents_md = fs::read_to_string(h.join(".codex/AGENTS.md")).unwrap();
    assert!(agents_md.contains("<!-- rule: granola-on-request-only -->") && agents_md.contains("<!-- rule: no-em-dash -->"));
    assert!(h.join(".gemini/GEMINI.md").is_file());

    let (_, rules, _) = librarian(h, &["rules"]);
    assert_eq!(rules, "# Use Granola only when asked\n\n# Never use em dashes\n");

    let (_, doctor, _) = librarian(h, &["doctor", "--json"]);
    let report: serde_json::Value = serde_json::from_str(&doctor).unwrap();
    let find = |code: &str| {
        report["findings"].as_array().unwrap().iter().find(|f| f["code"] == code).map(|f| f["message"].as_str().unwrap().to_string())
    };
    assert!(find("rules.cursor-home").unwrap().ends_with("not applied anywhere: project-types"));
    assert!(find("rules.cursor-home-adopted").unwrap().ends_with("granola-on-request-only, no-em-dash"));

    let (code, _, err) = librarian(h, &["status", "--check", "--quiet"]);
    assert_eq!(code, 0, "{err}");
    fs::write(h.join(".claude/rules/no-em-dash.md"), "edited").unwrap();
    let (code, _, err) = librarian(h, &["status", "--check", "--quiet"]);
    assert_eq!(code, 1);
    assert!(err.contains("rule 'no-em-dash' on claude: edited locally"), "{err}");
}

#[test]
fn new_skill_then_sync_installs_it_and_explain_finds_it() {
    let home = tempdir().unwrap();
    let h = home.path();
    assert_eq!(librarian(h, &["init"]).0, 0);
    let (code, out, err) = librarian(h, &["new", "skill", "deploy-notes", "-d", "Write deploy notes.", "--sync"]);
    assert_eq!(code, 0, "{out}{err}");
    for dir in [".claude/skills", ".cursor/skills", ".agents/skills", ".gemini/skills"] {
        assert!(h.join(dir).join("deploy-notes/SKILL.md").is_file(), "{dir}");
    }
    assert!(!h.join(".codex/skills/deploy-notes").exists(), "codex reads ~/.agents/skills");
    let (code, out, _) = librarian(h, &["explain", "deploy-notes"]);
    assert_eq!(code, 0);
    assert!(out.contains("skill deploy-notes  (personal, 0.1.0)"), "{out}");
    let (code, _, err) = librarian(h, &["new", "skill", "Deploy_Notes"]);
    assert_eq!(code, 1);
    assert!(err.contains("Invalid name"), "{err}");
}

#[test]
fn agent_loop_copy_a_team_skill_save_it_and_restore_it_on_a_new_machine() {
    let home = tempdir().unwrap();
    let h = home.path();
    let cfg = h.join(".config/librarian");

    // init: git repo, LF attributes, and the built-in `librarian` skill installed.
    let (code, out, err) = librarian(h, &["init"]);
    assert_eq!(code, 0, "{out}{err}");
    assert!(cfg.join(".git").is_dir() && cfg.join(".gitattributes").is_file());
    assert!(h.join(".claude/skills/librarian/SKILL.md").is_file(), "{out}");
    assert!(!fs::read_to_string(cfg.join("librarian.toml")).unwrap().contains("\n[[sources]]"), "no machine path in the config");
    assert!(out.contains("librarian claude-settings --apply"), "points at claude-settings: {out}");
    assert!(!h.join(".claude/settings.json").exists(), "init never applies it");

    let repo = tempdir().unwrap();
    create_marketplace(repo.path());
    let repo_arg = repo.path().to_string_lossy().to_string();
    let (code, out, err) = librarian(h, &["add", &repo_arg, "--name", "tg", "--plugin", "engineering", "--targets", "claude,cursor"]);
    assert_eq!(code, 0, "{out}{err}");

    // Copy a team skill under a new name: frontmatter rewritten, reference files kept.
    let (code, _, err) = librarian(h, &["new", "skill", "grilling", "--from", "tg:grilling"]);
    assert_eq!(code, 1);
    assert!(err.contains("already provides skill 'grilling'"), "{err}");
    let (code, out, err) = librarian(h, &["new", "skill", "grilling-mine", "--from", "tg:grilling", "--sync"]);
    assert_eq!(code, 0, "{out}{err}");
    let copied = cfg.join("personal/skills/grilling-mine");
    let skill_md = fs::read_to_string(copied.join("SKILL.md")).unwrap();
    assert!(skill_md.starts_with("---\nname: grilling-mine\n"), "{skill_md}");
    assert!(skill_md.contains("forked-from: \"tg:grilling@"), "{skill_md}");
    assert!(copied.join("templates/ci.yml").is_file());
    assert!(h.join(".cursor/skills/grilling-mine/SKILL.md").is_file());
    assert!(h.join(".cursor/skills/grilling/SKILL.md").is_file(), "the original stays installed");

    // The original moves on: doctor says so.
    let doctor_codes = |h: &Path| -> Vec<String> {
        let (_, out, _) = librarian(h, &["doctor", "--json"]);
        let v: serde_json::Value = serde_json::from_str(&out).unwrap();
        v["findings"].as_array().unwrap().iter().map(|f| f["code"].as_str().unwrap().to_string()).collect()
    };
    assert!(!doctor_codes(h).contains(&"fork.original-changed".to_string()));
    write(
        &repo.path().join("plugins/engineering/skills/grilling/SKILL.md"),
        "---\nname: grilling\ndescription: Grill the plan harder.\n---\nNew body\n",
    );
    commit_all(repo.path(), "grill harder");
    assert_eq!(librarian(h, &["update"]).0, 0);
    assert!(doctor_codes(h).contains(&"fork.original-changed".to_string()));

    // An edited installed copy: sync exits 2 and doctor points at `new --from`.
    fs::write(h.join(".cursor/skills/grilling/SKILL.md"), "edited").unwrap();
    let (code, _, err) = librarian(h, &["sync"]);
    assert_eq!(code, 2, "{err}");
    let (_, doctor, _) = librarian(h, &["doctor"]);
    assert!(doctor.contains("librarian new skill grilling-custom --from"), "{doctor}");
    let (code, warn, _) = librarian(h, &["status", "--warn"]);
    assert_eq!(code, 0);
    assert!(warn.starts_with("librarian: 1 skill problem(s): skill 'grilling' on cursor"), "{warn}");
    assert_eq!(librarian(h, &["sync", "--force"]).0, 0);
    let (code, warn, _) = librarian(h, &["status", "--warn"]);
    assert_eq!((code, warn.as_str()), (0, ""));

    // save: commit locally, then push once a remote is connected.
    let (code, out, err) = librarian(h, &["save"]);
    assert_eq!(code, 0, "{out}{err}");
    assert!(out.contains("No remote yet"), "{out}");
    assert!(git(&cfg, &["log", "-1", "--format=%s"]).starts_with("librarian save: "), "default message lists the items");
    let remote = tempdir().unwrap();
    git(remote.path(), &["init", "-q", "--bare"]);
    // The librarian runs git with HOME set to the test home, so the config repo's branch comes
    // from git's built-in default, while this helper sees the real global config (CI sets
    // init.defaultBranch). Point the remote's HEAD at the branch that will be pushed, as GitHub
    // does for an empty repo, so the clone below checks it out.
    let branch = git(&cfg, &["branch", "--show-current"]);
    git(remote.path(), &["symbolic-ref", "HEAD", &format!("refs/heads/{}", branch.trim())]);
    let remote_arg = remote.path().to_string_lossy().to_string();
    let (code, out, err) = librarian(h, &["init", "--remote", &remote_arg]);
    assert_eq!(code, 0, "{out}{err}");
    write(&copied.join("SKILL.md"), &skill_md.replace("Grill the plan.", "Grill my plan."));
    let (code, out, err) = librarian(h, &["save", "-m", "tweak grilling-mine"]);
    assert_eq!(code, 0, "{out}{err}");
    assert!(out.contains("Pushed"), "{out}");
    // Saved by an older version on another machine: a `librarian` source points at the clone of
    // the-librarian there. A config with a `librarian` source keeps using it.
    let mut config = the_librarian::config::Config::load(&cfg.join("librarian.toml")).unwrap();
    config.sources.push(the_librarian::config::SourceConfig {
        name: "librarian".into(),
        path: Some("/elsewhere/the-librarian".into()),
        skills: vec!["librarian".into()],
        ..Default::default()
    });
    config.save(&cfg.join("librarian.toml")).unwrap();
    commit_all(&cfg, "from another machine");
    git(&cfg, &["push", "-q", "origin", "HEAD"]);

    // A new machine: one command brings everything back.
    let home2 = tempdir().unwrap();
    let (code, out, err) = librarian(home2.path(), &["init", "--remote", &remote_arg]);
    assert_eq!(code, 0, "{out}{err}");
    assert!(out.contains("Pointed the `librarian` skill source at this machine's clone"), "{out}");
    let restored = fs::read_to_string(home2.path().join(".claude/skills/grilling-mine/SKILL.md")).unwrap();
    assert!(restored.contains("Grill my plan."), "{restored}");
    assert!(home2.path().join(".cursor/skills/grilling/SKILL.md").is_file());
    let lock2 = fs::read_to_string(home2.path().join(".config/librarian/librarian.lock")).unwrap();
    // TOML writes a Windows path (backslashes) as a single-quoted literal string.
    let local_source = lock2.contains("[sources.librarian]\nrepo = \"path:") || lock2.contains("[sources.librarian]\nrepo = 'path:");
    assert!(local_source && !lock2.contains("repo = \"builtin\""), "{lock2}");
    assert!(home2.path().join(".claude/skills/librarian/SKILL.md").is_file());

    // Removing that source hands over to the built-in skill, which stays installed.
    let (code, out, err) = librarian(home2.path(), &["remove", "librarian"]);
    assert_eq!(code, 0, "{out}{err}");
    assert!(!out.contains("prune skill librarian"), "{out}");
    assert!(home2.path().join(".claude/skills/librarian/SKILL.md").is_file());
    let lock2 = fs::read_to_string(home2.path().join(".config/librarian/librarian.lock")).unwrap();
    assert!(lock2.contains("[sources.librarian]\nrepo = \"builtin\""), "{lock2}");
}

/// Configs written before `init` added a `librarian` source, `init --remote` from a teammate's
/// config, and binaries not built from a clone have no source for the `librarian` skill. `sync`
/// installs the copy built into the binary, tracked like any other item.
#[test]
fn configs_without_a_librarian_source_get_the_built_in_skill() {
    let home = tempdir().unwrap();
    let h = home.path();
    let cfg = h.join(".config/librarian");
    let toml_body = "version = 1\n\n[defaults]\ntargets = [\"claude\", \"cursor\"]\n";
    write(&cfg.join("librarian.toml"), toml_body);
    let doctor_finding = |h: &Path, code: &str| -> Option<serde_json::Value> {
        let (_, out, _) = librarian(h, &["doctor", "--json"]);
        let v: serde_json::Value = serde_json::from_str(&out).unwrap();
        v["findings"].as_array().unwrap().iter().find(|f| f["code"] == code).cloned()
    };

    // Before any sync, doctor says what is missing and the command that fixes it.
    let finding = doctor_finding(h, "librarian.skill-missing").expect("librarian.skill-missing");
    assert!(finding["hint"].as_str().unwrap().starts_with("run `librarian sync`"), "{finding}");

    let (code, out, err) = librarian(h, &["sync"]);
    assert_eq!(code, 0, "{out}{err}");
    let embedded = include_str!("../skills/librarian/SKILL.md");
    for dir in [".claude/skills", ".cursor/skills"] {
        assert_eq!(fs::read_to_string(h.join(dir).join("librarian/SKILL.md")).unwrap(), embedded, "{dir}");
    }
    let lock = fs::read_to_string(cfg.join("librarian.lock")).unwrap();
    assert!(lock.contains("[sources.librarian]\nrepo = \"builtin\"\ncommit = \"local\""), "{lock}");
    assert_eq!(fs::read_to_string(cfg.join("librarian.toml")).unwrap(), toml_body, "librarian.toml is not touched");
    assert!(doctor_finding(h, "librarian.skill-missing").is_none());
    let (code, out, _) = librarian(h, &["explain", "librarian"]);
    assert_eq!(code, 0);
    assert!(out.starts_with("skill librarian  (librarian, "), "{out}");

    // A no-op sync leaves librarian.lock byte-identical.
    assert_eq!(librarian(h, &["sync"]).0, 0);
    assert_eq!(fs::read_to_string(cfg.join("librarian.lock")).unwrap(), lock);

    // An edited copy is left alone (exit 2) until --force, like any managed item.
    fs::write(h.join(".cursor/skills/librarian/SKILL.md"), "edited").unwrap();
    assert_eq!(librarian(h, &["sync"]).0, 2);
    assert_eq!(librarian(h, &["sync", "--force"]).0, 0);
    assert_eq!(fs::read_to_string(h.join(".cursor/skills/librarian/SKILL.md")).unwrap(), embedded);

    // A source of your own that provides a `librarian` skill replaces the built-in one.
    write(&cfg.join("personal/skills/librarian/SKILL.md"), "---\nname: librarian\ndescription: Mine.\n---\nMine\n");
    let with_personal = format!("{toml_body}\n[[sources]]\nname = \"personal\"\npath = \"personal\"\n");
    write(&cfg.join("librarian.toml"), &with_personal);
    let (code, out, err) = librarian(h, &["sync"]);
    assert_eq!(code, 0, "{out}{err}");
    assert!(fs::read_to_string(h.join(".claude/skills/librarian/SKILL.md")).unwrap().contains("Mine"));
    assert!(!fs::read_to_string(cfg.join("librarian.lock")).unwrap().contains("repo = \"builtin\""));

    // Opting out removes it, and doctor stays quiet about it.
    fs::remove_dir_all(cfg.join("personal/skills/librarian")).unwrap();
    write(&cfg.join("librarian.toml"), &with_personal.replace("version = 1\n", "version = 1\nlibrarian_skill = false\n"));
    let (code, out, err) = librarian(h, &["sync"]);
    assert_eq!(code, 0, "{out}{err}");
    assert!(!h.join(".claude/skills/librarian").exists() && !h.join(".cursor/skills/librarian").exists());
    assert!(doctor_finding(h, "librarian.skill-missing").is_none());
}

#[test]
fn status_warn_never_fails_a_hook() {
    let home = tempdir().unwrap();
    let (code, out, _) = librarian(home.path(), &["status", "--warn"]);
    assert_eq!(code, 0);
    assert!(out.starts_with("librarian: could not check skills"), "{out}");
}

#[test]
fn todo_description_from_the_template_is_flagged() {
    let home = tempdir().unwrap();
    let h = home.path();
    assert_eq!(librarian(h, &["init", "--no-git"]).0, 0);
    assert!(!h.join(".config/librarian/.git").exists());
    assert_eq!(librarian(h, &["new", "skill", "half-done", "--sync"]).0, 0);
    let (_, doctor, _) = librarian(h, &["doctor"]);
    assert!(doctor.contains("still the TODO placeholder"), "{doctor}");
}

/// A failed `$(mktemp -d)` leaves LIBRARIAN_HOME empty. That must stop the command, not fall
/// back to the real home folder.
#[test]
fn empty_path_variables_are_refused_instead_of_using_the_real_home() {
    let home = tempdir().unwrap();
    let h = home.path();
    for var in ["LIBRARIAN_HOME", "LIBRARIAN_CONFIG_DIR", "LIBRARIAN_DATA_DIR"] {
        let out = Command::new(env!("CARGO_BIN_EXE_librarian"))
            .args(["init", "--no-git"])
            .env("LIBRARIAN_HOME", h)
            .env("HOME", h)
            .env("NO_COLOR", "1")
            .env_remove("LIBRARIAN_CONFIG_DIR")
            .env_remove("LIBRARIAN_DATA_DIR")
            .env(var, "")
            .output()
            .expect("run librarian");
        let stderr = String::from_utf8_lossy(&out.stderr);
        assert_eq!(out.status.code(), Some(1), "{var}: {stderr}");
        assert!(stderr.contains(&format!("{var} is set but empty")), "{var}: {stderr}");
    }
    assert!(!h.join(".config").exists(), "nothing may be written");
}

#[test]
fn claude_settings_prints_applies_and_is_idempotent() {
    let home = tempdir().unwrap();
    let h = home.path();
    let settings = h.join(".claude/settings.json");

    // init points at the command but never applies it.
    let (code, out, _) = librarian(h, &["init", "--no-git"]);
    assert_eq!(code, 0);
    assert!(out.contains("librarian claude-settings --apply"), "{out}");
    assert!(!settings.exists());

    // Print only: lists everything, writes nothing.
    let (code, out, err) = librarian(h, &["claude-settings"]);
    assert_eq!(code, 0, "{err}");
    assert!(out.contains("Would add to") && out.contains("Bash(librarian sync *--force*)"), "{out}");
    assert!(out.contains("Nothing written."), "{out}");
    assert!(!settings.exists());

    // Sandbox on, librarian not excluded: doctor warns.
    write(&settings, "{\n  \"sandbox\": { \"enabled\": true },\n  \"permissions\": { \"deny\": [\"Bash(rm *)\"], \"blockWritesOutsideWorkingDirectories\": true }\n}\n");
    let (_, doctor, _) = librarian(h, &["doctor", "--json"]);
    let report: serde_json::Value = serde_json::from_str(&doctor).unwrap();
    let finding = report["findings"].as_array().unwrap().iter().find(|f| f["code"] == "claude.sandbox").expect("claude.sandbox finding");
    assert_eq!(finding["severity"], "warn");
    assert_eq!(finding["hint"], "run `librarian claude-settings --apply`");
    // File tools blocked outside the working folders, config folder not listed: doctor warns.
    let finding = report["findings"].as_array().unwrap().iter().find(|f| f["code"] == "claude.file-tools").expect("claude.file-tools finding");
    assert_eq!(finding["severity"], "warn");
    assert_eq!(finding["hint"], "run `librarian claude-settings --apply`");

    let (code, out, err) = librarian(h, &["claude-settings", "--apply"]);
    assert_eq!(code, 0, "{err}");
    assert!(out.contains("Added to"), "{out}");
    let applied = fs::read_to_string(&settings).unwrap();
    let s: serde_json::Value = serde_json::from_str(&applied).unwrap();
    assert_eq!(s["permissions"]["deny"][0], "Bash(rm *)");
    assert_eq!(s["sandbox"]["excludedCommands"][0], "librarian *");
    assert_eq!(s["hooks"]["SessionStart"][0]["hooks"][0]["command"], "librarian status --warn");
    assert!(h.join(".claude/settings.json.librarian-bak").is_file());
    assert!(s["permissions"]["additionalDirectories"][0].as_str().unwrap().ends_with("librarian"));
    let (_, doctor, _) = librarian(h, &["doctor"]);
    assert!(!doctor.contains("claude.sandbox") && !doctor.contains("claude.file-tools"), "{doctor}");

    // Second run: a no-op that leaves the file byte-identical.
    let (code, out, _) = librarian(h, &["claude-settings", "--apply", "--json"]);
    assert_eq!(code, 0);
    let report: serde_json::Value = serde_json::from_str(&out).unwrap();
    assert_eq!(report["changed"], false);
    assert_eq!(report["added"].as_array().unwrap().len(), 0);
    assert!(report["present"].as_array().unwrap().iter().any(|e| e["key"] == "permissions.ask" && e["value"] == "Bash(librarian add *)"));
    assert_eq!(fs::read_to_string(&settings).unwrap(), applied);

    // Invalid JSON: exit 1, nothing written.
    fs::write(&settings, "{ nope").unwrap();
    let (code, _, err) = librarian(h, &["claude-settings", "--apply"]);
    assert_eq!(code, 1);
    assert!(err.contains("not valid JSON"), "{err}");
    assert_eq!(fs::read_to_string(&settings).unwrap(), "{ nope");
}

#[test]
fn claude_settings_json_without_apply_writes_nothing() {
    let home = tempdir().unwrap();
    let h = home.path();
    let (code, out, err) = librarian(h, &["claude-settings", "--json"]);
    assert_eq!(code, 0, "{err}");
    let report: serde_json::Value = serde_json::from_str(&out).unwrap();
    assert_eq!(report["applied"], false);
    assert_eq!(report["changed"], true);
    assert_eq!(report["created"], true);
    let added = report["added"].as_array().unwrap();
    assert!(added.iter().any(|e| e["key"] == "sandbox.filesystem.allowWrite"
        && e["value"].as_str().unwrap().ends_with("librarian")));
    assert!(!h.join(".claude/settings.json").exists());
}
