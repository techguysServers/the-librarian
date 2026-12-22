use colored::Colorize;
use std::collections::BTreeMap;
use comfy_table::{Cell, Color, ContentArrangement, Table, presets::UTF8_FULL_CONDENSED};

use crate::changes::{ChangeKind, SourceChanges};
use crate::config::{ArtifactKind, LOCAL_COMMIT};
use crate::hash::short_hash;
use crate::status::{CellState, StatusReport, TargetCell};
use crate::sync::{SyncActionKind, SyncReport};
use crate::worktree::{WorktreeCreated, WorktreeRecord, WorktreeRemoved};

pub fn print_status(report: &StatusReport) {
    if !report.sources.is_empty() {
        println!("{}", "Sources".bold());
        let mut src_table = Table::new();
        src_table
            .load_preset(UTF8_FULL_CONDENSED)
            .set_content_arrangement(ContentArrangement::Dynamic);
        src_table.set_header(vec!["Source", "Locked", "Items", "Upstream", "Origin"]);

        for s in &report.sources {
            let locked = match s.locked_commit.as_deref() {
                Some(LOCAL_COMMIT) => "local",
                Some(c) => short_hash(c),
                None => "unlocked",
            };
            let items = if s.locked_commit.is_some() && s.artifact_count == 0 {
                Cell::new("0 (empty)").fg(Color::Yellow)
            } else {
                Cell::new(s.artifact_count)
            };
            let upstream = if let Some(err) = &s.remote_error {
                Cell::new(format!("err: {err}")).fg(Color::Red)
            } else if let Some(remote) = &s.remote_commit {
                if s.upstream_outdated {
                    Cell::new(format!("{} (update available)", short_hash(remote)))
                        .fg(Color::Yellow)
                } else {
                    Cell::new(format!("{} (latest)", short_hash(remote))).fg(Color::Green)
                }
            } else if s.local {
                Cell::new("n/a (local)").fg(Color::DarkGrey)
            } else {
                Cell::new("-").fg(Color::DarkGrey)
            };

            src_table.add_row(vec![
                Cell::new(&s.name),
                Cell::new(locked),
                items,
                upstream,
                Cell::new(&s.repo),
            ]);
        }
        println!("{src_table}\n");
    }

    if report.rows.is_empty() {
        println!("No managed skills or commands found. Run `librarian add <repo>` to add a source.");
    } else {
        println!("{}", "Skills & Commands".bold());
        let mut table = Table::new();
        table
            .load_preset(UTF8_FULL_CONDENSED)
            .set_content_arrangement(ContentArrangement::Dynamic);

        let mut header = vec![
            "Name".to_string(),
            "Kind".to_string(),
            "Source".to_string(),
            "Version".to_string(),
        ];
        for t in &report.targets {
            header.push(t.as_str().to_string());
        }
        table.set_header(header);

        for row in &report.rows {
            let display_name = display_name(row.kind, &row.name);
            let source_label = match &row.plugin {
                Some(p) => format!("{}:{p}", row.source),
                None => row.source.clone(),
            };
            let version_label = match (&row.version, &row.commit) {
                (Some(v), Some(c)) => format!("{v} ({c})"),
                (Some(v), None) => v.clone(),
                (None, Some(c)) => c.clone(),
                (None, None) => "-".to_string(),
            };

            let mut cells = vec![
                Cell::new(display_name),
                Cell::new(row.kind.as_str()),
                Cell::new(source_label),
                Cell::new(version_label),
            ];
            for t in &report.targets {
                let cell = row
                    .cells
                    .get(t)
                    .map(format_cell)
                    .unwrap_or_else(|| Cell::new("-").fg(Color::DarkGrey));
                cells.push(cell);
            }
            table.add_row(cells);
        }
        println!("{table}");
    }

    if !report.unmanaged.is_empty() {
        println!();
        let parts: Vec<String> = report
            .unmanaged
            .iter()
            .map(|u| {
                let mut counts = Vec::new();
                if !u.skills.is_empty() {
                    counts.push(format!("{} skills", u.skills.len()));
                }
                if !u.commands.is_empty() {
                    counts.push(format!("{} commands", u.commands.len()));
                }
                if !u.rules.is_empty() {
                    counts.push(format!("{} rules", u.rules.len()));
                }
                format!("{}: {}", u.target, counts.join(", "))
            })
            .collect();
        println!(
            "{} {} (pass {} to list)",
            "Unmanaged on disk:".dimmed(),
            parts.join(" | ").dimmed(),
            "--all".bold()
        );
    }
}

