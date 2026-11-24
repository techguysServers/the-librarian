//! The real binary, end to end, in a throwaway $HOME.
mod common;

use std::fs;
use std::path::Path;
use std::process::Command;
use tempfile::tempdir;

use common::write;

fn librarian(home: &Path, args: &[&str]) -> (i32, String, String) {
    let out = Command::new(env!("CARGO_BIN_EXE_librarian"))
        .args(args)
        .env("HOME", home)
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
fn view_renders_only_the_requested_item() {
    let home = tempdir().unwrap();
    let h = home.path();
    assert_eq!(librarian(h, &["init"]).0, 0);
    assert_eq!(librarian(h, &["new", "skill", "deploy-notes", "-d", "Write deploy notes."]).0, 0);
    let skill_dir = h.join(".config/librarian/personal/skills/deploy-notes");
    write(
        &skill_dir.join("SKILL.md"),
        "---\nname: deploy-notes\ndescription: Write deploy notes.\n---\n# Deploy notes\n\nRead [the format](references/format.md).\n\n| a | b |\n|---|---|\n| 1 | 2 |\n",
    );
    write(&skill_dir.join("references/format.md"), "# Format\n\nBack to [the skill](../SKILL.md).\n");
    assert_eq!(librarian(h, &["new", "skill", "other", "-d", "Other."]).0, 0);
    assert_eq!(librarian(h, &["sync"]).0, 0);

    // A local source has no web page, so it is rendered: that skill and its own files only.
    let (code, out, err) = librarian(h, &["view", "deploy-notes", "--print"]);
    assert_eq!(code, 0, "{err}");
    let page = std::path::PathBuf::from(out.trim());
    let view_dir = page.parent().unwrap().to_path_buf();
    let html = fs::read_to_string(&page).unwrap();
    assert!(html.contains("<h1>deploy-notes</h1>"));
    assert!(html.contains("<table>"), "markdown tables are rendered");
    assert!(html.contains("href=\"references/format.html\""), "{html}");
    let reference = fs::read_to_string(view_dir.join("references/format.html")).unwrap();
    assert!(reference.contains("href=\"../index.html\""), "{reference}");
    let pages = walkdir::WalkDir::new(&view_dir).into_iter().flatten().filter(|e| e.path().extension().is_some_and(|x| x == "html")).count();
    assert_eq!(pages, 2, "SKILL.md and its one reference file, nothing else");

    // The next item replaces it: the folder never accumulates pages.
    let (_, out, _) = librarian(h, &["view", "other", "--print"]);
    assert_eq!(std::path::PathBuf::from(out.trim()).parent().unwrap(), view_dir);
    assert!(!view_dir.join("references").exists());

    let (code, _, err) = librarian(h, &["view", "nope", "--print"]);
    assert_eq!(code, 1);
    assert!(err.contains("'nope' is not a skill"), "{err}");
}
