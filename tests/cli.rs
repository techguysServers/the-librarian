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

    // init: git repo, LF attributes, and this clone's `librarian` skill installed.
    let (code, out, err) = librarian(h, &["init"]);
    assert_eq!(code, 0, "{out}{err}");
    assert!(cfg.join(".git").is_dir() && cfg.join(".gitattributes").is_file());
    assert!(h.join(".claude/skills/librarian/SKILL.md").is_file(), "{out}");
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
    // Written by an older version on another machine: the `librarian` skill came from a clone
    // of the-librarian that lived somewhere else.
    let toml_path = cfg.join("librarian.toml");
    let mut raw = fs::read_to_string(&toml_path).unwrap();
    assert!(!raw.contains("name = \"librarian\""), "the built-in source is never written:\n{raw}");
    raw.push_str("\n[[sources]]\nname = \"librarian\"\npath = \"/elsewhere/the-librarian\"\nskills = [\"librarian\"]\n");
    fs::write(&toml_path, raw).unwrap();
    commit_all(&cfg, "from another machine");
    git(&cfg, &["push", "-q", "origin", "HEAD"]);

    // A new machine: one command brings everything back.
    let home2 = tempdir().unwrap();
    let (code, out, err) = librarian(home2.path(), &["init", "--remote", &remote_arg]);
    assert_eq!(code, 0, "{out}{err}");
    assert!(err.contains("Removed the `librarian` source from librarian.toml"), "{err}");
    let toml2 = fs::read_to_string(home2.path().join(".config/librarian/librarian.toml")).unwrap();
    assert!(!toml2.contains("/elsewhere/the-librarian"), "{toml2}");
    assert!(home2.path().join(".claude/skills/librarian/SKILL.md").is_file(), "the built-in skill is installed");
    let lock2 = fs::read_to_string(home2.path().join(".config/librarian/librarian.lock")).unwrap();
    assert!(!lock2.contains("[sources.librarian]"), "{lock2}");
    let restored = fs::read_to_string(home2.path().join(".claude/skills/grilling-mine/SKILL.md")).unwrap();
    assert!(restored.contains("Grill my plan."), "{restored}");
    assert!(home2.path().join(".cursor/skills/grilling/SKILL.md").is_file());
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

/// Makes `path` (recursively) read-only until dropped, so the temp folder can still be deleted
/// when an assertion fails.
#[cfg(unix)]
struct ReadOnly(std::path::PathBuf);

#[cfg(unix)]
impl ReadOnly {
    fn new(path: &Path) -> Self {
        Self::chmod(path, "a-w");
        Self(path.to_path_buf())
    }

    fn chmod(path: &Path, mode: &str) {
        let ok = Command::new("chmod").arg("-R").arg(mode).arg(path).status().unwrap().success();
        assert!(ok, "chmod {mode} {}", path.display());
    }
}

#[cfg(unix)]
impl Drop for ReadOnly {
    fn drop(&mut self) {
        Self::chmod(&self.0, "u+w");
    }
}