fn format_cell(cell: &TargetCell) -> Cell {
    match cell.state {
        CellState::Synced => Cell::new("ok").fg(Color::Green),
        CellState::Outdated => {
            let label = match &cell.detail {
                Some(d) => format!("outdated ({d})"),
                None => "outdated".to_string(),
            };
            Cell::new(label).fg(Color::Yellow)
        }
        CellState::Drifted => Cell::new("drifted").fg(Color::Magenta),
        CellState::Missing => Cell::new("missing").fg(Color::Red),
        CellState::Unmanaged => Cell::new("unmanaged").fg(Color::Cyan),
        CellState::Conflict => Cell::new("conflict").fg(Color::Red),
        CellState::Manual => Cell::new("manual").fg(Color::DarkCyan),
        CellState::Duplicate => Cell::new("dup!").fg(Color::Red),
        CellState::Plugin => Cell::new("plugin").fg(Color::Blue),
        CellState::PluginDiff => {
            let label = match &cell.detail {
                Some(d) => format!("plugin! ({d})"),
                None => "plugin!".to_string(),
            };
            Cell::new(label).fg(Color::Yellow)
        }
        CellState::NotTargeted => Cell::new("-").fg(Color::DarkGrey),
    }
}

pub fn print_sync_report(report: &SyncReport) {
    let prefix = if report.dry_run { "[dry-run] " } else { "" };

    for w in &report.warnings {
        eprintln!("{} {}", "warn:".yellow().bold(), w);
    }
    print_changes(&report.changes);

    let mut changed = 0usize;
    let mut warnings = 0usize;

    for a in &report.actions {
        let item_name = display_name(a.kind, &a.name);
        let suffix = a
            .detail
            .as_deref()
            .map(|d| format!(" ({d})"))
            .unwrap_or_default();

        match a.action {
            SyncActionKind::UpToDate => {}
            SyncActionKind::Installed => {
                changed += 1;
                println!(
                    "{}{} {} {} -> {}{}",
                    prefix,
                    "install".green().bold(),
                    a.kind,
                    item_name,
                    a.target,
                    suffix
                );
            }
            SyncActionKind::Updated => {
                changed += 1;
                println!(
                    "{}{} {} {} -> {}{}",
                    prefix,
                    "update".cyan().bold(),
                    a.kind,
                    item_name,
                    a.target,
                    suffix
                );
            }
            SyncActionKind::Adopted => {
                changed += 1;
                println!(
                    "{}{} {} {} -> {}{}",
                    prefix,
                    "adopt".blue().bold(),
                    a.kind,
                    item_name,
                    a.target,
                    suffix
                );
            }
            SyncActionKind::Pruned => {
                changed += 1;
                println!(
                    "{}{} {} {} <- {}{}",
                    prefix,
                    "prune".yellow().bold(),
                    a.kind,
                    item_name,
                    a.target,
                    suffix
                );
            }
            SyncActionKind::SkippedDrifted
            | SyncActionKind::SkippedUnmanaged
            | SyncActionKind::SkippedPruneDrifted => {
                warnings += 1;
                println!(
                    "{}{} {} {} @ {}{}",
                    prefix,
                    "skip".red().bold(),
                    a.kind,
                    item_name,
                    a.target,
                    suffix
                );
            }
        }
    }

    let up_to_date = report.count(SyncActionKind::UpToDate);
    println!(
        "{}Done: {} changed, {} up-to-date, {} skipped.",
        prefix, changed, up_to_date, warnings
    );
    if let Some(nudge) = &report.claude_settings {
        eprintln!("{} {}", "warn:".yellow().bold(), nudge.message);
    }
}

pub fn display_name(kind: ArtifactKind, name: &str) -> String {
    match kind {
        ArtifactKind::Command => format!("/{name}"),
        ArtifactKind::Skill | ArtifactKind::Rule => name.to_string(),
    }
}

