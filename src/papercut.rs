//! `librarian papercut`: corrections as markdown files in `~/papercuts/`, one per problem.
//!
//! The point is how one ends. A correction that stays in a chat is made again next week, so a
//! papercut is only closed by saying what it became, best first:
//! * `check`: a test, lint rule or CI step that fails when the problem comes back. Needs a link.
//! * `rule`: a line in a repo's instructions or a skill, for a fact no check can hold. Needs the
//!   reason it could not be a check.
//! * `drop`: neither is worth it. Needs the reason.
//!
//! Files are plain markdown that people and agents edit too, so changes rewrite only the
//! frontmatter keys they touch, and keys this module does not know are kept.

use anyhow::{Context, Result, bail};
use chrono::{DateTime, NaiveDate, SecondsFormat, Utc};
use clap::ValueEnum;
use serde::{Deserialize, Serialize};
use serde_yaml::Value;
use std::collections::BTreeMap;
use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};

use crate::frontmatter::split_frontmatter;
use crate::git::redact_credentials;
use crate::paths::LibrarianPaths;

const MAX_SLUG: usize = 60;
const SEEN_HEADING: &str = "## Seen again";

/// What a closed papercut became.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize, ValueEnum)]
#[serde(rename_all = "lowercase")]
pub enum Outcome {
    /// A test, lint rule or CI step now fails when the problem comes back
    Check,
    /// A fact no check can hold, written in a repo's instructions or a skill
    Rule,
    /// Not worth a check or a rule
    Drop,
}

impl Outcome {
    pub fn as_str(self) -> &'static str {
        match self {
            Outcome::Check => "check",
            Outcome::Rule => "rule",
            Outcome::Drop => "drop",
        }
    }
}

#[derive(Debug, Clone, Serialize)]
pub struct Papercut {
    /// The file name without its date and extension.
    pub id: String,
    pub title: String,
    pub file: PathBuf,
    /// As written in the file: `open`, `filed`, `pr-open`, `fixed` or `wontfix`.
    pub status: String,
    pub open: bool,
    pub count: u32,
    /// Times it was seen again after being closed.
    pub reopened: u32,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub kind: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub target: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub owner: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub issue: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub first_seen: Option<DateTime<Utc>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub last_seen: Option<DateTime<Utc>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub outcome: Option<Outcome>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub closed: Option<DateTime<Utc>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub link: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub why: Option<String>,
}

#[derive(Debug, Clone, Default, Serialize)]
pub struct Papercuts {
    pub items: Vec<Papercut>,
    /// Markdown files in the folder that could not be read as papercuts.
    pub skipped: Vec<PathBuf>,
}

/// What `add` writes. Empty sections are left out of the file.
#[derive(Debug, Clone, Default)]
pub struct NewPapercut {
    pub title: String,
    pub kind: Option<String>,
    pub target: Option<String>,
    pub owner: Option<String>,
    pub repo: Option<String>,
    pub tried: Option<String>,
    pub expected: Option<String>,
    pub happened: Option<String>,
    pub workaround: Option<String>,
    pub suggested_fix: Option<String>,
}

/// The result of `add` and `seen`.
#[derive(Debug, Clone, Serialize)]
pub struct Logged {
    /// False when the problem was already on file and this counted one more sighting.
    pub created: bool,
    /// True when it had been closed and this sighting opened it again.
    pub came_back: bool,
    pub papercut: Papercut,
}

/// Lowercase words of `title` joined by hyphens, cut at a word.
pub fn slug(title: &str) -> String {
    let mut out = String::new();
    for word in title.split(|c: char| !c.is_alphanumeric()).filter(|w| !w.is_empty()) {
        let word = word.to_lowercase();
        if out.is_empty() {
            out.extend(word.chars().take(MAX_SLUG));
        } else if out.chars().count() + 1 + word.chars().count() <= MAX_SLUG {
            out.push('-');
            out.push_str(&word);
        } else {
            break;
        }
    }
    out
}

