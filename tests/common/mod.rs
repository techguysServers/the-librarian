#![allow(dead_code)]
use std::fs;
use std::path::Path;
use std::process::Command;

pub fn git(dir: &Path, args: &[&str]) -> String {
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

pub fn write(path: &Path, content: &str) {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent).unwrap();
    }
    fs::write(path, content).unwrap();
}

pub fn commit_all(dir: &Path, msg: &str) -> String {
    git(dir, &["add", "-A"]);
    git(dir, &["commit", "-q", "-m", msg]);
    git(dir, &["rev-parse", "HEAD"])
}

/// A marketplace repo with an `engineering` plugin whose skills reference each other through the
/// plugin namespace, a CI template that must stay namespaced, an empty `pm` plugin, and a command.
pub fn create_marketplace(dir: &Path) -> String {
    git(dir, &["init", "-q", "-b", "main"]);
    write(
        &dir.join(".claude-plugin/marketplace.json"),
        r#"{"name":"tg","plugins":[
            {"name":"engineering","source":"./plugins/engineering"},
            {"name":"pm","source":"./plugins/pm"}]}"#,
    );
    let eng = dir.join("plugins/engineering");
    write(
        &eng.join("skills/grilling/SKILL.md"),
        "---\nname: grilling\ndescription: Grill the plan.\nmetadata:\n  version: 1.0.0\n---\nAfter grilling, run /engineering:review and load engineering:linear.\n",
    );
    write(
        &eng.join("skills/grilling/templates/ci.yml"),
        "prompt: /engineering:review\n",
    );
    write(
        &eng.join("skills/linear/SKILL.md"),
        "---\nname: linear\ndescription: Keep Linear in sync.\n---\nUse engineering:coding-standards.\n",
    );
    write(
        &eng.join("commands/review.md"),
        "---\ndescription: Review\n---\nLoad engineering:grilling.\n",
    );
    write(&dir.join("plugins/pm/skills/.gitkeep"), "");
    commit_all(dir, "initial")
}