/// Changelog of an update or diff: what was added, removed or changed, and the commits why.
pub fn print_changes(changes: &[SourceChanges]) {
    for src in changes {
        let range = match &src.from {
            Some(from) if from != &src.to => format!("{} -> {}", short_hash(from), short_hash(&src.to)),
            Some(_) => "content changed".to_string(),
            None if src.to == LOCAL_COMMIT => "new local source".to_string(),
            None => format!("new at {}", short_hash(&src.to)),
        };
        println!("{} {} ({range})", "Changes in".bold(), src.source.bold());
        if src.items.is_empty() {
            println!("  {}", "no skill, command or rule changed".dimmed());
        }
        for item in &src.items {
            let (tag, color) = match item.change {
                ChangeKind::Added => ("+ added  ", Color::Green),
                ChangeKind::Removed => ("- removed", Color::Red),
                ChangeKind::Changed => ("~ changed", Color::Yellow),
            };
            let version = match (&item.from_version, &item.to_version) {
                (Some(a), Some(b)) if a != b => format!(" {a} -> {b}"),
                (None, Some(b)) => format!(" {b}"),
                _ => String::new(),
            };
            let label = format!("{tag} {} {}{version}", item.kind, display_name(item.kind, &item.name));
            let colored = match color {
                Color::Green => label.green(),
                Color::Red => label.red(),
                _ => label.yellow(),
            };
            println!("  {colored}");
            for c in item.commits.iter().take(5) {
                println!("      {}", c.dimmed());
            }
            if item.commits.len() > 5 {
                println!("      {}", format!("... {} more", item.commits.len() - 5).dimmed());
            }
            if let Some(patch) = &item.patch {
                for line in patch.lines() {
                    let line = if line.starts_with('+') && !line.starts_with("+++") {
                        line.green().to_string()
                    } else if line.starts_with('-') && !line.starts_with("---") {
                        line.red().to_string()
                    } else {
                        line.dimmed().to_string()
                    };
                    println!("      {line}");
                }
            }
        }
        println!();
    }
}

fn fmt_num(n: usize) -> String {
    let s = n.to_string();
    let mut out = String::new();
    for (i, c) in s.chars().enumerate() {
        if i > 0 && (s.len() - i).is_multiple_of(3) {
            out.push(',');
        }
        out.push(c);
    }
    out
}

fn short_date(d: Option<chrono::DateTime<chrono::Utc>>) -> String {
    d.map(|d| d.format("%Y-%m-%d").to_string()).unwrap_or_else(|| "-".into())
}

pub fn print_doctor(report: &crate::doctor::DoctorReport) {
    use crate::doctor::Severity;
    if report.findings.is_empty() {
        println!("{} {} skills checked, nothing to report.", "ok".green().bold(), report.skills_checked);
        return;
    }
    let mut last = None;
    for f in &report.findings {
        if last != Some(f.severity) {
            let title = match f.severity {
                Severity::Error => "Errors".red().bold(),
                Severity::Warn => "Warnings".yellow().bold(),
                Severity::Info => "Notes".blue().bold(),
            };
            println!("\n{title}");
            last = Some(f.severity);
        }
        let target = f.target.map(|t| format!(" @{t}")).unwrap_or_default();
        println!("  {} {}{}: {}", format!("[{}]", f.code).dimmed(), f.subject.bold(), target, f.message);
        if let Some(h) = &f.hint {
            println!("      {} {}", "->".dimmed(), h.dimmed());
        }
    }
    println!(
        "\n{} error(s), {} warning(s), {} note(s); {} skills checked.",
        report.count(Severity::Error),
        report.count(Severity::Warn),
        report.count(Severity::Info),
        report.skills_checked
    );
}