/// `2026-12-02-some-problem` -> `some-problem`.
fn id_of(stem: &str) -> &str {
    match (stem.get(..10), stem.get(10..11), stem.get(11..)) {
        (Some(date), Some("-"), Some(rest)) if !rest.is_empty() && NaiveDate::parse_from_str(date, "%Y-%m-%d").is_ok() => rest,
        _ => stem,
    }
}

fn now_string(now: DateTime<Utc>) -> String {
    now.to_rfc3339_opts(SecondsFormat::Secs, true)
}

/// A full timestamp, or a date (midnight UTC).
fn parse_time(raw: &str) -> Option<DateTime<Utc>> {
    if let Ok(t) = DateTime::parse_from_rfc3339(raw) {
        return Some(t.with_timezone(&Utc));
    }
    let day = NaiveDate::parse_from_str(raw, "%Y-%m-%d").ok()?;
    Some(day.and_hms_opt(0, 0, 0)?.and_utc())
}

/// Frontmatter as flat strings. Hand-written files are not always valid YAML (an unquoted colon
/// in a title), so fall back to reading `key: value` lines.
fn fields(yaml: &str) -> BTreeMap<String, String> {
    let mut out = BTreeMap::new();
    if let Ok(Value::Mapping(map)) = serde_yaml::from_str::<Value>(yaml) {
        for (k, v) in map {
            let text = match v {
                Value::String(s) => s.trim().to_string(),
                Value::Number(n) => n.to_string(),
                Value::Bool(b) => b.to_string(),
                _ => continue,
            };
            if let Value::String(k) = k
                && !text.is_empty()
            {
                out.insert(k, text);
            }
        }
        return out;
    }
    for line in yaml.lines().filter(|l| !l.starts_with([' ', '\t', '#'])) {
        if let Some((k, v)) = line.split_once(':') {
            let v = v.trim().trim_matches(['"', '\'']);
            if !v.is_empty() {
                out.insert(k.trim().to_string(), v.to_string());
            }
        }
    }
    out
}

fn parse(file: &Path, raw: &str) -> Option<Papercut> {
    let (yaml, _) = split_frontmatter(raw)?;
    let mut f = fields(yaml);
    let title = f.remove("title")?;
    let id = id_of(file.file_stem()?.to_str()?).to_string();
    let status = f.remove("status").unwrap_or_else(|| "open".into()).to_lowercase();
    let time = |key: &str| f.get(key).and_then(|v| parse_time(v));
    let first_seen = time("timestamp").or_else(|| time("date"));
    let last_seen = time("last_seen").or(first_seen);
    let closed = time("closed");
    let number = |key: &str| f.get(key).and_then(|v| v.parse::<u32>().ok());
    let count = number("count").unwrap_or(1).max(1);
    let reopened = number("reopened").unwrap_or(0);
    let outcome = f.get("outcome").and_then(|v| Outcome::from_str(v, true).ok());
    Some(Papercut {
        id,
        title,
        file: file.to_path_buf(),
        open: !matches!(status.as_str(), "fixed" | "wontfix"),
        status,
        count,
        reopened,
        first_seen,
        last_seen,
        outcome,
        closed,
        kind: f.remove("kind"),
        target: f.remove("target"),
        owner: f.remove("owner"),
        issue: f.remove("issue"),
        link: f.remove("link"),
        why: f.remove("why"),
    })
}

/// Every papercut: open ones first, then most often seen, then most recent.
pub fn load(paths: &LibrarianPaths) -> Result<Papercuts> {
    let dir = paths.papercuts_dir();
    let mut out = Papercuts::default();
    let entries = match fs::read_dir(&dir) {
        Ok(entries) => entries,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(out),
        Err(e) => return Err(e).with_context(|| format!("Could not read {}", dir.display())),
    };
    for entry in entries {
        let file = entry.with_context(|| format!("Could not read {}", dir.display()))?.path();
        if file.extension().is_none_or(|x| x != "md") || !file.is_file() {
            continue;
        }
        match fs::read_to_string(&file).ok().and_then(|raw| parse(&file, &raw)) {
            Some(p) => out.items.push(p),
            None => out.skipped.push(file),
        }
    }
    out.skipped.sort();
    out.items.sort_by(|a, b| {
        (b.open, b.count, b.last_seen).cmp(&(a.open, a.count, a.last_seen)).then_with(|| a.id.cmp(&b.id))
    });
    Ok(out)
}

