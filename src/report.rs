//! `librarian report`: a short markdown summary to post somewhere (an issue, a project update).
//! Whether corrections turn into checks, and which skills nobody used. Read-only, no network.

use anyhow::Result;
use chrono::{DateTime, Duration, Utc};
use serde::Serialize;
use std::fmt::Write;

use crate::config::{BUILTIN_SOURCE, Target};
use crate::inventory::estimate_tokens;
use crate::lock::Lockfile;
use crate::papercut::{self, Outcome, Papercut};
use crate::paths::LibrarianPaths;
use crate::stats;

/// Open papercuts listed by name.
const LISTED: usize = 10;

#[derive(Debug, Clone, Serialize)]
pub struct Report {
    pub generated_at: DateTime<Utc>,
    pub since: DateTime<Utc>,
    pub papercuts: PapercutSummary,
    pub skills: SkillSummary,
}

#[derive(Debug, Clone, Default, Serialize)]
pub struct PapercutSummary {
    pub logged: usize,
    pub became_check: usize,
    pub became_rule: usize,
    pub dropped: usize,
    /// Marked fixed or wontfix by hand, whenever that was, without saying what they became.
    pub closed_without_outcome: usize,
    /// Open now, most often seen first.
    pub open: Vec<Papercut>,
}

#[derive(Debug, Clone, Serialize)]
pub struct UnusedSkill {
    pub name: String,
    pub source: String,
    pub listing_chars: usize,
}

#[derive(Debug, Clone, Serialize)]
pub struct SkillSummary {
    pub days: u32,
    pub sessions: usize,
    /// The oldest session log still on disk in the window. Claude Code deletes old transcripts, so
    /// this can be much later than the window's start.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub logs_from: Option<DateTime<Utc>>,
    /// Skills Claude Code or Codex can load that no log shows in use. Empty without any session.
    pub unused: Vec<UnusedSkill>,
    pub unused_est_tokens: usize,
}

fn summarize(items: Vec<Papercut>, since: DateTime<Utc>) -> PapercutSummary {
    let mut out = PapercutSummary::default();
    for p in items {
        if p.first_seen.is_some_and(|t| t >= since) {
            out.logged += 1;
        }
        if p.open {
            out.open.push(p);
            continue;
        }
        let recent = p.closed.is_some_and(|t| t >= since);
        match p.outcome {
            None => out.closed_without_outcome += 1,
            Some(Outcome::Check) if recent => out.became_check += 1,
            Some(Outcome::Rule) if recent => out.became_rule += 1,
            Some(Outcome::Drop) if recent => out.dropped += 1,
            Some(_) => {}
        }
    }
    out
}

pub fn build(
    paths: &LibrarianPaths,
    lock: &Lockfile,
    since: Duration,
    unused_days: u32,
    now: DateTime<Utc>,
) -> Result<Report> {
    let since = now - since;
    let papercuts = summarize(papercut::load(paths)?.items, since);
    let stats = stats::build_stats(paths, lock, unused_days)?;
    let sessions = stats.claude_sessions + stats.codex_sessions;
    let mut unused: Vec<UnusedSkill> = Vec::new();
    if sessions > 0 {
        unused = stats
            .skills
            .into_iter()
            .filter(|s| s.total_uses == 0 && s.name != BUILTIN_SOURCE)
            // Cursor and Gemini keep no usable logs: a skill only they load would always look unused.
            .filter(|s| {
                (stats.claude_sessions > 0 && s.visible_in.contains(&Target::Claude))
                    || (stats.codex_sessions > 0 && s.visible_in.contains(&Target::Codex))
            })
            .map(|s| UnusedSkill { name: s.name, source: s.source, listing_chars: s.listing_chars })
            .collect();
        unused.sort_by(|a, b| (&a.source, &a.name).cmp(&(&b.source, &b.name)));
    }
    Ok(Report {
        generated_at: now,
        since,
        papercuts,
        skills: SkillSummary {
            days: unused_days,
            sessions,
            logs_from: stats::oldest_log(paths, unused_days),
            unused_est_tokens: estimate_tokens(unused.iter().map(|u| u.listing_chars).sum()),
            unused,
        },
    })
}

fn times(n: u32) -> String {
    if n == 1 { "seen once".into() } else { format!("seen {n} times") }
}

impl Report {
    pub fn markdown(&self) -> String {
        let mut out = String::new();
        let day = |t: DateTime<Utc>| t.format("%Y-%m-%d").to_string();
        let p = &self.papercuts;
        let _ = writeln!(out, "# Librarian report, {}\n", day(self.generated_at));

        let _ = writeln!(out, "## Corrections since {}\n", day(self.since));
        let _ = writeln!(out, "| Logged | Became a check | Became a rule | Dropped | Open now |\n|---|---|---|---|---|");
        let _ = writeln!(out, "| {} | {} | {} | {} | {} |", p.logged, p.became_check, p.became_rule, p.dropped, p.open.len());
        if p.closed_without_outcome > 0 {
            let _ = writeln!(out, "\n{} closed without saying what they became.", p.closed_without_outcome);
        }
        if !p.open.is_empty() {
            let _ = writeln!(out, "\n### Open\n");
            for c in p.open.iter().take(LISTED) {
                let _ = write!(out, "- {} (`{}`): {}", c.title, c.id, times(c.count));
                if c.reopened > 0 {
                    let _ = write!(out, ", came back after being closed");
                }
                if let Some(owner) = &c.owner {
                    let _ = write!(out, ", owner {owner}");
                }
                if let Some(issue) = &c.issue {
                    let _ = write!(out, ", {issue}");
                }
                out.push('\n');
            }
            if p.open.len() > LISTED {
                let _ = writeln!(out, "- and {} more", p.open.len() - LISTED);
            }
        }

        let s = &self.skills;
        let _ = writeln!(out, "\n## Skills unused for {} days on this machine\n", s.days);
        if s.sessions == 0 {
            let _ = writeln!(out, "No Claude Code or Codex sessions in the window, so there is nothing to tell from.");
            return out;
        }
        if s.unused.is_empty() {
            let _ = writeln!(out, "None.");
        } else {
            let _ = writeln!(out, "{} skills, about {} tokens of names and descriptions in every session.\n", s.unused.len(), s.unused_est_tokens);
            for group in s.unused.chunk_by(|a, b| a.source == b.source) {
                let names: Vec<&str> = group.iter().map(|u| u.name.as_str()).collect();
                let _ = writeln!(out, "- **{}:** {}", group[0].source, names.join(", "));
            }
        }
        let from = s.logs_from.map(|t| format!(", the oldest from {}", day(t))).unwrap_or_default();
        let _ = writeln!(
            out,
            "\nBased on {} session logs{from}. Unused here means worth asking about, not safe to remove: a command may load it, or another machine may use it.",
            s.sessions
        );
        out
    }
}