pub fn print_explain(e: &crate::explain::Explanation) {
    let version = match (&e.version, &e.commit) {
        (Some(v), Some(c)) => format!("{v} @ {c}"),
        (Some(v), None) => v.clone(),
        (None, Some(c)) => c.clone(),
        (None, None) => "unversioned".into(),
    };
    let origin = match &e.plugin {
        Some(p) => format!("{}:{p}", e.source),
        None => e.source.clone(),
    };
    println!("{} {}  ({origin}, {version})", e.kind, display_name(e.kind, &e.name).bold());
    if let Some(d) = &e.description {
        println!("  {}", d.dimmed());
    }
    let row = |label: &str, value: String| println!("  {:<14} {}", label.bold(), value);
    if let Some(url) = &e.web_url {
        row("Web", url.clone());
    }
    if let Some(p) = &e.source_path {
        row("Source", p.display().to_string());
    }
    if let Some(s) = &e.size {
        row(
            "Size",
            format!(
                "SKILL.md {} lines / {} words; {} files, {:.1} KB",
                fmt_num(s.lines), fmt_num(s.words), s.files, s.kb
            ),
        );
        row("Listing cost", format!("{} chars (~{} tokens) in every session of every CLI that loads it", s.listing_chars, s.est_tokens));
    }
    if !e.installs.is_empty() {
        println!("  {}", "Installed".bold());
        for i in &e.installs {
            let cell = TargetCell { state: i.state, detail: i.detail.clone() };
            let path = i.path.as_ref().map(|p| p.display().to_string()).unwrap_or_default();
            println!("    {:<8} {:<26} {}", i.target.as_str(), format_cell(&cell).content(), path.dimmed());
        }
    }
    if !e.references.is_empty() {
        row("References", e.references.join(", "));
    }
    if !e.unknown_references.is_empty() {
        row("Unresolved", format!("{} (not installed by any source; see `librarian doctor`)", e.unknown_references.join(", ")).red().to_string());
    }
    if !e.referenced_by.is_empty() {
        row("Referenced by", e.referenced_by.join(", "));
    }
    let usage = if e.usage.is_empty() {
        "not used".to_string()
    } else {
        e.usage
            .iter()
            .map(|(t, u)| format!("{t} {}x (last {})", u.count, short_date(u.last)))
            .collect::<Vec<_>>()
            .join(", ")
    };
    row(&format!("Used ({}d)", e.usage_days), usage);
}

pub fn print_logged(l: &crate::papercut::Logged) {
    let p = &l.papercut;
    let what = if l.created {
        "Papercut logged".to_string()
    } else if l.came_back {
        format!("It came back after being closed: open again, seen {} times", p.count)
    } else {
        format!("Already on file, now seen {} times", p.count)
    };
    println!("{} {what}: {} ({})", "ok".green().bold(), p.title, p.id);
    println!("   {}", p.file.display());
}

/// `closed`: how many closed papercuts were left out.
pub fn print_papercuts(found: &crate::papercut::Papercuts, closed: usize) {
    if found.items.is_empty() {
        println!("No open papercuts.");
    } else {
        let mut t = Table::new();
        t.load_preset(UTF8_FULL_CONDENSED).set_content_arrangement(ContentArrangement::Dynamic);
        t.set_header(vec!["Id", "Title", "Seen", "Last seen", "State", "Owner"]);
        for p in &found.items {
            let state = match p.outcome {
                Some(o) => o.as_str().to_string(),
                None if p.reopened > 0 => format!("{} (came back)", p.status),
                None => p.status.clone(),
            };
            t.add_row(vec![
                Cell::new(&p.id),
                Cell::new(&p.title),
                Cell::new(p.count),
                Cell::new(short_date(p.last_seen)),
                Cell::new(state),
                Cell::new(p.owner.as_deref().unwrap_or("-")),
            ]);
        }
        println!("{t}");
    }
    if closed > 0 {
        println!("{}", format!("{closed} closed (--all shows them)").dimmed());
    }
    for file in &found.skipped {
        println!("{} {} has no frontmatter with a title, skipped", "note:".cyan(), file.display());
    }
}