/// The papercut called `id`: its id, or its file name with or without `.md`.
fn find(all: &Papercuts, id: &str) -> Result<Papercut> {
    let wanted = id.trim();
    let wanted = wanted.strip_suffix(".md").unwrap_or(wanted);
    let by_file = |p: &&Papercut| p.file.file_stem().is_some_and(|s| s == wanted);
    if let Some(p) = all.items.iter().find(by_file) {
        return Ok(p.clone());
    }
    let matches: Vec<&Papercut> = all.items.iter().filter(|p| p.id == wanted).collect();
    match matches.as_slice() {
        [one] => Ok((*one).clone()),
        [] => bail!("no papercut '{id}'; `librarian papercut list --all` shows them"),
        many => {
            let names: Vec<String> = many
                .iter()
                .filter_map(|p| p.file.file_stem().map(|s| s.to_string_lossy().into_owned()))
                .collect();
            bail!("'{id}' matches several papercuts, use the full file name: {}", names.join(", "))
        }
    }
}

/// Text that goes into a file: no credentials in URLs, and `~` for the home folder.
pub(crate) fn clean(paths: &LibrarianPaths, text: &str) -> String {
    let text = redact_credentials(text.trim());
    let home = paths.home_dir.to_string_lossy();
    // Only whole path components: `/home/me` must not eat the start of `/home/meg`.
    let home = home.trim_end_matches(['/', '\\']);
    if home.is_empty() {
        return text;
    }
    let mut out = String::with_capacity(text.len());
    let mut rest = text.as_str();
    while let Some(i) = rest.find(home) {
        let after = &rest[i + home.len()..];
        let whole = !after.starts_with(|c: char| c.is_alphanumeric() || matches!(c, '-' | '_' | '.'));
        out.push_str(&rest[..i]);
        out.push_str(if whole { "~" } else { home });
        rest = after;
    }
    out.push_str(rest);
    out
}

/// One line, as a YAML value (a JSON string is one). Plain words stay unquoted.
fn yaml_value(text: &str) -> String {
    let line = text.split_whitespace().collect::<Vec<_>>().join(" ");
    let plain = line.starts_with(|c: char| c.is_alphanumeric())
        && line.chars().all(|c| c.is_alphanumeric() || " -_./@():".contains(c))
        && !line.contains(": ")
        && !line.ends_with(':')
        && matches!(serde_yaml::from_str::<Value>(&line), Ok(Value::String(_)));
    if plain { line } else { serde_json::Value::String(line).to_string() }
}

/// `raw` with these frontmatter keys set (`Some`) or removed (`None`). Every other line, and the
/// file's line endings, stay as they are.
fn set_fields(raw: &str, changes: &[(&str, Option<String>)]) -> Option<String> {
    let (yaml, _) = split_frontmatter(raw)?;
    let start = yaml.as_ptr() as usize - raw.as_ptr() as usize;
    let eol = if raw[..start].ends_with("\r\n") { "\r\n" } else { "\n" };
    let mut lines: Vec<String> = yaml.lines().map(str::to_string).collect();
    for (key, value) in changes {
        let is_key = |l: &String| l.strip_prefix(key).is_some_and(|r| r.trim_start().starts_with(':'));
        let at = lines.iter().position(is_key);
        if let Some(i) = at {
            // The key's own line, and any indented lines its value continues on.
            let more = lines[i + 1..].iter().take_while(|l| l.starts_with([' ', '\t'])).count();
            lines.drain(i..=i + more);
        }
        if let Some(v) = value {
            lines.insert(at.unwrap_or(lines.len()), format!("{key}: {v}"));
        }
    }
    let mut out = raw[..start].to_string();
    for l in lines {
        out.push_str(&l);
        out.push_str(eol);
    }
    out.push_str(&raw[start + yaml.len()..]);
    Some(out)
}

fn read(file: &Path) -> Result<String> {
    fs::read_to_string(file).with_context(|| format!("Could not read {}", file.display()))
}