/// A folder librarian may not write (Claude Code's Bash sandbox in real life, a read-only folder
/// here): the error names it and one hint line points at `claude-settings --apply`.
#[cfg(unix)]
#[test]
fn a_folder_sync_cannot_write_is_named_with_a_sandbox_hint() {
    const HINT: &str = "hint: if this runs inside Claude Code's sandbox, run `librarian claude-settings --apply` in a terminal";
    let home = tempdir().unwrap();
    let h = home.path();

    // chmod does not restrict root, which some CI containers run as.
    let probe = h.join("probe");
    fs::create_dir(&probe).unwrap();
    let restricted = {
        let _ro = ReadOnly::new(&probe);
        fs::write(probe.join("x"), "").is_err()
    };
    if !restricted {
        eprintln!("skipped: chmod does not restrict this user");
        return;
    }

    let repo = tempdir().unwrap();
    create_marketplace(repo.path());
    assert_eq!(librarian(h, &["init", "--no-git"]).0, 0);
    let repo_arg = repo.path().to_string_lossy().to_string();
    let (code, out, err) = librarian(h, &["add", &repo_arg, "--name", "tg", "--plugin", "engineering", "--targets", "claude"]);
    assert_eq!(code, 0, "{out}{err}");
    let assert_named = |(code, out, err): (i32, String, String), path: &str| {
        assert_eq!(code, 1, "{out}{err}");
        assert!(err.contains(path), "names {path}: {err}");
        assert!(err.trim_end().lines().last().unwrap().starts_with(HINT), "{err}");
    };

    // A CLI skills folder: the skill must be installed again.
    let skills = h.join(".claude/skills");
    fs::remove_dir_all(skills.join("grilling")).unwrap();
    {
        let _ro = ReadOnly::new(&skills);
        assert_named(librarian(h, &["sync"]), &format!("Failed to create {}", skills.display()));
    }

    // The data dir: the source must be cloned again.
    let sources = h.join(".local/share/librarian/sources");
    fs::remove_dir_all(sources.join("tg")).unwrap();
    {
        let _ro = ReadOnly::new(&sources);
        assert_named(librarian(h, &["sync"]), &sources.join("tg").display().to_string());
    }

    // The clone's .git: git names `.git/...` relative to the clone, so the error names the clone.
    assert_eq!(librarian(h, &["sync"]).0, 0);
    {
        let _ro = ReadOnly::new(&sources.join("tg/.git"));
        assert_named(librarian(h, &["update"]), &format!("failed in {}", sources.join("tg").display()));
    }

    // Unrelated errors get no hint.
    let (code, _, err) = librarian(h, &["update", "nope"]);
    assert_eq!(code, 1);
    assert!(!err.contains("hint:"), "{err}");
    assert_eq!(librarian(h, &["sync"]).0, 0, "permissions restored");
}

#[test]
fn sync_points_at_claude_settings_until_they_are_applied() {
    let home = tempdir().unwrap();
    let h = home.path();
    let lock = h.join(".config/librarian/librarian.lock");
    let settings = h.join(".claude/settings.json");
    let nudge = "warn: Claude Code is not set up for librarian (agents' librarian commands may fail in its sandbox); run `librarian claude-settings --apply`";
    let sync_json = |h: &Path| -> serde_json::Value {
        let (code, out, err) = librarian(h, &["sync", "--json"]);
        assert_eq!(code, 0, "{err}");
        assert!(!err.contains("claude-settings"), "--json prints no text: {err}");
        serde_json::from_str(&out).unwrap()
    };

    // No Claude Code: silent, although the sync itself creates ~/.claude/skills.
    assert!(!h.join(".claude").exists());
    assert_eq!(librarian(h, &["init"]).0, 0);
    let (code, out, err) = librarian(h, &["sync"]);
    assert_eq!(code, 0, "{out}{err}");
    assert!(h.join(".claude/skills").is_dir());
    assert!(!err.contains("claude-settings"), "{err}");
    assert!(sync_json(h).get("claude_settings").is_none());

    // Claude Code has run (it made ~/.claude/projects), no settings file: one line, nothing written.
    fs::create_dir_all(h.join(".claude/projects")).unwrap();
    let lock_before = fs::read(&lock).unwrap();
    let (code, out, err) = librarian(h, &["sync"]);
    assert_eq!(code, 0, "{out}{err}");
    let lines: Vec<&str> = err.lines().filter(|l| l.contains("claude-settings")).collect();
    assert_eq!(lines, [nudge], "{err}");
    assert_eq!(fs::read(&lock).unwrap(), lock_before, "a no-op sync leaves the lock byte-identical");
    assert!(!settings.exists(), "the nudge never writes");
    let (code, _, err) = librarian(h, &["update"]);
    assert_eq!(code, 0, "{err}");
    assert!(err.contains(nudge), "{err}");

    // --json: a field instead of the line.
    let report = sync_json(h);
    assert_eq!(report["claude_settings"]["reasons"], serde_json::json!(["not-set-up"]));
    assert_eq!(report["claude_settings"]["message"].as_str().unwrap(), nudge.trim_start_matches("warn: "));
    let (code, out, err) = librarian(h, &["save", "--json"]);
    assert_eq!(code, 0, "{err}");
    let saved: serde_json::Value = serde_json::from_str(&out).unwrap();
    assert_eq!(saved["sync"]["claude_settings"]["reasons"], serde_json::json!(["not-set-up"]));

    // Applied: silent.
    assert_eq!(librarian(h, &["claude-settings", "--apply"]).0, 0);
    let (code, out, err) = librarian(h, &["sync"]);
    assert_eq!(code, 0, "{out}{err}");
    assert!(!err.contains("claude-settings"), "{err}");
    assert!(sync_json(h).get("claude_settings").is_none());
}