pub fn print_stats(r: &crate::stats::StatsReport) {
    println!("{}", "Context: what each CLI loads before you type (skill names + descriptions)".bold());
    let mut t = Table::new();
    t.load_preset(UTF8_FULL_CONDENSED).set_content_arrangement(ContentArrangement::Dynamic);
    t.set_header(vec!["CLI", "Skills", "Listing chars", "~Tokens", "Folders read"]);
    for tool in &r.tools {
        let roots: Vec<String> = tool.roots.iter().map(|(l, n, _)| format!("{l} ({n})")).collect();
        let mut skills = Cell::new(tool.skills);
        if !tool.duplicates.is_empty() {
            skills = if tool.first_wins {
                Cell::new(format!("{} (+{} shadowed)", tool.skills, tool.duplicates.len()))
            } else {
                Cell::new(format!("{} ({} twice)", tool.skills, tool.duplicates.len())).fg(Color::Yellow)
            };
        }
        t.add_row(vec![
            Cell::new(tool.tool.as_str()),
            skills,
            Cell::new(fmt_num(tool.listing_chars)),
            Cell::new(fmt_num(tool.est_tokens)),
            Cell::new(roots.join(", ")),
        ]);
    }
    println!("{t}");

    println!(
        "\n{} {}",
        format!("Usage, last {} days", r.days).bold(),
        format!(
            "(Claude Code: {} sessions, Codex: {} sessions; Cursor and Gemini keep no usable local logs)",
            r.claude_sessions, r.codex_sessions
        )
        .dimmed()
    );
    let used: Vec<&crate::stats::SkillStat> = r.skills.iter().filter(|s| s.total_uses > 0).collect();
    if used.is_empty() {
        println!("  No skill use found in the window.");
    } else {
        let mut t = Table::new();
        t.load_preset(UTF8_FULL_CONDENSED).set_content_arrangement(ContentArrangement::Dynamic);
        t.set_header(vec!["Skill", "Claude", "Codex", "Last used", "Listing chars", "SKILL.md lines", "Source"]);
        for s in used {
            let n = |tool: crate::config::Target| s.uses.get(&tool).map_or(0, |u| u.count);
            let last = s.uses.values().filter_map(|u| u.last).max();
            let lines = if s.skill_md_lines > crate::doctor::RECOMMENDED_MAX_LINES {
                Cell::new(fmt_num(s.skill_md_lines)).fg(Color::Yellow)
            } else {
                Cell::new(fmt_num(s.skill_md_lines))
            };
            t.add_row(vec![
                Cell::new(&s.name),
                Cell::new(n(crate::config::Target::Claude)),
                Cell::new(n(crate::config::Target::Codex)),
                Cell::new(short_date(last)),
                Cell::new(fmt_num(s.listing_chars)),
                lines,
                Cell::new(&s.source),
            ]);
        }
        println!("{t}");
    }

    let unused: Vec<&crate::stats::SkillStat> = r.skills.iter().filter(|s| s.total_uses == 0).collect();
    if !unused.is_empty() {
        let chars: usize = unused.iter().map(|s| s.listing_chars).sum();
        println!(
            "\n{} {}",
            format!("Never used in {} days: {} skills", r.days, unused.len()).bold(),
            format!(
                "({} listing chars, ~{} tokens, in each CLI that loads them)",
                fmt_num(chars),
                fmt_num(crate::inventory::estimate_tokens(chars))
            )
            .dimmed()
        );
        let mut by_source: BTreeMap<&str, Vec<String>> = BTreeMap::new();
        for s in &unused {
            by_source.entry(s.source.as_str()).or_default().push(s.name.clone());
        }
        for (source, names) in by_source {
            println!("  {}: {}", source.bold(), names.join(", "));
        }
    }

    let (removed, outside): (Vec<_>, Vec<_>) = r.used_but_missing.iter().partition(|m| m.removed_upstream);
    if !removed.is_empty() {
        println!("\n{}", "Used, but removed or renamed upstream (no CLI has them any more)".bold());
        for m in removed {
            println!(
                "  {} {}x, last {}  {}",
                m.name.yellow(),
                m.uses.count,
                short_date(m.uses.last),
                format!("(as {})", m.invoked_as.join(", ")).dimmed()
            );
        }
        println!("  {}", "`librarian diff` / `update` show the commit that removed each one.".dimmed());
    }
    if !outside.is_empty() {
        let list: Vec<String> = outside.iter().map(|m| format!("{} {}x", m.invoked_as.join("/"), m.uses.count)).collect();
        println!(
            "\n{} {}",
            "Also used, from outside the Librarian (built-in or claude.ai skills):".dimmed(),
            list.join(", ").dimmed()
        );
    }

    if !r.commands.is_empty() {
        let used: Vec<String> = r.commands.iter().filter(|c| c.uses > 0).map(|c| format!("/{} {}x", c.name, c.uses)).collect();
        let unused: Vec<String> = r.commands.iter().filter(|c| c.uses == 0).map(|c| format!("/{}", c.name)).collect();
        println!("\n{}", "Slash commands (Claude Code)".bold());
        if !used.is_empty() {
            println!("  used: {}", used.join(", "));
        }
        if !unused.is_empty() {
            println!("  {}", format!("unused: {}", unused.join(", ")).dimmed());
        }
    }

    let mut largest: Vec<&crate::stats::SkillStat> = r.skills.iter().collect();
    largest.sort_by_key(|s| std::cmp::Reverse(s.skill_md_lines));
    let big: Vec<String> = largest
        .iter()
        .take_while(|s| s.skill_md_lines > crate::doctor::RECOMMENDED_MAX_LINES)
        .map(|s| format!("{} ({} lines)", s.name, fmt_num(s.skill_md_lines)))
        .collect();
    if !big.is_empty() {
        println!(
            "\n{} {}",
            "SKILL.md over 500 lines:".bold(),
            big.join(", ")
        );
    }
    println!(
        "\n{}",
        "Tokens are estimates (about 4 characters per token). The listing is paid in every session; a SKILL.md body only when the skill loads.\nClaude Code also lists built-in and claude.ai skills that are not on disk; `/context` in Claude Code shows its full listing.".dimmed()
    );
}