/// Replace `file` in one step, so a crash never leaves half a papercut.
fn write(file: &Path, text: &str) -> Result<Papercut> {
    let tmp = file.with_extension(format!("tmp{}", std::process::id()));
    fs::write(&tmp, text)
        .and_then(|()| fs::rename(&tmp, file))
        .inspect_err(|_| {
            let _ = fs::remove_file(&tmp);
        })
        .with_context(|| format!("Failed to write {}", file.display()))?;
    parse(file, text).with_context(|| format!("{} is no longer a valid papercut", file.display()))
}

fn sight(paths: &LibrarianPaths, p: &Papercut, note: Option<&str>, now: DateTime<Utc>) -> Result<Logged> {
    let raw = read(&p.file)?;
    let mut changes = vec![
        ("count", Some((p.count + 1).to_string())),
        ("last_seen", Some(now_string(now))),
    ];
    let mut line = format!("- {}", now_string(now));
    if !p.open {
        let was = p.outcome.map_or(p.status.as_str(), |o| o.as_str());
        line.push_str(&format!(" came back after being closed ({was}"));
        if let Some(link) = &p.link {
            line.push_str(&format!(", {link}"));
        }
        line.push(')');
        changes.push(("status", Some("open".into())));
        changes.push(("reopened", Some((p.reopened + 1).to_string())));
        for key in ["outcome", "closed", "link", "why"] {
            changes.push((key, None));
        }
    }
    if let Some(note) = note.map(|n| clean(paths, n)).filter(|n| !n.is_empty()) {
        line.push_str(": ");
        line.push_str(&note.split_whitespace().collect::<Vec<_>>().join(" "));
    }
    let mut text = set_fields(&raw, &changes).with_context(|| format!("{} has no frontmatter", p.file.display()))?;
    let eol = if text.contains("\r\n") { "\r\n" } else { "\n" };
    text.truncate(text.trim_end().len());
    text.push_str(eol);
    // The heading is last in the template; a file where something follows it gets a new one.
    let last_heading = text.lines().rfind(|l| l.starts_with("## ")).map(str::trim_end);
    if last_heading != Some(SEEN_HEADING) {
        text.push_str(&format!("{eol}{SEEN_HEADING}{eol}"));
    }
    text.push_str(&line);
    text.push_str(eol);
    Ok(Logged { created: false, came_back: !p.open, papercut: write(&p.file, &text)? })
}

/// Log a problem. One already on file under the same id counts as one more sighting.
pub fn add(paths: &LibrarianPaths, new: &NewPapercut, now: DateTime<Utc>) -> Result<Logged> {
    let title = clean(paths, &new.title);
    let id = slug(&title);
    if id.is_empty() {
        bail!("the title needs at least one word");
    }
    let all = load(paths)?;
    // Newest first when the same id was logged on several days.
    if let Some(p) = all.items.iter().filter(|p| p.id == id).max_by_key(|p| (p.open, p.last_seen)) {
        return sight(paths, p, new.happened.as_deref(), now);
    }

    let mut text = format!("---\ntitle: {}\n", yaml_value(&title));
    text.push_str(&format!("date: {}\n", now.format("%Y-%m-%d")));
    text.push_str(&format!("timestamp: {0}\nlast_seen: {0}\n", now_string(now)));
    for (key, value) in [("kind", &new.kind), ("owner", &new.owner), ("target", &new.target), ("repo", &new.repo)] {
        if let Some(v) = value.as_deref().map(|v| clean(paths, v)).filter(|v| !v.is_empty()) {
            text.push_str(&format!("{key}: {}\n", yaml_value(&v)));
        }
    }
    text.push_str("count: 1\nstatus: open\n---\n");
    for (heading, body) in [
        ("Tried", &new.tried),
        ("Expected", &new.expected),
        ("Happened", &new.happened),
        ("Workaround", &new.workaround),
        ("Suggested fix", &new.suggested_fix),
    ] {
        if let Some(b) = body.as_deref().map(|b| clean(paths, b)).filter(|b| !b.is_empty()) {
            text.push_str(&format!("\n## {heading}\n{b}\n"));
        }
    }
    text.push_str(&format!("\n{SEEN_HEADING}\n"));

    let dir = paths.papercuts_dir();
    fs::create_dir_all(&dir).with_context(|| format!("Failed to create {}", dir.display()))?;
    let file = dir.join(format!("{}-{id}.md", now.format("%Y-%m-%d")));
    // create_new: a file here that is not a papercut (load skipped it) is never overwritten.
    fs::File::create_new(&file)
        .and_then(|mut f| f.write_all(text.as_bytes()))
        .with_context(|| format!("Failed to write {}", file.display()))?;
    let papercut = parse(&file, &text).with_context(|| format!("{} is not a valid papercut", file.display()))?;
    Ok(Logged { created: true, came_back: false, papercut })
}

