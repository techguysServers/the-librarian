use colored::Colorize;
use comfy_table::{Cell, Color, ContentArrangement, Table, presets::UTF8_FULL_CONDENSED};

use crate::config::ArtifactKind;
use crate::hash::short_hash;
use crate::status::{CellState, StatusReport, TargetCell};
use crate::sync::{SyncActionKind, SyncReport};

pub fn print_status(report: &StatusReport) {
    if !report.sources.is_empty() {
        println!("{}", "Sources".bold());
        let mut src_table = Table::new();
        src_table
            .load_preset(UTF8_FULL_CONDENSED)
            .set_content_arrangement(ContentArrangement::Dynamic);
        src_table.set_header(vec!["Source", "Locked", "Upstream", "Repo"]);

        for s in &report.sources {
            let locked = s
                .locked_commit
                .as_deref()
                .map(short_hash)
                .unwrap_or("unlocked");
            let upstream = if let Some(err) = &s.remote_error {
                Cell::new(format!("err: {err}")).fg(Color::Red)
            } else if let Some(remote) = &s.remote_commit {
                if s.upstream_outdated {
                    Cell::new(format!("{} (update available)", short_hash(remote)))
                        .fg(Color::Yellow)
                } else {
                    Cell::new(format!("{} (latest)", short_hash(remote))).fg(Color::Green)
                }
            } else {
                Cell::new("-").fg(Color::DarkGrey)
            };

            src_table.add_row(vec![
                Cell::new(&s.name),
                Cell::new(locked),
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
            let display_name = match row.kind {
                ArtifactKind::Command => format!("/{}", row.name),
                ArtifactKind::Skill => row.name.clone(),
            };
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

    let mut changed = 0usize;
    let mut warnings = 0usize;

    for a in &report.actions {
        let item_name = match a.kind {
            ArtifactKind::Command => format!("/{}", a.name),
            ArtifactKind::Skill => a.name.clone(),
        };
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
}