pub fn print_claude_settings(report: &crate::claude_settings::Report) {
    let file = report.settings_file.display();
    let print = |entries: &[crate::claude_settings::Entry]| {
        let width = entries.iter().map(|e| e.key.len()).max().unwrap_or(0);
        for e in entries {
            println!("  {:width$}  {}", e.key.dimmed(), e.value);
        }
    };
    if !report.added.is_empty() {
        let title = match (report.applied, report.created) {
            (true, true) => format!("Created {file} with:"),
            (true, false) => format!("Added to {file}:"),
            (false, _) => format!("Would add to {file}:"),
        };
        println!("{}", title.bold());
        print(&report.added);
    }
    if !report.present.is_empty() {
        if !report.added.is_empty() {
            println!();
        }
        println!("{}", "Already present:".bold());
        print(&report.present);
    }
    println!("\n{}", report.usage_hook.line());
    if let Some(bak) = &report.backup {
        println!("\nBackup of the previous file: {}", bak.display());
    }
    if !report.changed {
        println!("\n{} {file} already has everything; nothing to do.", "ok".green().bold());
    } else if !report.applied {
        println!("\nNothing written. `librarian claude-settings --apply` adds these (only adds; backs the file up first).");
    } else {
        println!("\nRestart Claude Code (or open /hooks) to pick up the changes.");
    }
}

/// Printed after an error that `is_permission_error` recognizes.
pub const PERMISSION_HINT: &str = "if this runs inside Claude Code's sandbox, run `librarian claude-settings --apply` in a terminal; otherwise check the permissions of the path above";

/// Whether the OS refused access somewhere in the error chain (EPERM, EACCES), either as an I/O
/// error or in git's stderr. Claude Code's Bash sandbox produces exactly these when librarian
/// writes outside the folders it allows.
pub fn is_permission_error(err: &anyhow::Error) -> bool {
    err.chain().any(|cause| {
        cause
            .downcast_ref::<std::io::Error>()
            .is_some_and(|io| io.kind() == std::io::ErrorKind::PermissionDenied)
            || mentions_permission_denied(&cause.to_string())
    })
}

fn mentions_permission_denied(text: &str) -> bool {
    const DENIED: &str = "Permission denied";
    text.contains("Operation not permitted")
        || text.match_indices(DENIED).any(|(i, _)| {
            // ssh's "Permission denied (publickey)." is a failed login, not a file.
            let rest = &text[i + DENIED.len()..];
            !rest.starts_with(" (") || rest.starts_with(" (os error")
        })
}

pub fn print_worktree_created(w: &WorktreeCreated) {
    println!(
        "{} worktree for {} on {} (from {})",
        "created".green().bold(),
        w.source.bold(),
        w.branch.cyan(),
        w.base.dimmed()
    );
    println!("  path: {}", w.path.display());
    if let (Some(kind), Some(name), Some(item_path)) = (w.item_kind, &w.item_name, &w.item_path) {
        println!("  item: {} {} -> {}", kind, display_name(kind, name), item_path.display());
    }
    println!(
        "  {}",
        format!("Remove when done: librarian worktree remove {}", w.branch).dimmed()
    );
}

pub fn print_worktree_list(records: &[WorktreeRecord]) {
    if records.is_empty() {
        println!("No active source worktrees.");
        return;
    }
    let mut table = Table::new();
    table
        .load_preset(UTF8_FULL_CONDENSED)
        .set_content_arrangement(ContentArrangement::Dynamic);
    table.set_header(vec!["Source", "Branch", "Head", "Path"]);
    for r in records {
        let branch = match (&r.branch, r.prunable) {
            (Some(b), true) => Cell::new(format!("{b} (prunable)")).fg(Color::Yellow),
            (Some(b), false) => Cell::new(b).fg(Color::Cyan),
            (None, true) => Cell::new("detached (prunable)").fg(Color::Yellow),
            (None, false) => Cell::new("detached").fg(Color::DarkGrey),
        };
        let head = r
            .head
            .as_deref()
            .map(short_hash)
            .unwrap_or("-");
        table.add_row(vec![
            Cell::new(&r.source),
            branch,
            Cell::new(head),
            Cell::new(r.path.display().to_string()),
        ]);
    }
    println!("{table}");
}