#[test]
fn commands_keep_your_librarian_toml_comments_and_flag_typos() {
    let home = tempdir().unwrap();
    let h = home.path();
    assert_eq!(librarian(h, &["init", "--no-git"]).0, 0);
    let toml_path = h.join(".config/librarian/librarian.toml");
    let starter = fs::read_to_string(&toml_path).unwrap();
    assert!(starter.contains("# Personal skills, commands and rules"), "{starter}");

    let (code, out, err) = librarian(h, &["new", "skill", "demo", "-d", "A demo skill.", "--sync"]);
    assert_eq!(code, 0, "{out}{err}");
    let after = fs::read_to_string(&toml_path).unwrap();
    assert!(after.starts_with(&starter), "the starter text changed:\n{after}");
    assert!(after.ends_with("\n[[sources]]\nname = \"personal\"\npath = \"personal\"\n"), "{after}");

    // `plugin` for `plugins` would otherwise widen what gets installed without a word.
    fs::write(&toml_path, format!("{after}plugin = [\"engineering\"]\n")).unwrap();
    let (code, _, err) = librarian(h, &["status"]);
    assert_eq!(code, 0, "{err}");
    assert_eq!(err.matches("unknown key `plugin` in source 'personal'").count(), 1, "{err}");
    assert!(err.contains("rename it to `plugins`"), "{err}");

    let (code, out, err) = librarian(h, &["doctor", "--json"]);
    assert_eq!(code, 0, "{out}{err}");
    assert!(!err.contains("unknown key"), "doctor reports it as a finding, not on stderr: {err}");
    assert!(out.contains("\"config.unknown-key\""), "{out}");
    assert_eq!(librarian(h, &["doctor", "--strict"]).0, 1);
}

#[test]
fn status_remote_ttl_caches_upstream_checks_and_refreshes_on_update() {
    let home = tempdir().unwrap();
    let repo = tempdir().unwrap();
    let h = home.path();
    let r = repo.path();
    create_marketplace(r);

    assert_eq!(librarian(h, &["init", "--no-git"]).0, 0);
    let (code, out, err) = librarian(
        h,
        &["add", r.to_str().unwrap(), "--name", "team", "--plugin", "engineering"],
    );
    assert_eq!(code, 0, "{out}{err}");

    // Seed the TTL cache while up to date: no warning.
    let (code, out, err) = librarian(h, &["status", "--warn", "--remote-ttl", "4h"]);
    assert_eq!(code, 0, "{out}{err}");
    assert!(out.trim().is_empty(), "expected no warning when up to date: {out}");

    // Push a new upstream commit.
    write(
        &r.join("plugins/engineering/skills/grilling/SKILL.md"),
        "---\nname: grilling\ndescription: Grill the plan harder.\nmetadata:\n  version: 1.0.1\n---\nUpdated.\n",
    );
    commit_all(r, "bump grilling");

    // Within TTL, cached result is reused (no network check, still silent).
    let (code, out, err) = librarian(h, &["status", "--warn", "--remote-ttl", "4h"]);
    assert_eq!(code, 0, "{out}{err}");
    assert!(out.trim().is_empty(), "expected cached clean status within TTL: {out}");

    // `--remote-ttl 0s` bypasses the cache and detects the update.
    let (code, out, err) = librarian(h, &["status", "--warn", "--remote-ttl", "0s"]);
    assert_eq!(code, 0, "{out}{err}");
    assert!(out.contains("source 'team' has upstream updates"), "{out}");

    // `--remote-ttl 4h` now remembers the outdated remote commit without hitting upstream again.
    let (code, out, err) = librarian(h, &["status", "--warn", "--remote-ttl", "4h"]);
    assert_eq!(code, 0, "{out}{err}");
    assert!(out.contains("source 'team' has upstream updates"), "{out}");

    // After `librarian update`, the cache is refreshed so `--remote-ttl 4h` goes silent immediately.
    let (code, out, err) = librarian(h, &["update", "team"]);
    assert_eq!(code, 0, "{out}{err}");
    let (code, out, err) = librarian(h, &["status", "--warn", "--remote-ttl", "4h"]);
    assert_eq!(code, 0, "{out}{err}");
    assert!(out.trim().is_empty(), "expected clean status right after update: {out}");
}

