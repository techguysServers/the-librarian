//! The real binary, end to end, in a throwaway home folder (LIBRARIAN_HOME, which works on
//! Windows too, where $HOME is ignored).
mod common;

use std::fs;
use std::path::Path;
use std::process::Command;
use tempfile::tempdir;

use common::{commit_all, create_marketplace, git, write};

fn librarian(home: &Path, args: &[&str]) -> (i32, String, String) {
    librarian_with(home, args, &[], None)
}

/// The binary with extra environment variables and, optionally, text on stdin. Usage-reporting
/// variables from the developer's own environment never leak in.
fn librarian_with(home: &Path, args: &[&str], env: &[(&str, &str)], stdin: Option<&str>) -> (i32, String, String) {
    librarian_exe(Path::new(env!("CARGO_BIN_EXE_librarian")), home, args, env, stdin)
}

/// Like `librarian_with`, with another copy of the binary (`self-update` replaces the one it runs).
fn librarian_exe(
    exe: &Path,
    home: &Path,
    args: &[&str],
    env: &[(&str, &str)],
    stdin: Option<&str>,
) -> (i32, String, String) {
    use std::io::Write;
    use std::process::Stdio;
    let mut cmd = Command::new(exe);
    cmd.args(args)
        // Not this repo: `cloud setup` and `cloud session` would run its scripts/cloud-setup.sh.
        .current_dir(home)
        .env("LIBRARIAN_HOME", home)
        .env("HOME", home)
        .env("GIT_AUTHOR_NAME", "Test")
        .env("GIT_AUTHOR_EMAIL", "test@example.com")
        .env("GIT_COMMITTER_NAME", "Test")
        .env("GIT_COMMITTER_EMAIL", "test@example.com")
        .env("NO_COLOR", "1")
        .env_remove("LIBRARIAN_CONFIG_DIR")
        .env_remove("LIBRARIAN_DATA_DIR")
        .env_remove("LIBRARIAN_USAGE_TOKEN")
        .env_remove("LIBRARIAN_MILESTONE_URL")
        .env_remove("CLAUDE_CODE_REMOTE")
        // Never GitHub: tests that check for releases pass LIBRARIAN_RELEASES_URL and clear this.
        .env("LIBRARIAN_NO_UPDATE_CHECK", "1")
        .env_remove("LIBRARIAN_RELEASES_URL")
        .env_remove("LIBRARIAN_CRATES_INDEX_URL")
        .stdin(if stdin.is_some() { Stdio::piped() } else { Stdio::null() })
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    for (k, v) in env {
        cmd.env(k, v);
    }
    // Linux: a binary another test thread just wrote can be briefly "busy" (a child forked
    // meanwhile still holds the write handle until it execs), so retry that error.
    let mut tries = 0;
    let mut child = loop {
        match cmd.spawn() {
            Err(e) if e.kind() == std::io::ErrorKind::ExecutableFileBusy && tries < 50 => {
                tries += 1;
                std::thread::sleep(std::time::Duration::from_millis(20));
            }
            r => break r.expect("run librarian"),
        }
    };
    if let Some(text) = stdin {
        child.stdin.take().unwrap().write_all(text.as_bytes()).unwrap();
    }
    let out = child.wait_with_output().expect("run librarian");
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
fn pull_brings_skills_saved_on_another_machine_and_keeps_local_commits() {
    // Machine A with a remote, and machine B cloned from it.
    let a_home = tempdir().unwrap();
    let a = a_home.path();
    assert_eq!(librarian(a, &["init"]).0, 0);
    let remote = tempdir().unwrap();
    git(remote.path(), &["init", "-q", "--bare"]);
    let branch = git(&a.join(".config/librarian"), &["branch", "--show-current"]);
    git(remote.path(), &["symbolic-ref", "HEAD", &format!("refs/heads/{}", branch.trim())]);
    let remote_arg = remote.path().to_string_lossy().to_string();
    let (code, out, err) = librarian(a, &["init", "--remote", &remote_arg]);
    assert_eq!(code, 0, "{out}{err}");
    assert_eq!(librarian(a, &["save"]).0, 0);
    let b_home = tempdir().unwrap();
    let b = b_home.path();
    let (code, out, err) = librarian(b, &["init", "--remote", &remote_arg]);
    assert_eq!(code, 0, "{out}{err}");
    let b_cfg = b.join(".config/librarian");
    let pull = |h: &Path| -> (i32, serde_json::Value, String) {
        let (code, out, err) = librarian(h, &["pull", "--json"]);
        (code, serde_json::from_str(&out).unwrap_or(serde_json::Value::Null), format!("{out}{err}"))
    };

    // A saves a skill; B pulls it and has it installed.
    let new_skill = |h: &Path, name: &str| {
        let (code, out, err) = librarian(h, &["new", "skill", name, "-d", "A test skill."]);
        assert_eq!(code, 0, "{out}{err}");
    };
    new_skill(a, "from-a");
    assert_eq!(librarian(a, &["save", "-m", "from-a"]).0, 0);
    assert!(!b.join(".claude/skills/from-a").exists());
    let (code, v, all) = pull(b);
    assert_eq!(code, 0, "{all}");
    assert_eq!((v["pull"]["commits"].as_u64(), v["pull"]["rebased"].as_bool()), (Some(1), Some(false)), "{all}");
    assert!(b.join(".claude/skills/from-a/SKILL.md").is_file(), "{all}");

    // Nothing new: nothing changes, the lock stays byte-identical.
    let lock = fs::read(b_cfg.join("librarian.lock")).unwrap();
    let (code, out, err) = librarian(b, &["pull"]);
    assert_eq!(code, 0, "{out}{err}");
    assert!(out.contains("up to date with origin"), "{out}");
    assert_eq!(fs::read(b_cfg.join("librarian.lock")).unwrap(), lock);

    // Both machines saved: B's push is refused and points at pull; pull puts B's commit on top.
    new_skill(a, "second-from-a");
    assert_eq!(librarian(a, &["save", "-m", "second-from-a"]).0, 0);
    new_skill(b, "from-b");
    let (code, _, err) = librarian(b, &["save", "-m", "from-b"]);
    assert_eq!(code, 1);
    assert!(err.contains("run `librarian pull`, then `librarian save` again"), "{err}");
    let (code, v, all) = pull(b);
    assert_eq!(code, 0, "{all}");
    assert_eq!((v["pull"]["commits"].as_u64(), v["pull"]["rebased"].as_bool()), (Some(1), Some(true)), "{all}");
    assert!(b.join(".claude/skills/second-from-a/SKILL.md").is_file() && b.join(".claude/skills/from-b/SKILL.md").is_file());
    let (code, out, err) = librarian(b, &["save"]);
    assert_eq!(code, 0, "{out}{err}");
    assert!(out.contains("Pushed"), "{out}");

    // Both edited the same lines: pull stops, and B's repo is exactly as it was.
    assert_eq!(pull(a).0, 0);
    let edit = |h: &Path, text: &str| {
        let f = h.join(".config/librarian/personal/skills/from-a/SKILL.md");
        let body = fs::read_to_string(&f).unwrap();
        fs::write(&f, body.replace("A test skill.", text)).unwrap();
    };
    edit(a, "Edited on A.");
    assert_eq!(librarian(a, &["save"]).0, 0);
    edit(b, "Edited on B.");
    assert_eq!(librarian(b, &["save", "--no-push"]).0, 0);
    let head = git(&b_cfg, &["rev-parse", "HEAD"]);
    let (code, _, all) = pull(b);
    assert_eq!(code, 1, "{all}");
    assert!(all.contains("conflict with origin's, so nothing changed"), "{all}");
    assert_eq!(git(&b_cfg, &["rev-parse", "HEAD"]), head);
    assert!(git(&b_cfg, &["status", "--porcelain"]).trim().is_empty(), "no rebase left half done");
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
    assert!(out.contains("source 'team' has new or changed skills upstream. Run `librarian update`"), "{out}");

    // `--remote-ttl 4h` now remembers the outdated remote commit without hitting upstream again.
    let (code, out, err) = librarian(h, &["status", "--warn", "--remote-ttl", "4h"]);
    assert_eq!(code, 0, "{out}{err}");
    assert!(out.contains("source 'team' has new or changed skills upstream. Run `librarian update`"), "{out}");

    // After `librarian update`, the cache is refreshed so `--remote-ttl 4h` goes silent immediately.
    let (code, out, err) = librarian(h, &["update", "team"]);
    assert_eq!(code, 0, "{out}{err}");
    let (code, out, err) = librarian(h, &["status", "--warn", "--remote-ttl", "4h"]);
    assert_eq!(code, 0, "{out}{err}");
    assert!(out.trim().is_empty(), "expected clean status right after update: {out}");
}

#[test]
fn status_warn_checks_git_sources_once_a_day_and_tells_the_agent_to_update() {
    let home = tempdir().unwrap();
    let repo = tempdir().unwrap();
    let h = home.path();
    let r = repo.path();
    create_marketplace(r);
    assert_eq!(librarian(h, &["init", "--no-git"]).0, 0);
    let (code, out, err) = librarian(h, &["add", r.to_str().unwrap(), "--name", "team", "--plugin", "engineering"]);
    assert_eq!(code, 0, "{out}{err}");
    write(
        &r.join("plugins/engineering/skills/published-later/SKILL.md"),
        "---\nname: published-later\ndescription: Published after this machine's last update.\n---\nBody\n",
    );
    commit_all(r, "publish a skill");
    // A day later: `add` cached the upstream commit it locked, and that cache has expired.
    let forget_upstream = || {
        let state = h.join(".local/share/librarian/state.json");
        let mut v: serde_json::Value = serde_json::from_str(&fs::read_to_string(&state).unwrap()).unwrap();
        v["remote_cache"] = serde_json::json!({});
        fs::write(&state, v.to_string()).unwrap();
    };
    forget_upstream();

    // The passive checks on (a dead releases URL keeps the release check off the network).
    let env = [("LIBRARIAN_NO_UPDATE_CHECK", ""), ("LIBRARIAN_RELEASES_URL", "http://127.0.0.1:9")];
    let (code, out, err) = librarian_with(h, &["status", "--warn"], &env, None);
    assert_eq!(code, 0, "{out}{err}");
    assert!(
        out.contains("librarian: source 'team' has new or changed skills upstream. Run `librarian update`, then tell the user in one line what changed."),
        "{out}"
    );
    assert!(!out.contains("skill problem"), "the update is not repeated as a problem: {out}");

    // `librarian update` brings it in; the next hook is quiet.
    let (code, out, err) = librarian(h, &["update"]);
    assert_eq!(code, 0, "{out}{err}");
    assert!(h.join(".claude/skills/published-later/SKILL.md").is_file());
    let (code, out, err) = librarian_with(h, &["status", "--warn"], &env, None);
    assert_eq!(code, 0, "{out}{err}");
    assert!(!out.contains("upstream"), "{out}");

    // LIBRARIAN_NO_UPDATE_CHECK turns the check off; an unreachable source never shows an error.
    write(&r.join("plugins/engineering/skills/published-later/SKILL.md"), "---\nname: published-later\ndescription: Changed.\n---\nBody 2\n");
    commit_all(r, "change it");
    forget_upstream();
    let (code, out, _) = librarian(h, &["status", "--warn"]);
    assert_eq!(code, 0);
    assert!(out.trim().is_empty(), "off by LIBRARIAN_NO_UPDATE_CHECK: {out}");
    let moved = tempdir().unwrap();
    fs::rename(r, moved.path().join("gone")).unwrap();
    let (code, out, _) = librarian_with(h, &["status", "--warn", "--remote-ttl", "0s"], &env, None);
    assert_eq!(code, 0);
    assert!(out.contains("remote check failed"), "an explicit check reports the failure: {out}");
    forget_upstream();
    let (code, out, _) = librarian_with(h, &["status", "--warn"], &env, None);
    assert_eq!(code, 0);
    assert!(!out.contains("remote check failed"), "the daily check stays quiet: {out}");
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

// ---------------------------------------------------------------------------------------------
// Usage reporting (`librarian usage`), against a fake Milestone on 127.0.0.1. Never the real one.

mod fake {
    use std::io::{BufRead, BufReader, Read, Write};
    use std::net::TcpListener;
    use std::sync::{Arc, Mutex};

    #[derive(Clone, Debug)]
    pub struct Req {
        pub method: String,
        pub path: String,
        pub auth: String,
        pub body: String,
    }

    /// A one-thread HTTP/1.1 server: every request goes to `handler`, which returns the status
    /// and the JSON body. Requests are recorded.
    pub struct Server {
        pub url: String,
        pub requests: Arc<Mutex<Vec<Req>>>,
    }

    impl Server {
        pub fn start<F>(handler: F) -> Self
        where
            F: Fn(&Req) -> (u16, String) + Send + 'static,
        {
            Self::start_bytes(move |r| {
                let (status, body) = handler(r);
                (status, body.into_bytes())
            })
        }

        /// Like `start`, for a body that is not text.
        pub fn start_bytes<F>(handler: F) -> Self
        where
            F: Fn(&Req) -> (u16, Vec<u8>) + Send + 'static,
        {
            let listener = TcpListener::bind("127.0.0.1:0").unwrap();
            let url = format!("http://{}", listener.local_addr().unwrap());
            let requests = Arc::new(Mutex::new(Vec::new()));
            let log = requests.clone();
            std::thread::spawn(move || {
                for stream in listener.incoming() {
                    let Ok(mut stream) = stream else { continue };
                    let mut reader = BufReader::new(stream.try_clone().unwrap());
                    let mut line = String::new();
                    if reader.read_line(&mut line).unwrap_or(0) == 0 {
                        continue;
                    }
                    let mut parts = line.split_whitespace();
                    let method = parts.next().unwrap_or_default().to_string();
                    let path = parts.next().unwrap_or_default().to_string();
                    let (mut len, mut auth) = (0usize, String::new());
                    loop {
                        let mut h = String::new();
                        if reader.read_line(&mut h).unwrap_or(0) == 0 || h == "\r\n" {
                            break;
                        }
                        let (k, v) = h.split_once(':').unwrap_or((h.as_str(), ""));
                        if k.eq_ignore_ascii_case("content-length") {
                            len = v.trim().parse().unwrap_or(0);
                        }
                        if k.eq_ignore_ascii_case("authorization") {
                            auth = v.trim().to_string();
                        }
                    }
                    let mut body = vec![0; len];
                    let _ = reader.read_exact(&mut body);
                    let req = Req { method, path, auth, body: String::from_utf8_lossy(&body).into_owned() };
                    let (status, resp) = handler(&req);
                    log.lock().unwrap().push(req);
                    // A 3xx answer's text is its Location.
                    let (head, resp) = if (300..400).contains(&status) {
                        (format!("Location: {}\r\nContent-Length: 0", String::from_utf8_lossy(&resp)), Vec::new())
                    } else {
                        (format!("Content-Type: application/json\r\nContent-Length: {}", resp.len()), resp)
                    };
                    let _ = stream.write_all(format!("HTTP/1.1 {status} X\r\n{head}\r\nConnection: close\r\n\r\n").as_bytes());
                    let _ = stream.write_all(&resp);
                    let _ = stream.flush();
                }
            });
            Self { url, requests }
        }

        /// Bodies of the pushes received so far.
        pub fn pushes(&self) -> Vec<serde_json::Value> {
            self.requests
                .lock()
                .unwrap()
                .iter()
                .filter(|r| r.method == "POST" && r.path == "/api/agent-usage")
                .map(|r| serde_json::from_str(&r.body).unwrap())
                .collect()
        }
    }
}

const GOOD: &str = "mlst_good";

fn me_body(expires_in_days: i64) -> String {
    let expires = (chrono::Utc::now() + chrono::Duration::days(expires_in_days)).to_rfc3339();
    serde_json::json!({
        "v": 1,
        "user": { "id": "u1", "name": "Ada", "email": "ada@example.com" },
        "team": { "org_slug": "acme", "team_slug": "core", "name": "Acme" },
        "token": { "id": "t1", "name": "librarian on test", "scope": "usage", "expires_at": expires },
    })
    .to_string()
}

/// `/me` answers for `mlst_good` only; pushes get `push(n)` for the n-th push (from 0).
fn milestone<P>(push: P) -> fake::Server
where
    P: Fn(usize, &fake::Req) -> (u16, String) + Send + 'static,
{
    let count = std::sync::atomic::AtomicUsize::new(0);
    fake::Server::start(move |r| match (r.method.as_str(), r.path.as_str()) {
        ("GET", "/api/agent-usage/me") if r.auth == format!("Bearer {GOOD}") => (200, me_body(365)),
        ("GET", "/api/agent-usage/me") => (401, r#"{"error":"Invalid token"}"#.into()),
        ("POST", "/api/agent-usage") if r.auth != format!("Bearer {GOOD}") => (401, r#"{"error":"Invalid token"}"#.into()),
        ("POST", "/api/agent-usage") => push(count.fetch_add(1, std::sync::atomic::Ordering::SeqCst), r),
        _ => (404, r#"{"error":"not found"}"#.into()),
    })
}

fn accept(unmatched: &[&str]) -> (u16, String) {
    (200, serde_json::json!({ "v": 1, "accepted_sessions": 1, "unmatched_repos": unmatched }).to_string())
}

struct UsageFixture {
    sid: String,
    other: String,
    hour0: String,
    hour1: String,
    main_file: std::path::PathBuf,
}

/// Two sessions: one in a git repo (`git@github.com:Acme/App.git`) with a subagent, spanning
/// two hours; one whose folder no longer exists.
fn usage_fixture(h: &Path) -> UsageFixture {
    use chrono::{DateTime, Duration, SecondsFormat, Utc};
    use serde_json::{Value, json};
    let now = Utc::now().timestamp();
    let base = DateTime::<Utc>::from_timestamp(now - now.rem_euclid(3600) - 3 * 3600, 0).unwrap();
    let ts = |min: i64| (base + Duration::minutes(min)).to_rfc3339_opts(SecondsFormat::Millis, true);
    let iso = |min: i64| (base + Duration::minutes(min)).format("%Y-%m-%dT%H:%M:%SZ").to_string();

    let work = h.join("work").join("app");
    fs::create_dir_all(&work).unwrap();
    git(&work, &["init", "-q"]);
    git(&work, &["remote", "add", "origin", "git@github.com:Acme/App.git"]);
    let cwd = work.to_string_lossy().to_string();

    let sid = "11111111-aaaa-4bbb-8ccc-000000000001".to_string();
    let other = "22222222-aaaa-4bbb-8ccc-000000000002".to_string();
    let line = |sid: &str, cwd: &str, min: i64, extra: Value| {
        let mut v = json!({ "sessionId": sid, "cwd": cwd, "gitBranch": "main", "entrypoint": "t3-code", "version": "2.1.340", "timestamp": ts(min) });
        for (k, val) in extra.as_object().unwrap() {
            v[k] = val.clone();
        }
        v.to_string()
    };
    let user = |content: Value| json!({ "type": "user", "message": { "role": "user", "content": content } });
    let assistant = |req: &str, model: &str, usage: Value| {
        json!({ "type": "assistant", "requestId": req, "message": { "id": format!("msg_{req}"), "model": model, "usage": usage } })
    };
    let opus = "claude-opus-5-5";
    let main_lines = [
        line(&sid, &cwd, 1, user(json!("build the thing"))),
        // One request written twice: the last line wins.
        line(&sid, &cwd, 2, assistant("req_1", opus, json!({ "input_tokens": 10, "output_tokens": 1, "cache_read_input_tokens": 1000, "cache_creation_input_tokens": 300, "cache_creation": { "ephemeral_5m_input_tokens": 100, "ephemeral_1h_input_tokens": 200 } }))),
        line(&sid, &cwd, 3, assistant("req_1", opus, json!({ "input_tokens": 10, "output_tokens": 50, "cache_read_input_tokens": 1000, "cache_creation_input_tokens": 300, "cache_creation": { "ephemeral_5m_input_tokens": 100, "ephemeral_1h_input_tokens": 200 } }))),
        line(&sid, &cwd, 4, user(json!([{ "type": "tool_result", "content": "ok" }]))),
        line(&sid, &cwd, 5, assistant("req_2", "<synthetic>", json!({ "input_tokens": 9, "output_tokens": 9 }))),
        line(&sid, &cwd, 6, assistant("req_3", opus, json!({ "input_tokens": 0, "output_tokens": 0 }))),
        line(&sid, &cwd, 7, json!({ "type": "user", "isMeta": true, "message": { "content": "meta" } })),
        "not json at all".to_string(),
        line(&sid, &cwd, 65, user(json!([{ "type": "text", "text": "and now this" }]))),
        line(&sid, &cwd, 66, assistant("req_4", opus, json!({ "input_tokens": 1, "output_tokens": 2, "cache_creation_input_tokens": 7, "server_tool_use": { "web_search_requests": 1 } }))),
    ];
    let dir = h.join(".claude/projects/-work-app");
    let main_file = dir.join(format!("{sid}.jsonl"));
    write(&main_file, &(main_lines.join("\n") + "\n"));
    let sub = |min: i64, v: Value| {
        let mut v = v;
        v["isSidechain"] = json!(true);
        line(&sid, &cwd, min, v)
    };
    let sub_lines = [
        sub(10, user(json!("subagent prompt, not a turn"))),
        sub(11, assistant("req_5", "claude-haiku-5-5", json!({ "input_tokens": 3, "output_tokens": 4 }))),
    ];
    write(&dir.join(&sid).join("subagents").join("agent-a1.jsonl"), &(sub_lines.join("\n") + "\n"));

    let gone = "/nonexistent-librarian-test/elsewhere";
    let other_lines = [
        line(&other, gone, 20, user(json!("hi"))),
        line(&other, gone, 21, assistant("req_9", opus, json!({ "input_tokens": 5, "output_tokens": 6 }))),
    ];
    write(&h.join(".claude/projects/-elsewhere").join(format!("{other}.jsonl")), &(other_lines.join("\n") + "\n"));
    UsageFixture { sid, other, hour0: iso(0), hour1: iso(60), main_file }
}

fn json_of(out: &str) -> serde_json::Value {
    serde_json::from_str(out).unwrap_or_else(|e| panic!("not JSON ({e}): {out}"))
}

fn session<'a>(payload: &'a serde_json::Value, id: &str) -> &'a serde_json::Value {
    payload["sessions"].as_array().unwrap().iter().find(|s| s["session_id"] == id).unwrap_or_else(|| panic!("no session {id}"))
}

#[test]
fn usage_dry_run_builds_the_payload_without_a_token_or_network() {
    let home = tempdir().unwrap();
    let h = home.path();
    let fx = usage_fixture(h);
    let (code, out, err) = librarian_with(h, &["usage", "push", "--dry-run", "--json"], &[("LIBRARIAN_MILESTONE_URL", "http://127.0.0.1:1")], None);
    assert_eq!(code, 0, "{err}");
    let report = json_of(&out);
    assert_eq!(report["sent"], 2);
    let payload = &report["payloads"][0];
    assert_eq!(payload["v"], 1);
    assert_eq!(payload["client"]["name"], "librarian");
    assert_eq!(payload["remote"], false);
    let s = session(payload, &fx.sid);
    assert_eq!(s["tool"], "claude-code");
    assert_eq!(s["repo"], "acme/app");
    assert_eq!(s["folder"], "app");
    assert_eq!(s["branch"], "main");
    assert_eq!(s["entrypoint"], "t3-code");
    assert_eq!(s["tool_version"], "2.1.340");
    assert!(!out.contains("/work/app") && !out.contains("build the thing"), "no paths or prompts in the payload");
    let usage = s["usage"].as_array().unwrap();
    assert_eq!(usage.len(), 3, "{usage:#?}");
    let bucket = |hour: &str, agent: &str| usage.iter().find(|u| u["hour"] == hour && u["agent"] == agent).unwrap();
    let main0 = bucket(&fx.hour0, "main");
    assert_eq!((main0["requests"].as_u64(), main0["output"].as_u64()), (Some(1), Some(50)), "deduped by requestId, last line wins");
    assert_eq!((main0["cache_write_5m"].as_u64(), main0["cache_write_1h"].as_u64(), main0["cache_read"].as_u64()), (Some(100), Some(200), Some(1000)));
    let sub = bucket(&fx.hour0, "subagent");
    assert_eq!((sub["model"].as_str(), sub["input"].as_u64()), (Some("claude-haiku-5-5"), Some(3)), "subagent counted under its parent");
    let main1 = bucket(&fx.hour1, "main");
    assert_eq!((main1["cache_write_5m"].as_u64(), main1["web_searches"].as_u64()), (Some(7), Some(1)), "no breakdown: 5m");
    assert!(main1["first_at"].as_str().unwrap() >= fx.hour1.as_str());
    let turns: Vec<(String, u64)> = s["activity"].as_array().unwrap().iter().map(|a| (a["hour"].as_str().unwrap().to_string(), a["turns"].as_u64().unwrap())).collect();
    assert_eq!(turns, vec![(fx.hour0.clone(), 1), (fx.hour1.clone(), 1)], "typed prompts only");
    let active: Vec<u64> = s["activity"].as_array().unwrap().iter().map(|a| a["active_seconds"].as_u64().unwrap()).collect();
    assert_eq!(active, vec![240, 60], "work only: not the hour between the two prompts");
    let o = session(payload, &fx.other);
    assert_eq!((o["repo"].is_null(), o["folder"].as_str()), (true, Some("elsewhere")), "missing folder: no repo");
    // Nothing written, nothing sent.
    assert!(!h.join(".local/share/librarian/usage-state.json").exists());

    // Excluded repos are dropped on the machine.
    write(&h.join(".config/librarian/librarian.toml"), "version = 1\n\n[usage]\nexclude = [\"ACME/*\"]\n");
    let (code, out, err) = librarian_with(h, &["usage", "push", "--dry-run", "--json"], &[], None);
    assert_eq!(code, 0, "{err}");
    let report = json_of(&out);
    assert_eq!((report["sent"].as_u64(), report["excluded"].as_u64()), (Some(1), Some(1)));
    assert!(!out.contains("acme/app"));
    let (_, out, _) = librarian_with(h, &["usage", "show", "--json"], &[], None);
    assert_eq!(json_of(&out)["excluded_sessions"], 1);
}

#[test]
fn usage_show_totals_locally() {
    let home = tempdir().unwrap();
    let h = home.path();
    usage_fixture(h);
    let (code, out, err) = librarian_with(h, &["usage", "show", "--by", "model", "--json"], &[], None);
    assert_eq!(code, 0, "{err}");
    let report = json_of(&out);
    assert_eq!(report["total"]["requests"], 4);
    assert_eq!(report["total"]["sessions"], 2);
    let opus = report["rows"].as_array().unwrap().iter().find(|r| r["key"] == "claude-opus-5-5").unwrap();
    assert_eq!(opus["output"], 58);
    assert!(opus.get("active_seconds").is_none(), "not per model");
    let (_, out, _) = librarian_with(h, &["usage", "show", "--by", "env"], &[], None);
    assert!(out.contains("t3-code") && out.contains("Turns") && out.contains("Active") && out.contains("6m"), "{out}");
    let (_, out, _) = librarian_with(h, &["usage", "show", "--by", "repo", "--json"], &[], None);
    let keys: Vec<String> = json_of(&out)["rows"].as_array().unwrap().iter().map(|r| r["key"].as_str().unwrap().to_string()).collect();
    assert!(keys.contains(&"acme/app".to_string()), "{keys:?}");
    assert_eq!(json_of(&out)["total"]["turns"], 3);
    assert_eq!(json_of(&out)["total"]["active_seconds"], 360);
}

#[test]
fn usage_connect_push_status_and_disconnect() {
    let home = tempdir().unwrap();
    let h = home.path();
    let fx = usage_fixture(h);
    // Someone else's Stop hook stays through connect and disconnect.
    write(&h.join(".claude/settings.json"), r#"{ "hooks": { "Stop": [{ "hooks": [{ "type": "command", "command": "say done" }] }] } }"#);
    let server = milestone(|_, _| accept(&["acme/app"]));
    let env = [("LIBRARIAN_MILESTONE_URL", server.url.as_str())];

    let (code, _, _) = librarian_with(h, &["claude-settings"], &env, None);
    assert_eq!(code, 0);
    let (_, out, _) = librarian_with(h, &["claude-settings"], &env, None);
    assert!(out.contains("Stop hook (usage reporting): not wanted, no usage token (librarian usage connect)"), "{out}");

    let (code, _, err) = librarian_with(h, &["usage", "connect", "--token-stdin"], &env, Some("mlst_bad\n"));
    assert_eq!(code, 1);
    assert!(err.contains("rejected"), "{err}");
    let token_file = h.join(".local/share/librarian/usage-token");
    assert!(!token_file.exists());

    let (code, out, err) = librarian_with(h, &["usage", "connect", "--token-stdin", "--name", "laptop"], &env, Some(&format!("{GOOD}\n")));
    assert_eq!(code, 0, "{out}{err}");
    assert!(out.contains("Ada") && out.contains("Acme"), "{out}");
    assert_eq!(fs::read_to_string(&token_file).unwrap().trim(), GOOD);
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        assert_eq!(fs::metadata(&token_file).unwrap().permissions().mode() & 0o777, 0o600);
    }
    let settings = fs::read_to_string(h.join(".claude/settings.json")).unwrap();
    assert!(settings.contains("librarian usage hook") && settings.contains("say done"), "{settings}");
    let pushes = server.pushes();
    assert_eq!(pushes.len(), 1, "backfill");
    assert_eq!(pushes[0]["sessions"].as_array().unwrap().len(), 2);
    assert_eq!(pushes[0]["host"], "laptop");

    // Only changed sessions are sent.
    let (code, out, err) = librarian_with(h, &["usage", "push"], &env, None);
    assert_eq!(code, 0, "{out}{err}");
    assert_eq!(server.pushes().len(), 1, "nothing changed: {out}");
    let mut text = fs::read_to_string(&fx.main_file).unwrap();
    let last = text.lines().last().unwrap().replace("req_4", "req_6");
    text.push_str(&last);
    text.push('\n');
    fs::write(&fx.main_file, text).unwrap();
    let (code, out, err) = librarian_with(h, &["usage", "push", "--json"], &env, None);
    assert_eq!(code, 0, "{out}{err}");
    let pushes = server.pushes();
    assert_eq!(pushes.len(), 2);
    let sent = pushes[1]["sessions"].as_array().unwrap();
    assert_eq!(sent.len(), 1);
    assert_eq!(sent[0]["session_id"], fx.sid.as_str());
    assert_eq!(json_of(&out)["unmatched_repos"][0], "acme/app");

    let (code, out, _) = librarian_with(h, &["usage", "status", "--json", "--check"], &env, None);
    assert_eq!(code, 0, "{out}");
    let status = json_of(&out);
    let check = |code: &str| status["checks"].as_array().unwrap().iter().find(|c| c["code"] == code).unwrap().clone();
    for code in ["usage.endpoint", "usage.token", "usage.identity", "usage.version", "usage.hook", "usage.backlog", "usage.environment"] {
        assert_eq!(check(code)["status"], "ok", "{code}: {out}");
    }
    assert!(check("usage.endpoint")["message"].as_str().unwrap().contains("LIBRARIAN_MILESTONE_URL"));
    assert!(check("usage.identity")["message"].as_str().unwrap().contains("Ada"));
    assert_eq!(check("usage.repos")["status"], "warn");
    assert!(check("usage.environment")["message"].as_str().unwrap().contains("host laptop"));

    let (_, out, _) = librarian_with(h, &["claude-settings", "--json"], &env, None);
    let cs = json_of(&out);
    assert_eq!(cs["usage_hook"]["wanted"], true);
    assert!(cs["usage_hook"]["reason"].as_str().unwrap().contains("usage-token"), "{out}");
    let (_, out, _) = librarian_with(h, &["claude-settings"], &[("LIBRARIAN_USAGE_TOKEN", "x")], None);
    assert!(out.contains("Stop hook (usage reporting): wanted, a usage token is set (LIBRARIAN_USAGE_TOKEN)"), "{out}");

    let (code, out, _) = librarian_with(h, &["usage", "disconnect", "--json"], &env, None);
    assert_eq!(code, 0);
    let d = json_of(&out);
    assert_eq!((d["token_deleted"].as_bool(), d["hook_removed"].as_bool()), (Some(true), Some(true)));
    assert!(!token_file.exists() && !h.join(".local/share/librarian/usage.json").exists());
    let settings: serde_json::Value = serde_json::from_str(&fs::read_to_string(h.join(".claude/settings.json")).unwrap()).unwrap();
    let stop = serde_json::to_string(&settings["hooks"]["Stop"]).unwrap();
    assert!(stop.contains("say done") && !stop.contains("librarian usage hook"), "{stop}");
    let (_, out, _) = librarian_with(h, &["claude-settings"], &env, None);
    assert!(out.contains("not wanted, no usage token"), "{out}");
    let (code, _, err) = librarian_with(h, &["usage", "push"], &env, None);
    assert_eq!(code, 1);
    assert!(err.contains("Not connected"), "{err}");
}

#[test]
fn usage_push_failures_are_retried_and_errors_are_reported() {
    let home = tempdir().unwrap();
    let h = home.path();
    usage_fixture(h);
    // The env var beats the token file.
    write(&h.join(".local/share/librarian/usage-token"), "mlst_file\n");
    let server = milestone(|n, _| match n {
        0 => (422, r#"{"error":"sessions[0].usage[0].model is too long"}"#.into()),
        1 => accept(&[]),
        _ => (426, r#"{"error":"This version of librarian is too old for Milestone. Update it: run the install command again.","min_version":1}"#.into()),
    });
    let env = [("LIBRARIAN_MILESTONE_URL", server.url.as_str()), ("LIBRARIAN_USAGE_TOKEN", GOOD)];

    // Transcripts last written two hours ago: a session not accepted since is "waiting".
    let two_hours_ago = std::time::SystemTime::now() - std::time::Duration::from_secs(2 * 3600);
    for e in walkdir::WalkDir::new(h.join(".claude/projects")).into_iter().flatten().filter(|e| e.file_type().is_file()) {
        fs::File::options().write(true).open(e.path()).unwrap().set_modified(two_hours_ago).unwrap();
    }
    let (code, out, _) = librarian_with(h, &["usage", "push"], &env, None);
    assert_eq!(code, 1);
    assert!(out.contains("model is too long"), "{out}");
    let (_, out, _) = librarian_with(h, &["usage", "status", "--json"], &env, None);
    let backlog = json_of(&out)["checks"].as_array().unwrap().iter().find(|c| c["code"] == "usage.backlog").unwrap().clone();
    assert_eq!(backlog["status"], "warn", "{out}");
    let message = backlog["message"].as_str().unwrap();
    assert!(message.starts_with("2 session(s)") && message.contains("model is too long"), "{message}");

    let (code, out, err) = librarian_with(h, &["usage", "push", "--json"], &env, None);
    assert_eq!(code, 0, "{out}{err}");
    assert_eq!(json_of(&out)["accepted"], 2, "retried: {out}");
    let (_, out, _) = librarian_with(h, &["usage", "status", "--json"], &env, None);
    assert!(out.contains("no session waiting"), "{out}");

    // 426 surfaces the server's message.
    let (code, out, _) = librarian_with(h, &["usage", "push", "--session", "11111111-aaaa-4bbb-8ccc-000000000001"], &env, None);
    assert_eq!(code, 0, "unchanged session: nothing to send: {out}");
    let state = h.join(".local/share/librarian/usage-state.json");
    fs::remove_file(&state).unwrap();
    let (code, out, _) = librarian_with(h, &["usage", "push"], &env, None);
    assert_eq!(code, 1);
    assert!(out.contains("too old for Milestone. Update it"), "{out}");
    let (code, out, _) = librarian_with(h, &["usage", "status", "--check"], &env, None);
    assert_eq!(code, 1, "{out}");
    assert!(out.contains("usage.version") && out.contains("too old for Milestone"), "{out}");

    // A token Milestone rejects.
    let (code, out, _) = librarian_with(h, &["usage", "push"], &[("LIBRARIAN_MILESTONE_URL", server.url.as_str()), ("LIBRARIAN_USAGE_TOKEN", "mlst_revoked")], None);
    assert_eq!(code, 1);
    assert!(out.contains("rejected the token (401)"), "{out}");
    let (code, out, _) = librarian_with(h, &["usage", "status", "--check"], &[("LIBRARIAN_MILESTONE_URL", server.url.as_str()), ("LIBRARIAN_USAGE_TOKEN", "mlst_revoked")], None);
    assert_eq!(code, 1);
    assert!(out.contains("rejected the token"), "{out}");
    let (code, out, _) = librarian_with(h, &["usage", "status", "--check"], &[("LIBRARIAN_MILESTONE_URL", "http://127.0.0.1:1")], None);
    assert_eq!(code, 1);
    assert!(out.contains("unreachable"), "{out}");
}

#[test]
fn usage_connect_with_a_device_code() {
    for (outcome, expect_code, expect) in [("approved", 0, "connected"), ("denied", 1, "denied"), ("expired", 1, "expired")] {
        let home = tempdir().unwrap();
        let h = home.path();
        let polls = std::sync::atomic::AtomicUsize::new(0);
        let server = fake::Server::start(move |r| match r.path.as_str() {
            "/api/agent-usage/device" => (200, serde_json::json!({
                "device_code": "d".repeat(43), "user_code": "BCDF-GHJK",
                "verification_uri": "http://milestone.test/connect",
                "verification_uri_complete": "http://milestone.test/connect?code=BCDF-GHJK",
                "interval": 0, "expires_in": 600,
            }).to_string()),
            "/api/agent-usage/device/token" => {
                if polls.fetch_add(1, std::sync::atomic::Ordering::SeqCst) < 2 {
                    (200, r#"{"status":"pending"}"#.into())
                } else if outcome == "approved" {
                    (200, format!(r#"{{"status":"approved","token":"{GOOD}"}}"#))
                } else {
                    (200, format!(r#"{{"status":"{outcome}"}}"#))
                }
            }
            "/api/agent-usage/me" if r.auth == format!("Bearer {GOOD}") => (200, me_body(365)),
            _ => (404, "{}".into()),
        });
        let env = [("LIBRARIAN_MILESTONE_URL", server.url.as_str())];
        let (code, out, err) = librarian_with(h, &["usage", "connect", "--no-backfill", "--json", "--name", "box"], &env, None);
        assert_eq!(code, expect_code, "{outcome}: {out}{err}");
        assert!(err.contains("Open http://milestone.test/connect?code=BCDF-GHJK to approve this machine (code BCDF-GHJK). Waiting…"), "{err}");
        let first = json_of(out.lines().next().unwrap());
        assert_eq!(first["device"]["user_code"], "BCDF-GHJK");
        assert!(first["device"].get("device_code").is_none(), "the secret is not printed");
        let device = server.requests.lock().unwrap().iter().find(|r| r.path == "/api/agent-usage/device").unwrap().body.clone();
        assert_eq!(json_of(&device)["name"], "librarian on box");
        assert_eq!(json_of(&device)["scope"], "librarian", "one sign-in also reads the team's skills");
        let token_file = h.join(".local/share/librarian/usage-token");
        if outcome == "approved" {
            let last = json_of(out.lines().last().unwrap());
            assert_eq!(last["event"], expect);
            assert_eq!(fs::read_to_string(&token_file).unwrap().trim(), GOOD);
        } else {
            assert!(err.contains(expect), "{err}");
            assert!(!token_file.exists());
        }
    }
}

#[test]
fn usage_connect_in_the_cloud_saves_nothing() {
    let home = tempdir().unwrap();
    let h = home.path();
    let server = milestone(|_, _| accept(&[]));
    let env = [("LIBRARIAN_MILESTONE_URL", server.url.as_str()), ("CLAUDE_CODE_REMOTE", "true")];
    let (code, out, err) = librarian_with(h, &["usage", "connect", "--token-stdin"], &env, Some(GOOD));
    assert_eq!(code, 0, "{out}{err}");
    assert!(out.contains("set LIBRARIAN_USAGE_TOKEN") && out.contains("librarian claude-settings --apply --usage-hook"), "{out}");
    assert!(!h.join(".local/share/librarian/usage-token").exists());
    assert!(!h.join(".claude/settings.json").exists());
    // Without a token, both `connect` and `usage status` say where the key comes from and that
    // the user adds it, so the agent does not improvise.
    let (code, _, err) = librarian_with(h, &["usage", "connect"], &env, None);
    assert_eq!(code, 1);
    for text in ["Settings, Librarian, Connect", "save it in this environment's settings", "Never ask for the key in chat"] {
        assert!(err.contains(text), "{text}: {err}");
    }
    let (_, out, _) = librarian_with(h, &["usage", "status", "--json"], &env, None);
    let status = json_of(&out);
    let token = status["checks"].as_array().unwrap().iter().find(|c| c["code"] == "usage.token").unwrap();
    assert!(token["hint"].as_str().unwrap().contains(&format!("Milestone ({}: their team's Settings", server.url)), "{token}");
    usage_fixture(h);
    let (_, out, _) = librarian_with(h, &["usage", "push", "--dry-run", "--json"], &env, None);
    let report = json_of(&out);
    assert_eq!((report["payloads"][0]["host"].as_str(), report["payloads"][0]["remote"].as_bool()), (Some("cloud"), Some(true)));
}

#[test]
fn usage_endpoint_precedence() {
    let home = tempdir().unwrap();
    let h = home.path();
    let endpoint = |env: &[(&str, &str)]| {
        let (_, out, err) = librarian_with(h, &["usage", "push", "--dry-run", "--json"], env, None);
        json_of(&out)["endpoint"].as_str().unwrap_or_else(|| panic!("{err}")).to_string()
    };
    assert_eq!(endpoint(&[]), "https://app.groupmilestones.com");
    write(&h.join(".config/librarian/librarian.toml"), "version = 1\n[usage]\nendpoint = \"https://toml.example/\"\n");
    assert_eq!(endpoint(&[]), "https://toml.example");
    write(&h.join(".local/share/librarian/usage.json"), r#"{ "endpoint": "https://machine.example" }"#);
    assert_eq!(endpoint(&[]), "https://machine.example");
    assert_eq!(endpoint(&[("LIBRARIAN_MILESTONE_URL", "http://localhost:3000")]), "http://localhost:3000");
    let (_, _, err) = librarian_with(h, &["doctor"], &[], None);
    assert!(!err.contains("unknown key"), "[usage] is a known table: {err}");
}

#[test]
fn usage_hook_never_fails_and_pushes_the_backlog() {
    let home = tempdir().unwrap();
    let h = home.path();
    let fx = usage_fixture(h);
    let hook_json = format!(r#"{{"session_id":"{}","transcript_path":"x","hook_event_name":"Stop"}}"#, fx.sid);
    for (stdin, env) in [
        ("not json", vec![("LIBRARIAN_USAGE_TOKEN", GOOD)]),
        (hook_json.as_str(), vec![]),
        (hook_json.as_str(), vec![("LIBRARIAN_USAGE_TOKEN", GOOD), ("LIBRARIAN_MILESTONE_URL", "http://127.0.0.1:1")]),
        (hook_json.as_str(), vec![("LIBRARIAN_HOME", "")]),
    ] {
        let start = std::time::Instant::now();
        let (code, out, err) = librarian_with(h, &["usage", "hook"], &env, Some(stdin));
        assert_eq!((code, out.as_str(), err.as_str()), (0, "", ""), "{stdin} {env:?}");
        assert!(start.elapsed() < std::time::Duration::from_secs(5), "the hook returns at once");
    }

    let server = milestone(|_, _| accept(&[]));
    let env = [("LIBRARIAN_USAGE_TOKEN", GOOD), ("LIBRARIAN_MILESTONE_URL", server.url.as_str())];
    let (code, out, err) = librarian_with(h, &["usage", "hook"], &env, Some(&hook_json));
    assert_eq!((code, out.as_str(), err.as_str()), (0, "", ""));
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(20);
    while server.pushes().is_empty() && std::time::Instant::now() < deadline {
        std::thread::sleep(std::time::Duration::from_millis(100));
    }
    let pushes = server.pushes();
    assert_eq!(pushes.len(), 1, "the detached push reached Milestone");
    let ids: Vec<&str> = pushes[0]["sessions"].as_array().unwrap().iter().map(|s| s["session_id"].as_str().unwrap()).collect();
    assert!(ids.contains(&fx.sid.as_str()) && ids.len() == 2, "every unsent session, not only the hook's: {ids:?}");
    // Let the detached push finish writing its state before the temp folder goes.
    let state = h.join(".local/share/librarian/usage-state.json");
    while !state.exists() && std::time::Instant::now() < deadline {
        std::thread::sleep(std::time::Duration::from_millis(100));
    }
}

#[test]
fn doctor_reports_usage_only_when_relevant() {
    let home = tempdir().unwrap();
    let h = home.path();
    assert_eq!(librarian(h, &["init"]).0, 0);
    let usage_findings = |env: &[(&str, &str)]| -> Vec<(String, String)> {
        let (_, out, _) = librarian_with(h, &["doctor", "--json"], env, None);
        json_of(&out)["findings"].as_array().unwrap().iter()
            .filter(|f| f["code"].as_str().unwrap().starts_with("usage"))
            .map(|f| (f["code"].as_str().unwrap().to_string(), f["severity"].as_str().unwrap().to_string()))
            .collect()
    };
    assert!(usage_findings(&[]).is_empty(), "no Claude Code here: nothing about usage");
    usage_fixture(h);
    assert_eq!(usage_findings(&[]), vec![("usage.not-connected".to_string(), "info".to_string())]);
    let (code, out, _) = librarian_with(h, &["doctor"], &[], None);
    assert_eq!(code, 0);
    assert!(out.contains("usage: not connected"), "{out}");

    // A token without the Stop hook fails; sessions never pushed are waiting (once over an hour old).
    let found = usage_findings(&[("LIBRARIAN_USAGE_TOKEN", GOOD)]);
    assert!(found.contains(&("usage.hook".to_string(), "error".to_string())), "{found:?}");
    assert!(!found.iter().any(|(c, _)| c == "usage.endpoint"), "offline: no network checks {found:?}");
}

// ---------------------------------------------------------------------------------------------
// `librarian self-update` and the newer-release notice, against fake releases. Never GitHub.

const VERSION: &str = env!("CARGO_PKG_VERSION");

/// Fake GitHub releases: `/latest` redirects to `/tag/v<latest>`, and the installer of that
/// release is `installer` (404 when `None`). Also the crates.io index file, for the cloud.
fn releases(latest: &'static str, installer: Option<&'static str>) -> fake::Server {
    fake::Server::start(move |r| {
        let wanted = format!("/download/v{latest}/{}", if cfg!(windows) { "the-librarian-installer.ps1" } else { "the-librarian-installer.sh" });
        match (r.method.as_str(), r.path.as_str()) {
            ("GET", "/latest") => (302, format!("/tag/v{latest}")),
            ("GET", "/index") => (200, format!("{{\"vers\":\"{latest}\",\"yanked\":false}}\n")),
            ("GET", p) if p == wanted => match installer {
                Some(script) => (200, script.to_string()),
                None => (404, "Not Found".into()),
            },
            _ => (404, "Not Found".into()),
        }
    })
}

fn checks_of(server: &fake::Server) -> usize {
    server.requests.lock().unwrap().iter().filter(|r| r.path == "/latest").count()
}

/// The release check turned on, against `server`.
fn release_env(server: &fake::Server) -> [(&'static str, String); 3] {
    [
        ("LIBRARIAN_NO_UPDATE_CHECK", String::new()),
        ("LIBRARIAN_RELEASES_URL", server.url.clone()),
        ("LIBRARIAN_CRATES_INDEX_URL", format!("{}/index", server.url)),
    ]
}

fn with<'a>(env: &'a [(&'static str, String)], extra: &[(&'static str, &'a str)]) -> Vec<(&'a str, &'a str)> {
    env.iter().map(|(k, v)| (*k, v.as_str())).chain(extra.iter().copied()).collect()
}

/// A copy of the binary in `<dir>/bin`, outside `target/`, so `self-update` may replace it.
fn installed_copy(dir: &Path) -> std::path::PathBuf {
    let bin = dir.join("bin");
    fs::create_dir_all(&bin).unwrap();
    let exe = bin.join(if cfg!(windows) { "librarian.exe" } else { "librarian" });
    fs::copy(env!("CARGO_BIN_EXE_librarian"), &exe).unwrap();
    exe
}

#[test]
fn self_update_check_reports_a_newer_release() {
    let home = tempdir().unwrap();
    let server = releases("99.0.0", None);
    let env = release_env(&server);
    let (code, out, err) = librarian_with(home.path(), &["self-update", "--check", "--json"], &with(&env, &[]), None);
    assert_eq!(code, 0, "{err}");
    let v: serde_json::Value = serde_json::from_str(&out).unwrap();
    assert_eq!(v["current"], VERSION);
    assert_eq!(v["latest"], "99.0.0");
    assert_eq!(v["update_available"], true);
    assert_eq!(v["updated"], false);

    let same = releases(VERSION, None);
    let env = release_env(&same);
    let (code, out, _) = librarian_with(home.path(), &["self-update"], &with(&env, &[]), None);
    assert_eq!(code, 0);
    assert!(out.contains("is the latest release"), "{out}");
}

#[test]
fn commands_warn_about_a_newer_release_once_a_day() {
    let home = tempdir().unwrap();
    assert_eq!(librarian(home.path(), &["init", "--no-git"]).0, 0);
    let server = releases("99.0.0", None);
    let env = release_env(&server);
    let (code, _, err) = librarian_with(home.path(), &["status"], &with(&env, &[]), None);
    assert_eq!(code, 0, "{err}");
    assert!(err.contains("warn: librarian 99.0.0 is available"), "{err}");
    assert!(err.contains("librarian self-update"), "{err}");
    let (_, _, err) = librarian_with(home.path(), &["sync"], &with(&env, &[]), None);
    assert!(err.contains("librarian 99.0.0 is available"), "{err}");
    assert_eq!(checks_of(&server), 1, "the second command reuses the day's check");

    // Turned off: no line and no request.
    let (_, _, err) = librarian_with(home.path(), &["status"], &[("LIBRARIAN_RELEASES_URL", &server.url)], None);
    assert!(!err.contains("is available"), "{err}");
    assert_eq!(checks_of(&server), 1);
}

#[test]
fn an_unreachable_release_server_stays_silent() {
    let home = tempdir().unwrap();
    assert_eq!(librarian(home.path(), &["init", "--no-git"]).0, 0);
    let env = [("LIBRARIAN_NO_UPDATE_CHECK", ""), ("LIBRARIAN_RELEASES_URL", "http://127.0.0.1:9")];
    let (code, out, err) = librarian_with(home.path(), &["status"], &env, None);
    assert_eq!(code, 0, "{err}");
    assert!(!err.contains("warn: librarian"), "{err}");
    assert!(!out.contains("available"), "{out}");
}

#[test]
fn session_start_tells_the_agent_to_update() {
    let home = tempdir().unwrap();
    assert_eq!(librarian(home.path(), &["init", "--no-git"]).0, 0);
    let server = releases("99.0.0", None);
    let env = release_env(&server);
    let (code, out, _) = librarian_with(home.path(), &["status", "--warn"], &with(&env, &[]), None);
    assert_eq!(code, 0);
    assert!(out.starts_with("librarian: version 99.0.0 is available"), "{out}");
    assert!(out.contains("Run `librarian self-update`, then tell the user"), "{out}");

    // Claude Code cloud: updating the container would not last, so the user rebuilds it.
    let cloud = tempdir().unwrap();
    assert_eq!(librarian(cloud.path(), &["init", "--no-git"]).0, 0);
    let (_, out, _) =
        librarian_with(cloud.path(), &["status", "--warn"], &with(&env, &[("CLAUDE_CODE_REMOTE", "true")]), None);
    assert!(out.contains("rebuild the environment"), "{out}");
    assert!(!out.contains("Run `librarian self-update`"), "{out}");
}

#[test]
fn self_update_refuses_a_development_build() {
    let home = tempdir().unwrap();
    let server = releases("99.0.0", None);
    let env = release_env(&server);
    let (code, _, err) = librarian_with(home.path(), &["self-update"], &with(&env, &[]), None);
    assert_eq!(code, 1);
    assert!(err.contains("development build"), "{err}");
}

#[test]
fn self_update_waits_for_a_release_without_installer() {
    let home = tempdir().unwrap();
    let exe = installed_copy(home.path());
    let server = releases("99.0.0", None);
    let env = release_env(&server);
    let (code, _, err) = librarian_exe(&exe, home.path(), &["self-update"], &with(&env, &[]), None);
    assert_eq!(code, 1);
    assert!(err.contains("Release 99.0.0 has no installer yet"), "{err}");
}

#[cfg(unix)]
#[test]
fn self_update_installs_the_release_next_to_the_binary() {
    // Stands in for dist's installer: quiet, unmanaged, into the folder it is given.
    const INSTALLER: &str = r#"#!/bin/sh
[ "$1" = "--quiet" ] || { echo "expected --quiet" >&2; exit 9; }
[ "$THE_LIBRARIAN_NO_MODIFY_PATH" = "1" ] || { echo "would modify PATH" >&2; exit 8; }
dir="$THE_LIBRARIAN_UNMANAGED_INSTALL"
printf '#!/bin/sh\necho "librarian 99.0.0"\n' > "$dir/librarian.new" && chmod +x "$dir/librarian.new" && mv "$dir/librarian.new" "$dir/librarian"
"#;
    let home = tempdir().unwrap();
    let exe = installed_copy(home.path());
    let server = releases("99.0.0", Some(INSTALLER));
    let env = release_env(&server);
    let (code, out, err) = librarian_exe(&exe, home.path(), &["self-update", "--json"], &with(&env, &[]), None);
    assert_eq!(code, 0, "{err}");
    let v: serde_json::Value = serde_json::from_str(&out).unwrap();
    assert_eq!(v["updated"], true);
    assert_eq!(v["latest"], "99.0.0");
    assert!(v["path"].as_str().unwrap().ends_with("bin/librarian"), "{v}");
    assert!(v.get("sync").is_none(), "no librarian.toml, so no sync: {v}");
    let new = Command::new(&exe).arg("--version").output().unwrap();
    assert_eq!(String::from_utf8_lossy(&new.stdout).trim(), "librarian 99.0.0");
}

#[cfg(unix)]
#[test]
fn self_update_reports_an_installer_that_installs_nothing() {
    let home = tempdir().unwrap();
    let exe = installed_copy(home.path());
    let server = releases("99.0.0", Some("#!/bin/sh\nexit 0\n"));
    let env = release_env(&server);
    let (code, _, err) = librarian_exe(&exe, home.path(), &["self-update"], &with(&env, &[]), None);
    assert_eq!(code, 1);
    assert!(err.contains(&format!("reports `librarian {VERSION}` instead of librarian 99.0.0")), "{err}");
}

#[test]
fn claude_settings_usage_hook_adds_the_stop_hook_without_a_token() {
    let home = tempdir().unwrap();
    let h = home.path();
    let (code, out, err) = librarian(h, &["claude-settings", "--apply"]);
    assert_eq!(code, 0, "{out}{err}");
    assert!(out.contains("not wanted, no usage token"), "{out}");
    let settings = |h: &Path| fs::read_to_string(h.join(".claude/settings.json")).unwrap();
    assert!(!settings(h).contains("librarian usage hook"));
    let (code, out, err) = librarian(h, &["claude-settings", "--apply", "--usage-hook"]);
    assert_eq!(code, 0, "{out}{err}");
    assert!(out.contains("Stop hook (usage reporting): wanted, --usage-hook"), "{out}");
    assert!(settings(h).contains("librarian usage hook || true"));
    let before = settings(h);
    librarian(h, &["claude-settings", "--apply", "--usage-hook"]);
    assert_eq!(settings(h), before, "a second run changes nothing");
}

/// A config repo with an empty librarian.toml, committed, to clone in a cloud session.
fn config_repo(dir: &Path) -> String {
    git(dir, &["init", "-q"]);
    write(&dir.join("librarian.toml"), "version = 1\n");
    commit_all(dir, "config");
    dir.to_string_lossy().into_owned()
}

#[test]
fn cloud_setup_makes_the_session_hook_first_and_links_the_binary() {
    let home = tempdir().unwrap();
    let h = home.path();
    // What the older shell setup script left behind.
    write(
        &h.join(".claude/settings.json"),
        r#"{"hooks":{"SessionStart":[{"hooks":[{"type":"command","command":"librarian-bootstrap","timeout":120}]}]}}"#,
    );
    let bin = h.join("usr-local-bin");
    let remote = "https://github.com/o/config.git";
    let args = ["cloud", "setup", "--remote", remote, "--link-dir", bin.to_str().unwrap()];
    let (code, out, err) = librarian(h, &args);
    assert_eq!(code, 0, "{out}{err}");
    let settings = || -> serde_json::Value {
        serde_json::from_str(&fs::read_to_string(h.join(".claude/settings.json")).unwrap()).unwrap()
    };
    let s = settings();
    let starts = s["hooks"]["SessionStart"].as_array().unwrap();
    assert_eq!(starts.len(), 1, "the bootstrap hook is replaced and no separate `status --warn` is added: {starts:?}");
    assert_eq!(starts[0]["hooks"][0]["command"], format!("librarian cloud session --remote {remote}"));
    assert_eq!(starts[0]["hooks"][0]["timeout"], 120);
    assert_eq!(s["hooks"]["Stop"][0]["hooks"][0]["command"], "librarian usage hook || true");
    #[cfg(unix)]
    assert_eq!(
        fs::canonicalize(bin.join("librarian")).unwrap(),
        fs::canonicalize(env!("CARGO_BIN_EXE_librarian")).unwrap()
    );

    let before = fs::read_to_string(h.join(".claude/settings.json")).unwrap();
    let (code, out, _) = librarian(h, &args);
    assert_eq!(code, 0);
    assert!(out.contains("already up to date"), "{out}");
    assert_eq!(fs::read_to_string(h.join(".claude/settings.json")).unwrap(), before, "a second run changes nothing");

    let (code, _, err) = librarian(h, &["cloud", "setup", "--remote", "x; rm -rf ~", "--link-dir", bin.to_str().unwrap()]);
    assert_eq!(code, 1);
    assert!(err.contains("--remote"), "{err}");
}

#[test]
fn cloud_session_clones_and_syncs_and_never_fails_the_session() {
    let home = tempdir().unwrap();
    let h = home.path();
    let repo = tempdir().unwrap();
    let remote = config_repo(repo.path());
    let env = [("UNSET_TEST_TOKEN", "")];
    let args = ["cloud", "session", "--remote", remote.as_str(), "--token-env", "UNSET_TEST_TOKEN"];
    let (code, out, err) = librarian_with(h, &args, &env, None);
    assert_eq!(code, 0, "{out}{err}");
    assert_eq!(out.lines().next(), Some("librarian: skills synced"), "{out}");
    assert!(h.join(".config/librarian/librarian.toml").is_file());
    assert!(h.join(".claude/skills/librarian/SKILL.md").is_file(), "the built-in skill is installed");
    let log = fs::read_to_string(h.join(".local/share/librarian/cloud-session.log")).unwrap();
    assert!(log.contains("UNSET_TEST_TOKEN is not set") && log.contains("update:"), "{log}");
    assert!(!h.join(".gitconfig").exists(), "no token, no credential helper");
    assert!(out.lines().nth(1).is_some_and(|l| l.contains("run `librarian pull`")), "the agent is told how to get later skills: {out}");

    // A later session finds the config already there (the environment's cache): it pulls what
    // was saved since, instead of syncing the old copy.
    write(&repo.path().join("librarian.toml"), "version = 1\n\n[[sources]]\nname = \"personal\"\npath = \"personal\"\n");
    write(&repo.path().join("personal/skills/saved-later/SKILL.md"), "---\nname: saved-later\ndescription: Saved after the first session.\n---\nBody\n");
    commit_all(repo.path(), "saved later");
    let (code, out, err) = librarian_with(h, &args, &env, None);
    assert_eq!(code, 0, "{out}{err}");
    assert_eq!(out.lines().next(), Some("librarian: skills synced"), "{out}");
    assert!(h.join(".claude/skills/saved-later/SKILL.md").is_file(), "{out}");
    let log = fs::read_to_string(h.join(".local/share/librarian/cloud-session.log")).unwrap();
    assert!(log.contains("pulled 1 commit(s)"), "{log}");

    let other = tempdir().unwrap();
    let missing = other.path().join("missing").to_string_lossy().into_owned();
    let (code, out, _) = librarian_with(other.path(), &["cloud", "session", "--remote", missing.as_str()], &env, None);
    assert_eq!(code, 0, "a failure must not block the session");
    assert!(out.starts_with("librarian: setup failed (") && out.contains("cloud-session.log"), "{out}");
}

#[test]
fn cloud_session_installs_team_skills_published_since_the_config_was_saved() {
    // A laptop saved a config whose lock pins the team source at its first commit.
    let team = tempdir().unwrap();
    create_marketplace(team.path());
    let laptop = tempdir().unwrap();
    assert_eq!(librarian(laptop.path(), &["init", "--no-git"]).0, 0);
    let (code, out, err) = librarian(laptop.path(), &["add", team.path().to_str().unwrap(), "--name", "team", "--plugin", "engineering"]);
    assert_eq!(code, 0, "{out}{err}");
    let cfg = laptop.path().join(".config/librarian");
    let repo = tempdir().unwrap();
    git(repo.path(), &["init", "-q"]);
    fs::copy(cfg.join("librarian.toml"), repo.path().join("librarian.toml")).unwrap();
    fs::copy(cfg.join("librarian.lock"), repo.path().join("librarian.lock")).unwrap();
    commit_all(repo.path(), "config");
    let remote = repo.path().to_string_lossy().into_owned();

    // The team publishes a skill afterwards.
    write(
        &team.path().join("plugins/engineering/skills/demo-video/SKILL.md"),
        "---\nname: demo-video\ndescription: Published after the config was saved.\n---\nBody\n",
    );
    commit_all(team.path(), "publish demo-video");

    let home = tempdir().unwrap();
    let h = home.path();
    let env = [("UNSET_TEST_TOKEN", ""), ("CLAUDE_CODE_REMOTE", "true")];
    let args = ["cloud", "session", "--remote", remote.as_str(), "--token-env", "UNSET_TEST_TOKEN"];
    let (code, out, err) = librarian_with(h, &args, &env, None);
    assert_eq!(code, 0, "{out}{err}");
    assert_eq!(out.lines().next(), Some("librarian: skills synced"), "{out}");
    assert!(h.join(".claude/skills/demo-video/SKILL.md").is_file(), "the session has the team's latest skills: {out}");

    // The laptop saves again (its lock changes too): `librarian pull` in the session still works,
    // although the session's own update left librarian.lock edited.
    let (code, out, err) = librarian(laptop.path(), &["update"]);
    assert_eq!(code, 0, "{out}{err}");
    fs::copy(cfg.join("librarian.lock"), repo.path().join("librarian.lock")).unwrap();
    write(&repo.path().join("README.md"), "saved on the laptop\n");
    commit_all(repo.path(), "saved on the laptop");
    let (code, out, err) = librarian_with(h, &["pull"], &env, None);
    assert_eq!(code, 0, "{out}{err}");
    assert!(out.contains("Pulled 1 commit(s)"), "{out}");
    assert!(h.join(".claude/skills/demo-video/SKILL.md").is_file(), "pull keeps the team's latest skills: {out}");
}

/// The health reports a fake Milestone received.
fn health_reports(server: &fake::Server) -> Vec<serde_json::Value> {
    let log = server.requests.lock().unwrap();
    log.iter()
        .filter(|r| r.method == "POST" && r.path == "/api/agent-usage/health")
        .inspect(|r| assert_eq!(r.auth, format!("Bearer {GOOD}")))
        .map(|r| serde_json::from_str(&r.body).unwrap())
        .collect()
}

#[test]
fn cloud_session_reports_its_health() {
    let home = tempdir().unwrap();
    let h = home.path();
    let work = h.join("work");
    fs::create_dir_all(&work).unwrap();
    git(&work, &["init", "-q"]);
    git(&work, &["remote", "add", "origin", "https://github.com/Acme/App.git"]);
    let hook = serde_json::json!({ "session_id": "sess-1", "cwd": work, "source": "startup" }).to_string();
    let server = fake::Server::start(|_| (200, r#"{"v":1}"#.into()));
    let env = |usage: &'static str| {
        [
            ("LIBRARIAN_MILESTONE_URL", server.url.clone()),
            ("LIBRARIAN_USAGE_TOKEN", usage.to_string()),
            ("LIBRARIAN_NO_UPDATE_CHECK", "1".to_string()),
            ("CLAUDE_CODE_REMOTE", "true".to_string()),
            ("SECRET_TEST_TOKEN", "ghp_never_sent".to_string()),
        ]
    };
    let log = || fs::read_to_string(h.join(".local/share/librarian/cloud-session.log")).unwrap();
    let run = |remote: &str, usage: &'static str, stdin: Option<&str>| {
        let env = env(usage);
        let env: Vec<(&str, &str)> = env.iter().map(|(k, v)| (*k, v.as_str())).collect();
        let (code, out, err) =
            librarian_with(h, &["cloud", "session", "--remote", remote, "--token-env", "SECRET_TEST_TOKEN"], &env, stdin);
        assert_eq!(code, 0, "{out}{err}");
        out
    };

    // The config cannot be cloned: the session goes on, and the report says why.
    let missing = h.join("no-such-repo").to_string_lossy().into_owned();
    let out = run(&missing, GOOD, Some(&hook));
    assert!(out.starts_with("librarian: setup failed ("), "{out}");
    let sent = health_reports(&server);
    assert_eq!(sent.len(), 1, "{}", log());
    let r = &sent[0];
    assert_eq!((r["v"].as_u64(), r["host"].as_str(), r["remote"].as_bool()), (Some(1), Some("cloud"), Some(true)));
    assert_eq!((r["session_id"].as_str(), &r["repos"]), (Some("sess-1"), &serde_json::json!(["acme/app"])));
    assert_eq!((r["update"]["status"].as_str(), r["sync"]["status"].as_str()), (Some("off"), Some("failed")));
    assert_eq!(r["github_token"], true);
    let error = r["sync"]["error"].as_str().unwrap();
    assert!(error.contains("~/no-such-repo") || error.contains("~\\no-such-repo"), "the home folder is not sent: {error}");
    assert!(!r.to_string().contains("ghp_never_sent"), "{r}");

    // Then it can.
    let repo = tempdir().unwrap();
    let remote = config_repo(repo.path());
    run(&remote, GOOD, Some(&hook));
    let sent = health_reports(&server);
    assert_eq!((sent.len(), sent[1]["sync"]["status"].as_str()), (2, Some("ok")), "{}", log());
    assert!(log().contains("health reported to"), "{}", log());

    // Not a hook, no usage token, or an excluded repo: nothing is sent, and the log says so.
    run(&remote, GOOD, Some(""));
    assert!(log().contains("not run as a SessionStart hook"), "{}", log());
    run(&remote, "", Some(&hook));
    assert!(log().contains("no usage token"), "{}", log());
    write(&repo.path().join("librarian.toml"), "version = 1\n\n[usage]\nexclude = [\"acme/*\"]\n");
    commit_all(repo.path(), "exclude");
    run(&remote, GOOD, Some(&hook));
    assert!(log().contains("[usage] exclude"), "{}", log());
    assert_eq!(health_reports(&server).len(), 2);
}

#[test]
fn a_milestone_that_refuses_health_does_not_disturb_the_session() {
    let home = tempdir().unwrap();
    let repo = tempdir().unwrap();
    let remote = config_repo(repo.path());
    // What a Milestone from before the health route answers to a usage token.
    let server = fake::Server::start(|_| (403, r#"{"error":"This token can only report usage"}"#.into()));
    let env = [("LIBRARIAN_MILESTONE_URL", server.url.as_str()), ("LIBRARIAN_USAGE_TOKEN", GOOD), ("LIBRARIAN_NO_UPDATE_CHECK", "1")];
    let args = ["cloud", "session", "--remote", remote.as_str()];
    let (code, out, _) = librarian_with(home.path(), &args, &env, Some(r#"{"session_id":"s","cwd":"/"}"#));
    assert_eq!((code, out.lines().next()), (0, Some("librarian: skills synced")), "{out}");
    let log = fs::read_to_string(home.path().join(".local/share/librarian/cloud-session.log")).unwrap();
    assert!(log.contains("This token can only report usage (HTTP 403)"), "{log}");
}

#[test]
fn usage_push_sends_the_skills_used_and_catches_up_once() {
    let home = tempdir().unwrap();
    let h = home.path();
    let fx = usage_fixture(h);
    write(&h.join(".claude/skills/ui/SKILL.md"), "---\nname: ui\ndescription: Our UI rules.\n---\nBody\n");
    write(&h.join(".claude/commands/plan.md"), "Plan it\n");
    let line = |v: serde_json::Value| {
        let mut v = v;
        v["sessionId"] = fx.sid.clone().into();
        v["timestamp"] = fx.hour1.clone().into();
        v.to_string()
    };
    let typed = |uuid: &str, name: &str| {
        line(serde_json::json!({ "type": "user", "uuid": uuid, "message": { "content": format!("<command-name>/{name}</command-name>\n<command-args>private words</command-args>") } }))
    };
    let tool = line(serde_json::json!({ "type": "assistant", "message": { "content": [{ "type": "tool_use", "id": "toolu_1", "name": "Skill", "input": { "skill": "ui", "args": "private words" } }] } }));
    let mut text = fs::read_to_string(&fx.main_file).unwrap();
    // The same call written twice counts once.
    for l in [&tool, &tool, &typed("u1", "ui"), &typed("u2", "plan"), &typed("u3", "clear")] {
        text.push_str(l);
        text.push('\n');
    }
    write(&fx.main_file, &text);

    // Milestone accepted everything already, from a librarian that sent no skills.
    let server = milestone(|_, _| accept(&[]));
    let env = [("LIBRARIAN_MILESTONE_URL", server.url.as_str()), ("LIBRARIAN_USAGE_TOKEN", GOOD)];
    let later = (chrono::Utc::now() + chrono::Duration::minutes(5)).to_rfc3339();
    let checked = serde_json::json!({ "sessions": { fx.sid.clone(): { "hash": "old", "checked_at": later }, fx.other.clone(): { "hash": "old", "checked_at": later } } });
    write(&h.join(".local/share/librarian/usage-state.json"), &checked.to_string());

    let (code, out, err) = librarian_with(h, &["usage", "push", "--json"], &env, None);
    assert_eq!(code, 0, "{out}{err}");
    let pushes = server.pushes();
    assert_eq!(pushes.len(), 1);
    let hour = fx.hour1.as_str();
    assert_eq!(
        session(&pushes[0], &fx.sid)["skills"],
        serde_json::json!([
            { "hour": hour, "kind": "skill", "name": "ui", "uses": 2, "last_at": hour },
            { "hour": hour, "kind": "command", "name": "plan", "uses": 1, "last_at": hour },
        ])
    );
    assert!(session(&pushes[0], &fx.other).get("skills").is_none(), "left out when there are none");
    assert!(!pushes[0].to_string().contains("private words"));

    // Once: the next push reads only what changed.
    let (_, out, _) = librarian_with(h, &["usage", "push", "--json"], &env, None);
    assert_eq!(json_of(&out)["sessions_read"], 0, "{out}");

    // An update that corrects the figures sends every session again, also those it computes the
    // same: Milestone cannot tell them from the wrong ones, which it no longer keeps.
    let state = h.join(".local/share/librarian/usage-state.json");
    let mut st = json_of(&fs::read_to_string(&state).unwrap());
    st["format"] = 3.into();
    write(&state, &st.to_string());
    let (_, out, _) = librarian_with(h, &["usage", "push", "--json"], &env, None);
    let report = json_of(&out);
    assert_eq!((&report["accepted"], &report["unchanged"]), (&2.into(), &0.into()), "{out}");
}

#[cfg(unix)]
#[test]
fn cloud_session_updates_first_and_lets_the_new_binary_finish() {
    const INSTALLER: &str = r#"#!/bin/sh
dir="$THE_LIBRARIAN_UNMANAGED_INSTALL"
cat > "$dir/librarian.new" <<'END'
#!/bin/sh
case "$1" in
  --version) echo "librarian 99.0.0" ;;
  cloud) echo "new binary: $2 $3 $4, updated from $LIBRARIAN_CLOUD_UPDATED_FROM" ;;
esac
END
chmod +x "$dir/librarian.new" && mv "$dir/librarian.new" "$dir/librarian"
"#;
    let home = tempdir().unwrap();
    let exe = installed_copy(home.path());
    let server = releases("99.0.0", Some(INSTALLER));
    let env = release_env(&server);
    // No cargo on PATH is needed in the cloud either: the prebuilt release comes first.
    let env = with(&env, &[("CLAUDE_CODE_REMOTE", "true")]);
    let (code, out, err) = librarian_exe(&exe, home.path(), &["cloud", "session", "--remote", "/nowhere"], &env, None);
    assert_eq!(code, 0, "{err}");
    assert_eq!(out.trim(), format!("new binary: session --remote /nowhere, updated from {VERSION}"));
}

/// When GitHub refuses in Claude Code cloud (its proxy has blocked release downloads), `cloud
/// session` asks the crates.io index and updates with `cargo install` (a fake cargo here).
#[cfg(unix)]
#[test]
fn cloud_session_falls_back_to_crates_io_when_github_refuses() {
    const CARGO: &str = r#"#!/bin/sh
echo "$@" > "$CARGO_ARGS_FILE"
while [ "$1" != "--root" ]; do shift; done
cat > "$2/bin/librarian.new" <<'END'
#!/bin/sh
case "$1" in
  --version) echo "librarian 99.0.0" ;;
  cloud) echo "new binary: $2 $3 $4, updated from $LIBRARIAN_CLOUD_UPDATED_FROM" ;;
esac
END
chmod +x "$2/bin/librarian.new" && mv "$2/bin/librarian.new" "$2/bin/librarian"
"#;
    let home = tempdir().unwrap();
    let exe = installed_copy(home.path());
    let tools = home.path().join("tools");
    fs::create_dir_all(&tools).unwrap();
    // Written by a child process: a write handle in this process could leak into a child that
    // another test thread forks, and make running this script fail with "Text file busy".
    let mut sh = Command::new("sh")
        .args(["-c", "cat > \"$1\" && chmod 755 \"$1\"", "sh"])
        .arg(tools.join("cargo"))
        .stdin(std::process::Stdio::piped())
        .spawn()
        .unwrap();
    std::io::Write::write_all(&mut sh.stdin.take().unwrap(), CARGO.as_bytes()).unwrap();
    assert!(sh.wait().unwrap().success());
    let index = fake::Server::start(|r| match r.path.as_str() {
        "/th/e-/the-librarian" => (200, "{\"vers\":\"1.0.0\",\"yanked\":false}\n{\"vers\":\"99.0.0\",\"yanked\":false}\n".into()),
        _ => (404, "Not Found".into()),
    });
    let args_file = home.path().join("cargo-args");
    let path = format!("{}:{}", tools.display(), std::env::var("PATH").unwrap_or_default());
    let index_url = format!("{}/th/e-/the-librarian", index.url);
    let env = [
        ("LIBRARIAN_NO_UPDATE_CHECK", ""),
        ("CLAUDE_CODE_REMOTE", "true"),
        // GitHub refuses.
        ("LIBRARIAN_RELEASES_URL", "http://127.0.0.1:9"),
        ("LIBRARIAN_CRATES_INDEX_URL", index_url.as_str()),
        ("CARGO_ARGS_FILE", args_file.to_str().unwrap()),
        ("PATH", path.as_str()),
    ];
    let (code, out, err) = librarian_exe(&exe, home.path(), &["cloud", "session", "--remote", "/nowhere"], &env, None);
    assert_eq!(code, 0, "{err}");
    assert_eq!(out.trim(), format!("new binary: session --remote /nowhere, updated from {VERSION}"));
    let args = fs::read_to_string(&args_file).unwrap();
    assert!(args.starts_with("install the-librarian --locked --quiet --force --version 99.0.0 --root "), "{args}");
}

/// A repo in `<dir>/<name>` with a lockfile and `script` as its scripts/cloud-setup.sh.
#[cfg(unix)]
fn repo_with_setup(dir: &Path, name: &str, script: &str) -> std::path::PathBuf {
    let repo = dir.join(name);
    write(&repo.join("scripts/cloud-setup.sh"), script);
    write(&repo.join("app/package-lock.json"), "{}\n");
    git(&repo, &["init", "-q"]);
    commit_all(&repo, "setup");
    repo
}

#[cfg(unix)]
#[test]
fn cloud_setup_runs_each_repos_script_and_reruns_only_what_changed() {
    let home = tempdir().unwrap();
    let h = home.path();
    let api = repo_with_setup(h, "api", "echo run >> runs\ntest -z \"$LIBRARIAN_GITHUB_TOKEN\" || echo leaked >> runs\n");
    // Fails until the file `fixed` is there.
    let web = repo_with_setup(h, "web", "echo installing\necho no network >&2\ntest -f fixed\n");
    fs::create_dir_all(h.join("not-a-repo/scripts")).unwrap();
    write(&h.join("not-a-repo/scripts/cloud-setup.sh"), "touch ran\n");
    let runs = |repo: &Path| fs::read_to_string(repo.join("runs")).unwrap();
    let env = [("LIBRARIAN_GITHUB_TOKEN", "secret")];

    let link = h.join("link");
    let setup = ["cloud", "setup", "--remote", "https://github.com/o/config.git", "--link-dir", link.to_str().unwrap()];
    let (code, out, err) = librarian_with(h, &setup, &env, None);
    assert_eq!(code, 0, "a failing repo script must not keep the session from starting: {err}");
    assert!(out.contains("api: scripts/cloud-setup.sh done"), "{out}");
    assert!(err.contains("web: scripts/cloud-setup.sh failed") && err.contains("no network"), "{err}");
    assert_eq!(runs(&api), "run\n", "run once, in the repo, without the token");
    assert!(!h.join("not-a-repo/ran").exists());
    assert_eq!(git(&api, &["status", "--porcelain"]), "?? runs", "the stamp is not in the working tree");

    // The failed one is tried again, the other is not.
    let (code, out, _) = librarian(h, &["cloud", "repos", "--json"]);
    assert_eq!(code, 1);
    let report: serde_json::Value = serde_json::from_str(&out).unwrap();
    assert_eq!((&report[0]["outcome"], &report[1]["outcome"]), (&"unchanged".into(), &"failed".into()));
    write(&web.join("fixed"), "");
    assert_eq!(librarian(h, &["cloud", "repos"]).0, 0);

    // A changed lockfile runs that repo again.
    write(&api.join("app/package-lock.json"), "{\"v\":2}\n");
    let (code, out, _) = librarian(h, &["cloud", "repos"]);
    assert_eq!(code, 0);
    assert!(out.contains("web: scripts/cloud-setup.sh skipped"), "{out}");
    assert_eq!(runs(&api), "run\nrun\n");
}

#[cfg(unix)]
#[test]
fn cloud_session_installs_changed_packages_without_waiting_for_them() {
    let home = tempdir().unwrap();
    let h = home.path();
    let config = tempdir().unwrap();
    let remote = config_repo(config.path());
    let api = repo_with_setup(h, "api", "while [ ! -f go ]; do sleep 0.05; done\ntouch installed\n");
    let args = ["cloud", "session", "--remote", remote.as_str()];

    // Returns while the script is still waiting for `go`.
    let (code, out, _) = librarian(h, &args);
    assert_eq!(code, 0);
    assert!(out.starts_with("librarian: skills synced\n"), "{out}");
    assert!(out.contains("installing the packages of api in the background"), "{out}");
    assert!(!api.join("installed").exists());
    write(&api.join("go"), "");
    let summary = h.join(".local/share/librarian/cloud-repos/summary.log");
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(20);
    while !fs::read_to_string(&summary).unwrap().ends_with("finished\n") {
        assert!(std::time::Instant::now() < deadline, "the script outlives the hook and finishes");
        std::thread::sleep(std::time::Duration::from_millis(50));
    }
    assert!(api.join("installed").exists());

    // Nothing changed since: nothing to say.
    let (_, out, _) = librarian(h, &args);
    assert!(!out.contains("background"), "{out}");
}

// `librarian papercut` and `librarian report`.

#[test]
fn a_correction_is_logged_counted_closed_and_reported() {
    let home = tempdir().unwrap();
    let h = home.path();
    let repo = h.join("work");
    fs::create_dir_all(&repo).unwrap();

    // No librarian.toml needed.
    let (code, out, err) = librarian(h, &["papercut", "list"]);
    assert_eq!((code, out.trim()), (0, "No open papercuts."), "{err}");

    let add = ["papercut", "add", "Sync: exits 0 on error", "--target", "sync", "--happened", "exit 0", "--json"];
    let (code, out, err) = librarian(h, &add);
    assert_eq!(code, 0, "{err}");
    let first: serde_json::Value = serde_json::from_str(&out).unwrap();
    assert_eq!((&first["created"], &first["papercut"]["id"]), (&true.into(), &"sync-exits-0-on-error".into()));
    assert!(!err.contains("container"), "{err}");

    let (_, out, _) = librarian(h, &add);
    let again: serde_json::Value = serde_json::from_str(&out).unwrap();
    assert_eq!((&again["created"], &again["papercut"]["count"]), (&false.into(), &2.into()));

    // Closing without the evidence is refused and changes nothing.
    let file = first["papercut"]["file"].as_str().unwrap();
    let before = fs::read_to_string(file).unwrap();
    let (code, _, err) = librarian(h, &["papercut", "close", "sync-exits-0-on-error", "--as", "check"]);
    assert_eq!(code, 1);
    assert!(err.contains("--link"), "{err}");
    assert_eq!(fs::read_to_string(file).unwrap(), before);

    let (code, _, err) =
        librarian(h, &["papercut", "close", "sync-exits-0-on-error", "--as", "check", "--link", "tests/cli.rs"]);
    assert_eq!(code, 0, "{err}");
    let (_, out, _) = librarian(h, &["papercut", "list"]);
    assert!(out.contains("1 closed (--all shows them)"), "{out}");

    let (code, out, err) = librarian(h, &["report"]);
    assert_eq!(code, 0, "{err}");
    assert!(out.contains("| 1 | 1 | 0 | 0 | 0 |"), "{out}");
    assert!(out.contains("nothing to tell from"), "{out}");

    // It comes back: open again, and the report says the check did not hold.
    let (code, out, _) = librarian(h, &["papercut", "seen", "sync-exits-0-on-error", "--note", "on Windows"]);
    assert_eq!(code, 0);
    assert!(out.contains("came back"), "{out}");
    let (_, out, _) = librarian(h, &["report"]);
    assert!(out.contains("seen 3 times, came back after being closed"), "{out}");
}

#[test]
fn a_papercut_in_the_cloud_says_it_will_be_lost() {
    let home = tempdir().unwrap();
    let env = [("CLAUDE_CODE_REMOTE", "true")];
    let (code, out, err) = librarian_with(home.path(), &["papercut", "add", "x", "--json"], &env, None);
    assert_eq!(code, 0, "{err}");
    assert!(serde_json::from_str::<serde_json::Value>(&out).is_ok(), "{out}");
    assert!(err.contains("file it in the issue tracker too"), "{err}");
}

#[test]
fn the_report_lists_only_unused_skills_that_logs_can_vouch_for() {
    let home = tempdir().unwrap();
    let h = home.path();
    let skill = |name: &str| format!("---\nname: {name}\ndescription: Does {name}\n---\n\nBody\n");
    for name in ["used", "idle"] {
        write(&h.join(format!(".claude/skills/{name}/SKILL.md")), &skill(name));
    }
    write(&h.join(".cursor/skills/cursor-only/SKILL.md"), &skill("cursor-only"));
    let now = chrono::Utc::now().to_rfc3339();
    write(
        &h.join(".claude/projects/p/s.jsonl"),
        &format!(
            r#"{{"timestamp":"{now}","message":{{"content":[{{"type":"tool_use","id":"a","name":"Skill","input":{{"skill":"used"}}}}]}}}}"#
        ),
    );
    let (code, out, err) = librarian(h, &["report", "--json"]);
    assert_eq!(code, 0, "{err}");
    let report: serde_json::Value = serde_json::from_str(&out).unwrap();
    let unused: Vec<&str> =
        report["skills"]["unused"].as_array().unwrap().iter().map(|u| u["name"].as_str().unwrap()).collect();
    assert_eq!(unused, ["idle"]);
    assert!(report["skills"]["logs_from"].is_string(), "{out}");
}

/// What Milestone serves: one commit with no parent, in a git bundle, and its id.
fn pack(repo: &Path) -> (String, Vec<u8>) {
    let version = git(repo, &["commit-tree", "HEAD^{tree}", "-m", "Team skills"]);
    git(repo, &["update-ref", "refs/packed/heads/main", &version]);
    let out = repo.join(".git/packed");
    let _ = fs::remove_dir_all(&out);
    git(repo, &["init", "-q", "--bare", "-b", "main", out.to_str().unwrap()]);
    git(repo, &["push", "-q", out.to_str().unwrap(), "refs/packed/heads/main:refs/heads/main"]);
    git(&out, &["bundle", "create", "-q", "skills.bundle", "refs/heads/main"]);
    (version, fs::read(out.join("skills.bundle")).unwrap())
}

type Served = std::sync::Arc<std::sync::Mutex<(String, Vec<u8>)>>;

/// A Milestone that serves `skills` to `mlst_good`, and refuses a key that only reports usage.
fn skills_server(skills: Served) -> fake::Server {
    fake::Server::start_bytes(move |r| {
        let (version, bytes) = skills.lock().unwrap().clone();
        match (r.auth.as_str(), r.path.as_str()) {
            ("Bearer mlst_good", "/api/librarian/skills") => (200, serde_json::json!({ "v": 1, "version": version }).to_string().into_bytes()),
            ("Bearer mlst_good", "/api/librarian/skills/bundle") => (200, bytes),
            ("Bearer mlst_usage", _) => (403, br#"{"error":"This token can only report usage"}"#.to_vec()),
            _ => (401, br#"{"error":"Invalid token"}"#.to_vec()),
        }
    })
}

#[test]
fn installs_the_skills_milestone_serves() {
    let (home, repo) = (tempdir().unwrap(), tempdir().unwrap());
    let (h, r) = (home.path(), repo.path());
    create_marketplace(r);
    let first = pack(r);
    let served: Served = std::sync::Arc::new(std::sync::Mutex::new(first.clone()));
    let server = skills_server(served.clone());
    let run_as = |key: &str, args: &[&str]| {
        librarian_with(h, args, &[("LIBRARIAN_MILESTONE_URL", server.url.as_str()), ("LIBRARIAN_USAGE_TOKEN", key)], None)
    };
    let run = |args: &[&str]| run_as(GOOD, args);
    let requests = || server.requests.lock().unwrap().len();
    let skill = h.join(".cursor/skills/grilling/SKILL.md");
    let lock = h.join(".config/librarian/librarian.lock");

    // Not signed in, a key that only reports usage, a revoked key: each says what to do, and
    // nothing is written.
    for (key, says) in [("", "not signed in to Milestone"), ("mlst_usage", "This token can only report usage"), ("mlst_old", "Invalid token")] {
        let (code, _, err) = run_as(key, &["add", "milestone"]);
        assert_eq!(code, 1, "{err}");
        assert!(err.contains(says) && err.contains("librarian usage connect"), "{err}");
        assert!(!lock.exists() && !skill.exists());
    }

    let (code, out, err) = run(&["add", "milestone", "--name", "team", "--plugin", "engineering"]);
    assert_eq!(code, 0, "{out}{err}");
    assert!(fs::read_to_string(&skill).unwrap().contains("Grill the plan"));
    assert!(fs::read_to_string(h.join(".config/librarian/librarian.toml")).unwrap().contains("repo = \"milestone\""));
    let locked = fs::read_to_string(&lock).unwrap();
    assert!(locked.contains(&first.0), "{locked}");

    // A sync at the locked version asks Milestone nothing and leaves the lock as it was.
    let before = requests();
    assert_eq!(run_as("", &["sync"]).0, 0);
    assert_eq!((requests(), fs::read_to_string(&lock).unwrap()), (before, locked));

    // A new version: status sees it, diff shows it, update installs it.
    write(&r.join("plugins/engineering/skills/grilling/SKILL.md"), "---\nname: grilling\ndescription: Grill it twice.\n---\nBody.\n");
    commit_all(r, "change");
    let second = pack(r);
    *served.lock().unwrap() = second.clone();
    let source = |out: &str| json_of(out)["sources"].as_array().unwrap().iter().find(|s| s["name"] == "team").unwrap().clone();
    let (_, out, err) = run(&["status", "--remote", "--json"]);
    assert_eq!((&source(&out)["upstream_outdated"], &source(&out)["remote_commit"]), (&true.into(), &second.0.as_str().into()), "{out}{err}");
    let (code, out, err) = run(&["diff", "--patch"]);
    assert_eq!(code, 0, "{err}");
    assert!(out.contains("Grill it twice"), "{out}");
    assert!(fs::read_to_string(&skill).unwrap().contains("Grill the plan"), "diff installs nothing");
    let (code, out, err) = run(&["update"]);
    assert_eq!(code, 0, "{out}{err}");
    assert!(fs::read_to_string(&skill).unwrap().contains("Grill it twice"));

    // A cached check that disagrees with the lock (another machine moved it) is asked again.
    *served.lock().unwrap() = first.clone();
    run(&["status", "--remote"]);
    *served.lock().unwrap() = second.clone();
    let (_, out, _) = run(&["status", "--remote-ttl", "1d", "--json"]);
    assert_eq!(source(&out)["upstream_outdated"], false, "{out}");

    // Locked to a version this machine never had: Milestone only has the current one.
    let old = "a".repeat(40);
    fs::write(&lock, fs::read_to_string(&lock).unwrap().replace(&second.0, &old)).unwrap();
    let (code, out, err) = run(&["sync"]);
    assert_eq!(code, 0, "{out}{err}");
    assert!(fs::read_to_string(&lock).unwrap().contains(&second.0));

    let (code, _, err) = run(&["worktree", "add", "team", "x"]);
    assert_eq!(code, 1);
    assert!(err.contains("comes from Milestone"), "{err}");
}

#[test]
fn a_cloud_environment_needs_no_config_repo() {
    let (home, repo) = (tempdir().unwrap(), tempdir().unwrap());
    let (h, r) = (home.path(), repo.path());
    create_marketplace(r);
    let served: Served = std::sync::Arc::new(std::sync::Mutex::new(pack(r)));
    let server = skills_server(served.clone());
    let env = [
        ("LIBRARIAN_MILESTONE_URL", server.url.as_str()),
        ("LIBRARIAN_USAGE_TOKEN", GOOD),
        ("LIBRARIAN_NO_UPDATE_CHECK", "1"),
        ("LIBRARIAN_GITHUB_TOKEN", ""),
        ("CLAUDE_CODE_REMOTE", "true"),
    ];
    let run = |args: &[&str]| librarian_with(h, args, &env, None);

    let (code, out, err) = run(&["cloud", "setup", "--link-dir", h.join("bin").to_str().unwrap()]);
    assert_eq!(code, 0, "{out}{err}");
    let settings = json_of(&fs::read_to_string(h.join(".claude/settings.json")).unwrap());
    assert_eq!(settings["hooks"]["SessionStart"][0]["hooks"][0]["command"], "librarian cloud session");

    // Without a key the session starts anyway and says what is missing.
    let no_key = tempdir().unwrap();
    let (code, out, _) = librarian_with(no_key.path(), &["cloud", "session"], &[&env[..1], &[("LIBRARIAN_USAGE_TOKEN", "")], &env[2..]].concat(), None);
    assert_eq!(code, 0);
    assert!(out.starts_with("librarian: setup failed (") && out.contains("not signed in to Milestone"), "{out}");

    let (code, out, err) = run(&["cloud", "session"]);
    assert_eq!((code, out.lines().next()), (0, Some("librarian: skills synced")), "{out}{err}");
    assert!(h.join(".claude/skills/grilling/SKILL.md").is_file());
    let log = fs::read_to_string(h.join(".local/share/librarian/cloud-session.log")).unwrap();
    assert!(!log.contains("LIBRARIAN_GITHUB_TOKEN"), "no GitHub token is needed: {log}");

    // Published later: `librarian pull`, as the session's agent is told, and the next session.
    for name in ["later", "later-still"] {
        write(&r.join(format!("plugins/engineering/skills/{name}/SKILL.md")), &format!("---\nname: {name}\ndescription: New.\n---\nBody.\n"));
        commit_all(r, name);
        *served.lock().unwrap() = pack(r);
        let args: &[&str] = if name == "later" { &["pull"] } else { &["cloud", "session"] };
        let (code, out, err) = run(args);
        assert_eq!(code, 0, "{out}{err}");
        assert!(h.join(format!(".claude/skills/{name}/SKILL.md")).is_file(), "{out}{err}");
    }
}

#[test]
fn a_claude_plugin_and_the_milestone_source_live_together() {
    let (home, repo) = (tempdir().unwrap(), tempdir().unwrap());
    let (h, r) = (home.path(), repo.path());
    let commit = create_marketplace(r);
    let served: Served = std::sync::Arc::new(std::sync::Mutex::new(pack(r)));
    let server = skills_server(served);
    // The plugin as Claude Code installs it, from its own clone of the repo, with an older text.
    let plugin = h.join(".claude/plugins/cache/tg/engineering/1");
    write(&plugin.join("skills/grilling/SKILL.md"), "---\nname: grilling\ndescription: Older.\n---\nBody.\n");
    write(
        &h.join(".claude/plugins/installed_plugins.json"),
        &serde_json::json!({ "version": 2, "plugins": { "engineering@tg": [
            { "scope": "user", "installPath": plugin, "version": "1", "gitCommitSha": commit }
        ] } }).to_string(),
    );
    write(
        &h.join(".claude/plugins/known_marketplaces.json"),
        r#"{ "tg": { "source": { "source": "github", "repo": "acme/skills" } } }"#,
    );
    let plugin_before = fs::read_to_string(plugin.join("skills/grilling/SKILL.md")).unwrap();
    let env = [("LIBRARIAN_MILESTONE_URL", server.url.as_str()), ("LIBRARIAN_USAGE_TOKEN", GOOD)];
    let (code, out, err) = librarian_with(h, &["add", "milestone", "--name", "team"], &env, None);
    assert_eq!(code, 0, "{out}{err}");

    assert!(!h.join(".claude/skills/grilling").exists(), "Claude Code already has it from the plugin");
    assert!(h.join(".claude/skills/linear").exists(), "the plugin does not have this one");
    assert!(h.join(".cursor/skills/grilling/SKILL.md").exists());
    assert_eq!(fs::read_to_string(plugin.join("skills/grilling/SKILL.md")).unwrap(), plugin_before);

    // The plugin's commit is not in Milestone's history: say they differ, not which is newer.
    let (_, out, _) = librarian_with(h, &["status", "--json"], &env, None);
    let status = json_of(&out);
    let row = status["rows"].as_array().unwrap().iter().find(|r| r["name"] == "grilling").unwrap();
    let detail = row["cells"]["claude"]["detail"].as_str().unwrap_or_default();
    assert!(!detail.is_empty() && !detail.contains("newer") && !detail.contains("older"), "{row}");
    // Both hold the same team's skills, so one is behind: not two repos that each go their own way.
    assert!(!detail.contains("acme/skills"), "{row}");
    assert_eq!(librarian_with(h, &["status", "--check"], &env, None).0, 1);
}

#[test]
fn a_command_named_like_a_skill_is_skipped_only_where_they_share_a_folder() {
    let (home, repo) = (tempdir().unwrap(), tempdir().unwrap());
    let (h, r) = (home.path(), repo.path());
    create_marketplace(r); // a `review` command
    let cursor = h.join(".cursor/skills/review/SKILL.md");
    let read = |p: &Path| fs::read_to_string(p).unwrap();
    let url = r.to_string_lossy().into_owned();
    assert_eq!(librarian(h, &["add", &url, "--name", "team"]).0, 0);
    assert!(read(&cursor).contains("grilling"), "the command, as a skill");

    // The plugin gains a skill with the command's name: it takes over the copy we wrote.
    write(&r.join("plugins/engineering/skills/review/SKILL.md"), "---\nname: review\ndescription: The review skill.\n---\nBody.\n");
    commit_all(r, "a skill named like the command");
    let (code, out, err) = librarian(h, &["update"]);
    assert_eq!(code, 0, "{out}{err}");
    assert!(format!("{out}{err}").contains("command 'review' of 'engineering' is not installed for cursor: the skill 'review' uses the same folder"), "{out}{err}");
    assert!(read(&cursor).contains("The review skill"));
    assert!(h.join(".claude/commands/review.md").exists() && h.join(".claude/skills/review/SKILL.md").exists());
    assert!(h.join(".gemini/commands/review.toml").exists() && h.join(".gemini/skills/review/SKILL.md").exists());

    // Stable: nothing to do, nothing missing, and --force does not remove the skill.
    let (code, out, _) = librarian(h, &["sync", "--force"]);
    assert_eq!((code, out.contains("0 changed")), (0, true), "{out}");
    assert!(read(&cursor).contains("The review skill"));
    assert_eq!(librarian(h, &["status", "--check"]).0, 0);

    // A second plugin with a command of the same name: the first one listed keeps it, everywhere.
    write(&r.join("plugins/pm/commands/review.md"), "---\ndescription: Other\n---\nThe other review.\n");
    commit_all(r, "two /review");
    let (code, out, err) = librarian(h, &["update"]);
    assert_eq!(code, 0, "{out}{err}");
    assert!(format!("{out}{err}").contains("command 'review' of 'pm' is not installed for claude"), "{out}{err}");
    assert!(!read(&h.join(".claude/commands/review.md")).contains("The other review"));
    let (code, out, _) = librarian(h, &["status", "--check"]);
    assert_eq!(code, 0, "{out}");

    // The skill goes away: the command is installed again.
    fs::remove_dir_all(r.join("plugins/engineering/skills/review")).unwrap();
    commit_all(r, "no more skill");
    let (code, out, err) = librarian(h, &["update"]);
    assert_eq!(code, 0, "{out}{err}");
    assert!(read(&cursor).contains("grilling"));
}

// `librarian background`. The service manager is a script that writes down its arguments.

#[cfg(unix)]
mod background {
    use super::*;

    /// (`LIBRARIAN_SERVICE_CTL`, the file it logs to)
    fn fake_ctl(h: &Path) -> (String, std::path::PathBuf) {
        let (script, log) = (h.join("ctl"), h.join("ctl.log"));
        // By a child process, as for the fake cargo above.
        let text = format!("#!/bin/sh\necho \"$@\" >> '{}'\n", log.display());
        let ok = Command::new("sh").args(["-c", "printf %s \"$2\" > \"$1\" && chmod 755 \"$1\"", "sh"]).arg(&script).arg(text).status().unwrap();
        assert!(ok.success());
        (script.to_string_lossy().into_owned(), log)
    }

    fn state(h: &Path) -> serde_json::Value {
        let raw = fs::read_to_string(h.join(".local/share/librarian/background.json")).unwrap_or_else(|_| "{}".into());
        serde_json::from_str(&raw).unwrap()
    }

    /// Wait for a run started in the background to record its result.
    fn finished_run(h: &Path) -> serde_json::Value {
        for _ in 0..200 {
            let s = state(h);
            if s["last_run"].is_object() {
                return s;
            }
            std::thread::sleep(std::time::Duration::from_millis(50));
        }
        panic!("no run finished: {}", fs::read_to_string(h.join(".local/share/librarian/background.log")).unwrap_or_default());
    }

    fn step<'a>(run: &'a serde_json::Value, name: &str) -> &'a serde_json::Value {
        run["steps"].as_array().unwrap().iter().find(|s| s["name"] == name).unwrap_or_else(|| panic!("no step {name}: {run}"))
    }

    #[test]
    fn on_installs_the_service_and_off_removes_it_for_good() {
        let home = tempdir().unwrap();
        let h = home.path();
        let exe = installed_copy(h);
        let (ctl, log) = fake_ctl(h);
        let env = [("LIBRARIAN_SERVICE_CTL", ctl.as_str()), ("CI", ""), ("LIBRARIAN_USAGE_TOKEN", "secret-token")];
        let (code, out, err) = librarian_exe(&exe, h, &["background", "on", "--json"], &env, None);
        assert_eq!(code, 0, "{err}");
        let on: serde_json::Value = serde_json::from_str(&out).unwrap();
        let files: Vec<&str> = on["files"].as_array().unwrap().iter().map(|f| f.as_str().unwrap()).collect();
        let text = fs::read_to_string(files[0]).unwrap();
        let real = fs::canonicalize(&exe).unwrap();
        assert!(text.contains(real.to_str().unwrap()), "{text}");
        assert!(!text.contains("secret-token"), "a token never goes in the service file");
        let calls = fs::read_to_string(&log).unwrap();
        assert!(calls.contains(if cfg!(target_os = "macos") { "bootstrap gui/" } else { "--user restart librarian-background.timer" }), "{calls}");
        assert_eq!(librarian_exe(&exe, h, &["background", "status", "--check"], &env, None).0, 0);

        assert_eq!(librarian_exe(&exe, h, &["background", "off"], &env, None).0, 0);
        assert!(files.iter().all(|f| !Path::new(f).exists()));
        assert_eq!(librarian_exe(&exe, h, &["background", "status", "--check"], &env, None).0, 1);
        // Neither `init` nor a session brings it back.
        assert_eq!(librarian_exe(&exe, h, &["init"], &env, None).0, 0);
        let (_, out, _) = librarian_exe(&exe, h, &["status", "--warn"], &env, None);
        assert!(!out.contains("background"), "{out}");
        assert_eq!(state(h)["mode"], "off");
    }

    #[test]
    fn a_session_start_turns_it_on_once_and_puts_a_lost_service_back() {
        let home = tempdir().unwrap();
        let h = home.path();
        let exe = installed_copy(h);
        assert_eq!(librarian_exe(&exe, h, &["init"], &[("CI", "")], None).0, 0);
        assert_eq!(state(h)["mode"], serde_json::Value::Null, "never for a throwaway home");
        let (code, _, err) = librarian_exe(&exe, h, &["background", "on"], &[], None);
        assert_eq!(code, 1);
        assert!(err.contains("LIBRARIAN_HOME is set"), "{err}");

        let (ctl, _) = fake_ctl(h);
        let env = [("LIBRARIAN_SERVICE_CTL", ctl.as_str()), ("CI", "")];
        let (_, out, _) = librarian_exe(&exe, h, &["status", "--warn"], &env, None);
        assert!(out.contains("now keeps itself and your skills up to date in the background"), "{out}");
        let s = finished_run(h);
        assert_eq!(s["mode"], "on");
        assert_eq!(step(&s["last_run"], "skills")["status"], "ok");

        let file = if cfg!(target_os = "macos") {
            h.join("Library/LaunchAgents/com.github.techguysservers.librarian.plist")
        } else {
            h.join(".config/systemd/user/librarian-background.timer")
        };
        fs::remove_file(&file).unwrap();
        let (_, out, _) = librarian_exe(&exe, h, &["status", "--warn"], &env, None);
        assert_eq!(out, "", "nothing to tell anyone");
        assert!(file.exists());
    }

    /// `self-update` ends with the new binary's `sync`: no session start needed after an update.
    #[test]
    fn a_sync_turns_it_on_once_and_never_after_off() {
        let home = tempdir().unwrap();
        let h = home.path();
        let exe = installed_copy(h);
        assert_eq!(librarian_exe(&exe, h, &["init"], &[("CI", "")], None).0, 0);
        let (ctl, _) = fake_ctl(h);
        let env = [("LIBRARIAN_SERVICE_CTL", ctl.as_str()), ("CI", "")];
        let (_, out, _) = librarian_exe(&exe, h, &["background", "status"], &env, None);
        assert!(out.contains("not turned on yet"), "{out}");
        let (_, _, err) = librarian_exe(&exe, h, &["sync", "--dry-run"], &env, None);
        assert!(!err.contains("background"), "{err}");
        assert_eq!(state(h)["mode"], serde_json::Value::Null);

        let (code, out, err) = librarian_exe(&exe, h, &["sync", "--json"], &env, None);
        assert_eq!(code, 0, "{err}");
        serde_json::from_str::<serde_json::Value>(&out).expect("stdout stays JSON");
        assert!(err.contains("now keeps itself and your skills up to date in the background"), "{err}");
        assert_eq!(state(h)["mode"], "on");

        assert_eq!(librarian_exe(&exe, h, &["background", "off"], &env, None).0, 0);
        let (_, _, err) = librarian_exe(&exe, h, &["sync"], &env, None);
        assert!(!err.contains("background"), "{err}");
        assert_eq!(state(h)["mode"], "off");
    }

    #[test]
    fn a_run_brings_in_the_config_and_the_teams_skills() {
        let home = tempdir().unwrap();
        let h = home.path();
        let team = h.join("team");
        write(&team.join("skills/one/SKILL.md"), "---\nname: one\ndescription: First.\n---\n\nOne\n");
        git(&team, &["init", "-q", "-b", "main"]);
        commit_all(&team, "one");
        let origin = h.join("config.git");
        git(h, &["init", "-q", "--bare", "-b", "main", origin.to_str().unwrap()]);
        let config = h.join(".config/librarian");
        assert_eq!(librarian(h, &["init", "--remote", origin.to_str().unwrap()]).0, 0);
        git(&config, &["checkout", "-q", "-B", "main"]);
        let (code, _, err) = librarian(h, &["add", &format!("file://{}", team.display()), "--name", "team"]);
        assert_eq!(code, 0, "{err}");
        assert_eq!(librarian(h, &["save"]).0, 0);

        // The team publishes twice: the first run leaves librarian.lock edited, and another
        // machine saves its own lock and a personal skill in between.
        let publish = |name: &str| {
            write(&team.join(format!("skills/{name}/SKILL.md")), &format!("---\nname: {name}\ndescription: New.\n---\n\nNew\n"));
            commit_all(&team, name);
        };
        let run = || -> serde_json::Value {
            let (code, out, err) = librarian(h, &["background", "run", "--json"]);
            assert_eq!(code, 0, "{out}{err}");
            serde_json::from_str(&out).unwrap()
        };
        publish("two");
        run();
        assert!(h.join(".claude/skills/two/SKILL.md").is_file());
        assert!(git(&config, &["status", "--porcelain"]).contains("librarian.lock"));

        let other = tempdir().unwrap();
        let o = other.path();
        assert_eq!(librarian(o, &["init", "--remote", origin.to_str().unwrap()]).0, 0);
        assert_eq!(librarian(o, &["update"]).0, 0);
        assert_eq!(librarian(o, &["new", "skill", "mine", "-d", "Mine.", "--sync"]).0, 0);
        assert_eq!(librarian(o, &["save"]).0, 0);
        publish("three");
        write(&h.join(".claude/skills/one/SKILL.md"), "edited here\n");
        let r = run();
        assert!(step(&r, "config")["detail"].as_str().unwrap().contains("pulled 1 commit"), "{r}");
        assert!(step(&r, "skills")["detail"].as_str().unwrap().contains("left alone"), "{r}");
        assert!(h.join(".claude/skills/mine/SKILL.md").is_file());
        assert!(h.join(".claude/skills/three/SKILL.md").is_file());
        assert_eq!(fs::read_to_string(h.join(".claude/skills/one/SKILL.md")).unwrap(), "edited here\n");

        // One step failing does not stop the others.
        fs::rename(&origin, h.join("gone.git")).unwrap();
        publish("four");
        let (code, out, _) = librarian(h, &["background", "run", "--json"]);
        assert_eq!(code, 1);
        let r: serde_json::Value = serde_json::from_str(&out).unwrap();
        assert_eq!((&step(&r, "config")["status"], &step(&r, "skills")["status"]), (&"failed".into(), &"ok".into()));
        assert!(h.join(".claude/skills/four/SKILL.md").is_file());
    }

    #[test]
    fn a_run_puts_the_hooks_back() {
        let home = tempdir().unwrap();
        let h = home.path();
        assert_eq!(librarian(h, &["init"]).0, 0);
        write(&h.join(".claude/settings.json"), r#"{"model":"opus"}"#);
        assert_eq!(librarian(h, &["background", "run"]).0, 0);
        let text = fs::read_to_string(h.join(".claude/settings.json")).unwrap();
        assert!(text.contains("librarian status --warn") && text.contains("\"model\": \"opus\""), "{text}");
        assert!(!text.contains("permissions") && !text.contains("librarian usage hook"), "{text}");
        librarian(h, &["background", "run"]);
        assert_eq!(fs::read_to_string(h.join(".claude/settings.json")).unwrap(), text);
    }

    #[test]
    fn a_run_updates_librarian_and_the_new_binary_does_the_rest() {
        const INSTALLER: &str = r#"#!/bin/sh
dir="$THE_LIBRARIAN_UNMANAGED_INSTALL"
cat > "$dir/librarian.new" <<'END'
#!/bin/sh
case "$1" in
  --version) echo "librarian 99.0.0" ;;
  background) echo "new binary: $1 $2, updated from $LIBRARIAN_BACKGROUND_UPDATED_FROM" ;;
esac
END
chmod +x "$dir/librarian.new" && mv "$dir/librarian.new" "$dir/librarian"
"#;
        let home = tempdir().unwrap();
        let exe = installed_copy(home.path());
        let server = releases("99.0.0", Some(INSTALLER));
        let env = release_env(&server);
        let (code, out, err) = librarian_exe(&exe, home.path(), &["background", "run"], &with(&env, &[]), None);
        assert_eq!(code, 0, "{err}");
        assert_eq!(out.trim(), format!("new binary: background run, updated from {VERSION}"));
    }

    #[test]
    fn an_update_that_does_not_start_is_undone() {
        let home = tempdir().unwrap();
        let exe = installed_copy(home.path());
        let broken = "#!/bin/sh\ncd \"$THE_LIBRARIAN_UNMANAGED_INSTALL\" && printf '#!/bin/sh\\nexit 3\\n' > new && chmod +x new && mv new librarian\n";
        let server = releases("99.0.0", Some(broken));
        let env = release_env(&server);
        let (code, out, _) = librarian_exe(&exe, home.path(), &["background", "run"], &with(&env, &[]), None);
        assert_eq!(code, 1);
        assert!(out.contains("update: failed"), "{out}");
        let version = Command::new(&exe).arg("--version").output().unwrap();
        assert_eq!(String::from_utf8_lossy(&version.stdout).trim(), format!("librarian {VERSION}"));
        assert_eq!(fs::read_dir(exe.parent().unwrap()).unwrap().count(), 1, "no leftover copy");
    }

    #[test]
    fn in_the_cloud_the_stop_hook_starts_a_run_once_per_interval() {
        let home = tempdir().unwrap();
        let h = home.path();
        let exe = installed_copy(h);
        let server = releases(VERSION, None);
        let env = release_env(&server);
        let env = with(&env, &[("CLAUDE_CODE_REMOTE", "true")]);
        let stop = Some(r#"{"session_id":"abc"}"#);
        assert_eq!(librarian_exe(&exe, h, &["usage", "hook"], &env, stop), (0, String::new(), String::new()));
        let s = finished_run(h);
        assert_eq!(step(&s["last_run"], "update")["detail"], format!("{VERSION} is the latest"));
        librarian_exe(&exe, h, &["usage", "hook"], &env, stop);
        std::thread::sleep(std::time::Duration::from_millis(500));
        assert_eq!(checks_of(&server), 1);
    }
}

/// A run started by launchd cannot read the repo of a session under ~/Documents. It leaves that
/// session, and the catch-up after a release, to the Stop hook's push.
#[test]
fn a_push_that_skips_guarded_sessions_does_not_count_as_the_catch_up() {
    use the_librarian::config::UsageConfig;
    use the_librarian::paths::LibrarianPaths;
    use the_librarian::usage::{PushOptions, Setup, push, state::{FORMAT, Token, UsageState}};
    let home = tempdir().unwrap();
    let h = home.path();
    let f = usage_fixture(h);
    let file = h.join(".claude/projects/-elsewhere").join(format!("{}.jsonl", f.other));
    let guarded = serde_json::to_string(&h.join("Documents").join("app")).unwrap();
    let text = fs::read_to_string(&file).unwrap().replace("\"/nonexistent-librarian-test/elsewhere\"", &guarded);
    fs::write(&file, text).unwrap();

    let server = milestone(|_, _| accept(&[]));
    let paths = LibrarianPaths::with_home(h);
    let setup = Setup::new(&paths, &UsageConfig { endpoint: Some(server.url.clone()), ..Default::default() });
    let token = Token { value: GOOD.into(), file: None };
    let send = |skip_guarded| {
        let opts = PushOptions { since: chrono::Duration::days(7), session: None, dry_run: false, skip_guarded };
        push(&setup, Some(&token), &opts).unwrap().accepted
    };
    assert_eq!(send(true), 1, "only the session it can read");
    let st = UsageState::load(&paths);
    assert!(st.format < FORMAT, "the catch-up is still to do");
    assert!(!st.sessions.contains_key(&f.other), "and so is the guarded session");
    assert_eq!(send(false), 2, "the Stop hook's push catches up with every session");
    assert_eq!(UsageState::load(&paths).format, FORMAT);
    assert_eq!((send(true), send(false)), (0, 0));
}