pub fn print_worktree_removed(w: &WorktreeRemoved) {
    let branch = w
        .branch
        .as_deref()
        .map(|b| format!(" ({b})"))
        .unwrap_or_default();
    println!(
        "{} worktree for {}{}: {}",
        "removed".yellow().bold(),
        w.source.bold(),
        branch,
        w.path.display()
    );
}

/// `1234567` -> `1,234,567`.
pub fn thousands(n: u64) -> String {
    let digits = n.to_string();
    let mut out = String::new();
    for (i, c) in digits.chars().enumerate() {
        if i > 0 && (digits.len() - i).is_multiple_of(3) {
            out.push(',');
        }
        out.push(c);
    }
    out
}

pub fn print_usage_push(report: &crate::usage::PushReport) {
    if report.sessions_read == 0 && report.errors.is_empty() {
        println!("{} nothing changed since the last push.", "ok".green().bold());
        return;
    }
    let mut parts = vec![format!("{} sent", report.sent), format!("{} accepted", report.accepted)];
    if report.unchanged > 0 {
        parts.push(format!("{} unchanged", report.unchanged));
    }
    if report.excluded > 0 {
        parts.push(format!("{} excluded", report.excluded));
    }
    if report.failed > 0 {
        parts.push(format!("{} failed", report.failed));
    }
    println!("Sessions: {} ({}).", parts.join(", "), report.endpoint);
    if !report.unmatched_repos.is_empty() {
        println!(
            "{} no Milestone project lists {}; add it to the project's GitHub repos in Milestone",
            "warn:".yellow().bold(),
            report.unmatched_repos.join(", ")
        );
    }
    for e in &report.errors {
        println!("{} {e}", "error:".red().bold());
    }
}

pub fn print_usage_checks(checks: &[crate::doctor::UsageCheck]) {
    use crate::doctor::CheckStatus;
    let width = checks.iter().map(|c| c.code.len()).max().unwrap_or(0);
    for c in checks {
        let status = match c.status {
            CheckStatus::Ok => "ok  ".green().bold(),
            CheckStatus::Warn => "warn".yellow().bold(),
            CheckStatus::Fail => "FAIL".red().bold(),
            CheckStatus::Skip => "skip".dimmed(),
        };
        println!("{status} {:width$}  {}", c.code, c.message);
        if let Some(h) = &c.hint {
            println!("     {:width$}  {} {}", "", "->".dimmed(), h.dimmed());
        }
    }
}

/// `1h23`, `45m`: a duration to the minute.
fn hours_minutes(seconds: u64) -> String {
    let minutes = (seconds + 30) / 60;
    if minutes < 60 { format!("{minutes}m") } else { format!("{}h{:02}", minutes / 60, minutes % 60) }
}

pub fn print_usage_show(report: &crate::usage::ShowReport) {
    use crate::usage::ShowBy;
    if report.rows.is_empty() {
        println!("No Claude Code usage since {}.", report.since.with_timezone(&chrono::Local).format("%Y-%m-%d %H:%M"));
        return;
    }
    let first = match report.by {
        ShowBy::Day => "Day",
        ShowBy::Repo => "Repo",
        ShowBy::Env => "Environment",
        ShowBy::Model => "Model",
        ShowBy::Session => "Session",
    };
    let with_turns = report.by != ShowBy::Model;
    let mut table = Table::new();
    table.load_preset(UTF8_FULL_CONDENSED).set_content_arrangement(ContentArrangement::Dynamic);
    let mut header = vec![first, "Sessions", "Requests", "Input", "Output", "Cache write", "Cache read", "Total"];
    if with_turns {
        header.push("Turns");
        header.push("Active");
    }
    table.set_header(header);
    let row = |r: &crate::usage::ShowRow| {
        let mut cells = vec![
            Cell::new(&r.key),
            Cell::new(r.sessions),
            Cell::new(thousands(r.requests)),
            Cell::new(thousands(r.tokens.input)),
            Cell::new(thousands(r.tokens.output)),
            Cell::new(thousands(r.tokens.cache_write_5m + r.tokens.cache_write_1h)),
            Cell::new(thousands(r.tokens.cache_read)),
            Cell::new(thousands(r.total)),
        ];
        if with_turns {
            cells.push(Cell::new(r.turns.unwrap_or(0)));
            cells.push(Cell::new(hours_minutes(r.active_seconds.unwrap_or(0))));
        }
        cells
    };
    for r in &report.rows {
        table.add_row(row(r));
    }
    table.add_row(row(&report.total));
    println!("{table}");
    let mut note = format!(
        "Since {} (local time). Local transcripts only; nothing was sent.",
        report.since.with_timezone(&chrono::Local).format("%Y-%m-%d %H:%M")
    );
    if report.excluded_sessions > 0 {
        note.push_str(&format!(" {} session(s) left out by [usage] exclude.", report.excluded_sessions));
    }
    println!("{}", note.dimmed());
}