#[test]
fn worktree_add_list_remove_for_git_source_and_item() {
    let home = tempdir().unwrap();
    let repo = tempdir().unwrap();
    let h = home.path();
    let r = repo.path();
    create_marketplace(r);

    assert_eq!(librarian(h, &["init", "--no-git"]).0, 0);
    let (code, out, err) = librarian(
        h,
        &["add", r.to_str().unwrap(), "--name", "team", "--plugin", "engineering"],
    );
    assert_eq!(code, 0, "{out}{err}");

    let lock_before = fs::read(h.join(".config/librarian/librarian.lock")).unwrap();
    let cached_head_before = git(&h.join(".local/share/librarian/sources/team"), &["rev-parse", "HEAD"]);

    // Add a worktree by skill name.
    let (code, out, err) = librarian(h, &["worktree", "add", "grilling", "papercut/fix-grilling", "--json"]);
    assert_eq!(code, 0, "{out}{err}");
    let created: serde_json::Value = serde_json::from_str(&out).unwrap();
    assert_eq!(created["source"], "team");
    assert_eq!(created["branch"], "papercut/fix-grilling");
    let wt_path = Path::new(created["path"].as_str().unwrap());
    let item_path = Path::new(created["item_path"].as_str().unwrap());
    assert!(wt_path.is_dir(), "worktree created at {}", wt_path.display());
    assert!(item_path.join("SKILL.md").is_file(), "item path points at skill folder");

    // Cached clone HEAD is untouched and a no-op sync keeps librarian.lock byte-identical.
    let cached_head_after = git(&h.join(".local/share/librarian/sources/team"), &["rev-parse", "HEAD"]);
    assert_eq!(cached_head_before, cached_head_after);
    assert_eq!(librarian(h, &["sync"]).0, 0);
    assert_eq!(fs::read(h.join(".config/librarian/librarian.lock")).unwrap(), lock_before);

    // `worktree list` shows the new worktree and excludes the cached clone itself.
    let (code, out, err) = librarian(h, &["worktree", "list", "--json"]);
    assert_eq!(code, 0, "{out}{err}");
    let listed: serde_json::Value = serde_json::from_str(&out).unwrap();
    let arr = listed.as_array().unwrap();
    assert_eq!(arr.len(), 1, "{out}");
    assert_eq!(arr[0]["branch"], "papercut/fix-grilling");

    // Dirty worktree refuses removal without --force, succeeds with --force.
    write(&wt_path.join("dirty.txt"), "uncommitted");
    let (code, _, _) = librarian(h, &["worktree", "remove", "papercut/fix-grilling"]);
    assert_eq!(code, 1);
    let (code, out, err) = librarian(h, &["worktree", "remove", "papercut/fix-grilling", "--force", "--json"]);
    assert_eq!(code, 0, "{out}{err}");
    assert!(!wt_path.exists());

    // Local sources are refused cleanly.
    assert_eq!(librarian(h, &["new", "skill", "mine", "-d", "My skill.", "--sync"]).0, 0);
    let (code, _, err) = librarian(h, &["worktree", "add", "personal", "papercut/nope"]);
    assert_eq!(code, 1);
    assert!(err.contains("local directory"), "{err}");
    let (code, _, err) = librarian(h, &["worktree", "add", "mine", "papercut/nope"]);
    assert_eq!(code, 1);
    assert!(err.contains("local source 'personal'"), "{err}");
}