/// Count one more sighting, and open it again when it had been closed.
pub fn seen(paths: &LibrarianPaths, id: &str, note: Option<&str>, now: DateTime<Utc>) -> Result<Logged> {
    let p = find(&load(paths)?, id)?;
    sight(paths, &p, note, now)
}

/// Close a papercut by saying what it became.
pub fn close(
    paths: &LibrarianPaths,
    id: &str,
    outcome: Outcome,
    link: Option<&str>,
    why: Option<&str>,
    now: DateTime<Utc>,
) -> Result<Papercut> {
    let given = |v: Option<&str>| v.map(|v| clean(paths, v)).filter(|v| !v.is_empty());
    let (link, why) = (given(link), given(why));
    match outcome {
        Outcome::Check if link.is_none() => {
            bail!("--as check needs --link: the test, lint rule or CI step (a PR, commit or file) that fails when this comes back")
        }
        Outcome::Rule if why.is_none() => {
            bail!("--as rule needs --why: the reason a test, lint rule or CI step cannot catch this")
        }
        Outcome::Drop if why.is_none() => bail!("--as drop needs --why: the reason it is not worth a check or a rule"),
        _ => {}
    }
    let p = find(&load(paths)?, id)?;
    if let (false, Some(was)) = (p.open, p.outcome) {
        bail!("'{}' is already closed as {}; `librarian papercut seen {}` opens it again", p.id, was.as_str(), p.id);
    }
    let status = if outcome == Outcome::Drop { "wontfix" } else { "fixed" };
    let text = set_fields(
        &read(&p.file)?,
        &[
            ("status", Some(status.into())),
            ("outcome", Some(outcome.as_str().into())),
            ("closed", Some(now_string(now))),
            ("link", link.as_deref().map(yaml_value)),
            ("why", why.as_deref().map(yaml_value)),
        ],
    )
    .with_context(|| format!("{} has no frontmatter", p.file.display()))?;
    write(&p.file, &text)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn at(s: &str) -> DateTime<Utc> {
        parse_time(s).unwrap()
    }

    fn new(title: &str) -> NewPapercut {
        NewPapercut { title: title.into(), happened: Some("it broke".into()), ..Default::default() }
    }

    #[test]
    fn slugs_are_short_and_cut_at_a_word() {
        assert_eq!(slug("  `sync` exits 0, on an ERROR! "), "sync-exits-0-on-an-error");
        let long = slug(&"word ".repeat(40));
        assert!(long.len() <= MAX_SLUG && long.ends_with("word"), "{long}");
        assert_eq!(slug(&"é".repeat(80)).chars().count(), MAX_SLUG);
        assert_eq!(slug("?!"), "");
    }

    #[test]
    fn ids_drop_only_a_real_date() {
        assert_eq!(id_of("2026-12-02-some-problem"), "some-problem");
        assert_eq!(id_of("2026-99-02-some-problem"), "2026-99-02-some-problem");
        assert_eq!(id_of("some-problem"), "some-problem");
        assert_eq!(id_of("ééééééé"), "ééééééé");
    }

    #[test]
    fn values_that_yaml_would_misread_are_quoted() {
        for text in ["a: b", "true", "12", "# no", "say \"hi\"", "- x", "null", "a #b", "trailing:", "C:\\x"] {
            let doc = format!("title: {}\n", yaml_value(text));
            assert_eq!(fields(&doc).get("title").map(String::as_str), Some(text), "{doc}");
        }
        assert_eq!(yaml_value("plain words"), "plain words");
        assert_eq!(yaml_value("https://github.com/o/r/pull/1"), "https://github.com/o/r/pull/1");
        assert_eq!(yaml_value("two\nlines"), "two lines");
    }

    #[test]
    fn setting_fields_keeps_everything_else() {
        let raw = "---\r\ntitle: x\r\nwhy: >\r\n  old\r\n  text\r\ncustom: [a, b] # mine\r\nstatus: open\r\n---\r\n\r\nstatus: body\r\n";
        let out = set_fields(raw, &[("why", None), ("status", Some("fixed".into())), ("link", Some("u".into()))]).unwrap();
        assert_eq!(out, "---\r\ntitle: x\r\ncustom: [a, b] # mine\r\nstatus: fixed\r\nlink: u\r\n---\r\n\r\nstatus: body\r\n");
    }

    #[test]
    fn home_and_credentials_never_reach_the_file() {
        let p = LibrarianPaths::with_home("/home/me");
        assert_eq!(clean(&p, "cat /home/me/x /home/meg/y"), "cat ~/x /home/meg/y");
        assert_eq!(clean(&p, "https://u:tok@github.com/o/r"), "https://***@github.com/o/r");
    }

    #[test]
    fn a_problem_that_comes_back_is_opened_again() {
        let home = tempfile::tempdir().unwrap();
        let p = LibrarianPaths::with_home(home.path());
        assert!(add(&p, &new("Sync eats files"), at("2026-12-01")).unwrap().created);
        let closed = close(&p, "sync-eats-files", Outcome::Check, Some("https://x.test/pr/1"), None, at("2026-12-02")).unwrap();
        assert!(!closed.open && closed.outcome == Some(Outcome::Check) && closed.closed == Some(at("2026-12-02")));
        assert!(close(&p, "sync-eats-files", Outcome::Drop, None, Some("no"), at("2026-12-02")).is_err());

        let again = add(&p, &new("Sync eats files"), at("2026-12-05")).unwrap();
        assert!(!again.created && again.came_back);
        let c = again.papercut;
        assert!(c.open && c.count == 2 && c.reopened == 1 && c.outcome.is_none() && c.link.is_none());
        let raw = fs::read_to_string(&c.file).unwrap();
        assert!(raw.ends_with("came back after being closed (check, https://x.test/pr/1): it broke\n"), "{raw}");
        assert_eq!(load(&p).unwrap().items.len(), 1);
    }

    #[test]
    fn closing_needs_its_evidence() {
        let home = tempfile::tempdir().unwrap();
        let p = LibrarianPaths::with_home(home.path());
        add(&p, &new("x"), at("2026-12-01")).unwrap();
        for (outcome, missing) in [(Outcome::Check, "--link"), (Outcome::Rule, "--why"), (Outcome::Drop, "--why")] {
            let err = close(&p, "x", outcome, None, Some(" "), at("2026-12-02")).unwrap_err();
            assert!(err.to_string().contains(missing), "{err}");
        }
        assert!(load(&p).unwrap().items[0].open);
    }

    #[test]
    fn reads_files_written_by_hand() {
        let home = tempfile::tempdir().unwrap();
        let p = LibrarianPaths::with_home(home.path());
        let dir = p.papercuts_dir();
        fs::create_dir_all(&dir).unwrap();
        // Invalid YAML (the unquoted colon), no `status`, no `count`.
        fs::write(dir.join("2026-11-30-a.md"), "---\ntitle: a: b\ndate: 2026-11-30\n---\nx\n").unwrap();
        fs::write(dir.join("2026-11-30-b.md"), "---\ntitle: b\nstatus: fixed\n---\nx\n").unwrap();
        fs::write(dir.join("README.md"), "# Mine\n").unwrap();
        let all = load(&p).unwrap();
        assert_eq!(all.items.iter().map(|i| (i.title.as_str(), i.open)).collect::<Vec<_>>(), [("a: b", true), ("b", false)]);
        assert_eq!(all.skipped, [dir.join("README.md")]);
        // Fixed before outcomes existed: it can still be given one.
        assert!(close(&p, "b", Outcome::Rule, None, Some("a matter of taste"), at("2026-12-02")).is_ok());
    }
}