/// One line for a background run: `2 change(s)`, with what was left alone.
pub fn sync_summary(report: &SyncReport) -> String {
    let changed = [SyncActionKind::Installed, SyncActionKind::Updated, SyncActionKind::Pruned].iter().map(|k| report.count(k.clone())).sum::<usize>();
    let mut line = if changed == 0 { "up to date".to_string() } else { format!("{changed} change(s)") };
    if report.skipped() > 0 {
        line.push_str(&format!(", {} edited or unmanaged copy(ies) left alone (`librarian doctor`)", report.skipped()));
    }
    line
}

pub fn print_background_run(run: &crate::background::Run) {
    use crate::background::StepStatus;
    println!("{} librarian {}", run.at.format("%Y-%m-%dT%H:%M:%SZ"), run.version);
    for s in &run.steps {
        let status = match s.status {
            StepStatus::Ok => "ok".green(),
            StepStatus::Skipped => "skipped".dimmed(),
            StepStatus::Failed => "failed".red(),
        };
        println!("  {}: {status}, {}", s.name, s.detail);
    }
}

pub fn print_background(state: &crate::background::State, installed: bool, trouble: Option<&str>, log: &std::path::Path) {
    if !state.is_on() {
        println!(
            "Background: {}",
            if crate::usage::state::is_remote() {
                "no service in Claude Code cloud; its hooks keep librarian current"
            } else if state.mode.is_none() {
                "not turned on yet (the next `librarian sync` or Claude Code session does, or `librarian background on` now)"
            } else {
                "off (`librarian background on` turns it on)"
            }
        );
        return;
    }
    if let Some(service) = state.service {
        println!("Background: {}, started by {}", "on".green().bold(), service.describe());
    }
    if !installed {
        println!("{} the service is missing or starts another librarian: run `librarian background on`", "warn:".yellow().bold());
    }
    if let Some(t) = trouble {
        println!("{} {t}", "warn:".yellow().bold());
    }
    if let Some(u) = &state.last_update {
        println!("Last update: {} -> {}, {}", u.from, u.to, u.at.format("%Y-%m-%d %H:%M UTC"));
    }
    match &state.last_run {
        Some(run) => {
            print!("Last run: ");
            print_background_run(run);
        }
        None => println!("No run has finished yet."),
    }
    println!("Log: {}", log.display());
}

#[cfg(test)]
mod tests {
    use super::*;
    use anyhow::{Context, anyhow};

    #[test]
    fn recognizes_permission_errors_but_not_ssh_logins() {
        let io = std::io::Error::from(std::io::ErrorKind::PermissionDenied);
        let wrapped = Err::<(), _>(io).context("Failed to create /x").unwrap_err();
        assert!(is_permission_error(&wrapped));

        for git in [
            "`git fetch` failed in /d: error: cannot open '.git/FETCH_HEAD': Permission denied",
            "`git checkout` failed in /d: fatal: Unable to create '/d/.git/index.lock': Operation not permitted",
        ] {
            assert!(is_permission_error(&anyhow!(git).context("Failed to update source 's'")), "{git}");
        }

        assert!(!is_permission_error(&anyhow!(
            "`git clone` failed: git@github.com: Permission denied (publickey).\nfatal: Could not read from remote repository."
        )));
        let other = std::io::Error::from(std::io::ErrorKind::NotFound);
        assert!(!is_permission_error(&anyhow::Error::from(other).context("Failed to read /x")));
    }
}
