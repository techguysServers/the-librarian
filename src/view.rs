//! `librarian view <name>`: read one skill, command or rule without raw markdown.
//!
//! An item from a GitHub/GitLab source opens on the web at the locked commit, where the host
//! renders it (or at the source's `web` template). Anything else is rendered on demand: only that
//! item (and its own reference files) into `<data dir>/view/`, which is emptied on every run.

use anyhow::{Context, Result, bail};
use pulldown_cmark::{CowStr, Event, Options, Parser, Tag, TagEnd, html};
use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;
use walkdir::WalkDir;

use crate::claude_plugins::ClaudePluginIndex;
use crate::config::{ArtifactKind, Config, SourceConfig, Target};
use crate::frontmatter::parse_markdown;
use crate::hash::should_ignore_rel;
use crate::lock::{LockedArtifact, Lockfile};
use crate::paths::LibrarianPaths;
use crate::refs::{RefContext, ref_spans};
use crate::state::MachineState;
use crate::stats::{base_name, collect_usage};
use crate::status::{CellState, build_status};

#[derive(Debug, Clone, serde::Serialize)]
pub struct ViewItem {
    pub kind: ArtifactKind,
    pub name: String,
    pub source: String,
    pub plugin: Option<String>,
    pub version: Option<String>,
    pub description: Option<String>,
    /// Skill folder, or the command/rule file.
    pub path: PathBuf,
    /// The item's page online, if it has one.
    pub web_url: Option<String>,
    pub installed_in: Vec<Target>,
    pub uses: usize,
}

impl ViewItem {
    fn display_name(&self) -> String {
        crate::output::display_name(self.kind, &self.name)
    }
}

/// Everything the CLIs load: managed items first, then Claude plugin and unmanaged copies.
pub fn collect_items(
    paths: &LibrarianPaths,
    config: &Config,
    lock: &Lockfile,
    state: &MachineState,
    days: u32,
) -> Result<Vec<ViewItem>> {
    let plugins = ClaudePluginIndex::scan(&paths.claude_installed_plugins_file());
    let status = build_status(paths, config, lock, state, false, true)?;
    let usage = collect_usage(paths, days).counts();

    let mut items = Vec::new();
    let mut seen = BTreeSet::new();
    for row in &status.rows {
        if !seen.insert((row.kind, row.name.clone())) {
            continue;
        }
        let managed = config.sources.iter().find(|s| s.name == row.source).and_then(|src| {
            let locked = lock.sources.get(&src.name)?;
            let art = locked.artifacts.iter().find(|a| a.kind == row.kind && a.name == row.name)?;
            let dir = paths.source_dir(src);
            let path = if art.rel_path == "." { dir } else { dir.join(&art.rel_path) };
            Some((path, web_url(src, &locked.commit, art)))
        });
        let (path, web) = match managed {
            Some(found) => found,
            None => match plugins.get(row.kind, &row.name) {
                Some(p) if row.source.starts_with("claude-plugin:") => (p.path.clone(), None),
                _ => match find_on_disk(paths, row.kind, &row.name) {
                    Some(p) => (p, None),
                    None => continue,
                },
            },
        };
        let main = main_file(row.kind, &path);
        let description = fs::read_to_string(&main)
            .ok()
            .and_then(|t| parse_markdown(&t).frontmatter.description);
        items.push(ViewItem {
            kind: row.kind,
            name: row.name.clone(),
            source: row.source.clone(),
            plugin: row.plugin.clone(),
            version: row.version.clone(),
            description,
            path,
            web_url: web,
            installed_in: row
                .cells
                .iter()
                .filter(|(_, c)| !matches!(c.state, CellState::Missing | CellState::NotTargeted | CellState::Manual))
                .map(|(t, _)| *t)
                .collect(),
            uses: usage
                .get(&(row.kind, row.name.clone()))
                .map(|per_tool| per_tool.values().map(|u| u.count).sum())
                .unwrap_or(0),
        });
    }
    Ok(items)
}

fn main_file(kind: ArtifactKind, path: &Path) -> PathBuf {
    match kind {
        ArtifactKind::Skill => path.join("SKILL.md"),
        _ => path.to_path_buf(),
    }
}

fn find_on_disk(paths: &LibrarianPaths, kind: ArtifactKind, name: &str) -> Option<PathBuf> {
    match kind {
        ArtifactKind::Skill => Target::ALL
            .iter()
            .flat_map(|t| paths.skill_dirs(*t))
            .map(|d| d.join(name))
            .find(|p| p.join("SKILL.md").is_file()),
        ArtifactKind::Command => [Target::Claude, Target::Cursor, Target::Codex]
            .iter()
            .filter_map(|t| {
                paths
                    .command_install_path(*t, name)
                    .filter(|p| p.is_file())
                    .or_else(|| paths.legacy_command_path(*t, name).filter(|p| p.is_file()))
            })
            .next(),
        ArtifactKind::Rule => paths
            .target_rules_dir(Target::Claude)
            .map(|d| d.join(format!("{name}.md")))
            .filter(|p| p.is_file()),
    }
}

/// Look an item up by `name`, `/command` or `plugin:name`.
pub fn find<'a>(items: &'a [ViewItem], query: &str) -> Option<&'a ViewItem> {
    let wants_command = query.trim().starts_with('/');
    let name = base_name(query);
    let mut matches: Vec<&ViewItem> = items.iter().filter(|i| i.name == name).collect();
    matches.sort_by_key(|i| (wants_command != (i.kind == ArtifactKind::Command), i.kind));
    matches.first().copied()
}

/// The item's page online: the source's `web` template, else the file on GitHub/GitLab at the
/// locked commit. None for local sources and other hosts.
pub fn web_url(src: &SourceConfig, commit: &str, art: &LockedArtifact) -> Option<String> {
    let main_rel = match art.kind {
        ArtifactKind::Skill if art.rel_path == "." => "SKILL.md".to_string(),
        ArtifactKind::Skill => format!("{}/SKILL.md", art.rel_path),
        _ => art.rel_path.clone(),
    };
    if let Some(template) = &src.web {
        let kinds = format!("{}s", art.kind.as_str());
        return Some(
            template
                .replace("{kinds}", &kinds)
                .replace("{kind}", art.kind.as_str())
                .replace("{plugin}", art.plugin.as_deref().unwrap_or(""))
                .replace("{name}", &art.name)
                .replace("{commit}", commit)
                .replace("{path}", &main_rel),
        );
    }
    if src.is_local() {
        return None;
    }
    blob_url(&src.repo, commit, &main_rel)
}

/// `https://github.com/o/r/blob/<commit>/<rel>` (or GitLab's `/-/blob/`) from any clone URL form.
pub fn blob_url(repo: &str, commit: &str, rel: &str) -> Option<String> {
    let r = repo.trim().trim_end_matches('/').trim_end_matches(".git");
    let (host, path) = if let Some(rest) = r.strip_prefix("https://").or_else(|| r.strip_prefix("http://")) {
        rest.split_once('/')?
    } else if let Some(rest) = r.strip_prefix("ssh://") {
        let rest = rest.split_once('@').map_or(rest, |(_, h)| h);
        rest.split_once('/')?
    } else {
        r.strip_prefix("git@")?.split_once(':')?
    };
    let host = host.rsplit('@').next()?.split(':').next()?;
    let rel = rel.replace(' ', "%20");
    if host == "github.com" {
        Some(format!("https://github.com/{path}/blob/{commit}/{rel}"))
    } else if host == "gitlab.com" || host.starts_with("gitlab.") {
        Some(format!("https://{host}/{path}/-/blob/{commit}/{rel}"))
    } else {
        None
    }
}

/// Short label for a web link: "GitHub", "GitLab" or "the web".
pub fn web_label(url: &str) -> &'static str {
    if url.starts_with("https://github.com/") {
        "GitHub"
    } else if url.contains("gitlab") {
        "GitLab"
    } else {
        "the web"
    }
}

/// Render one item into `out` (emptied first) and return its page. References to other items
/// link to their web pages when they have one.
pub fn render_item_page(out: &Path, item: &ViewItem, items: &[ViewItem], ctx: &RefContext, days: u32) -> Result<PathBuf> {
    if out.exists() {
        if !out.join(".librarian-view").exists() {
            bail!("{} exists and was not made by `librarian view`; not replacing it", out.display());
        }
        fs::remove_dir_all(out)?;
    }
    fs::create_dir_all(out)?;
    fs::write(out.join(".librarian-view"), "")?;

    let links: BTreeMap<(ArtifactKind, String), String> = items
        .iter()
        .filter(|i| !(i.kind == item.kind && i.name == item.name))
        .filter_map(|i| Some(((i.kind, i.name.clone()), i.web_url.clone()?)))
        .collect();
    let linker = Linker { ctx, links: &links };

    match item.kind {
        ArtifactKind::Skill => {
            for (rel, full) in skill_files(&item.path).into_iter().filter(|(r, _)| r.ends_with(".md")) {
                let page_rel = if rel == "SKILL.md" {
                    "index.html".to_string()
                } else {
                    format!("{}.html", rel.trim_end_matches(".md"))
                };
                let text = fs::read_to_string(&full)?;
                let body = markdown_to_html(&parse_markdown(&text).body, &linker, full.parent().unwrap());
                let html = if rel == "SKILL.md" {
                    format!("{}{}{}", item_header(item, days), article(&body), files_section(&skill_files(&item.path)))
                } else {
                    let back = format!("{}index.html", "../".repeat(page_rel.matches('/').count()));
                    format!(
                        "<nav class=\"crumbs\"><a href=\"{back}\">{}</a> / {}</nav>{}",
                        esc(&item.name),
                        esc(&rel),
                        article(&body)
                    )
                };
                write_page(&out.join(&page_rel), &format!("{rel} · {}", item.name), &html)?;
            }
            Ok(out.join("index.html"))
        }
        ArtifactKind::Command | ArtifactKind::Rule => {
            let text = fs::read_to_string(&item.path)?;
            let body = markdown_to_html(&parse_markdown(&text).body, &linker, item.path.parent().unwrap());
            let page = out.join("index.html");
            write_page(&page, &item.display_name(), &format!("{}{}", item_header(item, days), article(&body)))?;
            Ok(page)
        }
    }
}

struct Linker<'a> {
    ctx: &'a RefContext,
    /// Web page of every other item that has one.
    links: &'a BTreeMap<(ArtifactKind, String), String>,
}

impl Linker<'_> {
    /// Link for a referenced name; slash references prefer commands.
    fn link_for(&self, name: &str, slash: bool) -> Option<&String> {
        let order = if slash {
            [ArtifactKind::Command, ArtifactKind::Skill, ArtifactKind::Rule]
        } else {
            [ArtifactKind::Skill, ArtifactKind::Command, ArtifactKind::Rule]
        };
        order.iter().find_map(|k| self.links.get(&(*k, name.to_string())))
    }
}

/// Every file in a skill folder, relative path first, sorted.
fn skill_files(dir: &Path) -> Vec<(String, PathBuf)> {
    let mut files: Vec<(String, PathBuf)> = WalkDir::new(dir)
        .follow_links(false)
        .into_iter()
        .flatten()
        .filter(|e| e.file_type().is_file())
        .filter_map(|e| {
            let rel = e.path().strip_prefix(dir).ok()?;
            if should_ignore_rel(rel) {
                return None;
            }
            Some((rel.to_string_lossy().replace('\\', "/"), e.path().to_path_buf()))
        })
        .collect();
    files.sort();
    files
}

/// Markdown to HTML: tables and task lists, `.md` links pointing at the rendered pages, other
/// relative links at the file on disk, and references to other items linked to their web pages.
fn markdown_to_html(md: &str, linker: &Linker<'_>, src_dir: &Path) -> String {
    let opts = Options::ENABLE_TABLES
        | Options::ENABLE_STRIKETHROUGH
        | Options::ENABLE_TASKLISTS
        | Options::ENABLE_FOOTNOTES;
    let mut events: Vec<Event<'_>> = Vec::new();
    let (mut in_code_block, mut in_link) = (false, false);
    for event in Parser::new_ext(md, opts) {
        match event {
            Event::Start(Tag::CodeBlock(kind)) => {
                in_code_block = true;
                events.push(Event::Start(Tag::CodeBlock(kind)));
            }
            Event::End(TagEnd::CodeBlock) => {
                in_code_block = false;
                events.push(Event::End(TagEnd::CodeBlock));
            }
            Event::Start(Tag::Link { link_type, dest_url, title, id }) => {
                in_link = true;
                let dest = rewrite_link(&dest_url, src_dir);
                events.push(Event::Start(Tag::Link { link_type, dest_url: CowStr::from(dest), title, id }));
            }
            Event::End(TagEnd::Link) => {
                in_link = false;
                events.push(Event::End(TagEnd::Link));
            }
            Event::Text(text) if !in_code_block && !in_link => {
                let mut cursor = 0;
                for (start, end, r) in ref_spans(&text, linker.ctx) {
                    let Some(href) = linker.link_for(&r.name, r.slash) else { continue };
                    if start > cursor {
                        events.push(Event::Text(CowStr::from(text[cursor..start].to_string())));
                    }
                    events.push(Event::InlineHtml(CowStr::from(format!(
                        "<a class=\"ref\" href=\"{}\">{}</a>",
                        esc(href),
                        esc(&text[start..end])
                    ))));
                    cursor = end;
                }
                if cursor < text.len() {
                    events.push(Event::Text(CowStr::from(text[cursor..].to_string())));
                }
            }
            Event::Code(code) if !in_link => match code_target(&code, linker) {
                Some(href) => events.push(Event::InlineHtml(CowStr::from(format!(
                    "<a class=\"ref\" href=\"{}\"><code>{}</code></a>",
                    esc(href),
                    esc(&code)
                )))),
                None => events.push(Event::Code(code)),
            },
            other => events.push(other),
        }
    }
    let mut out = String::new();
    html::push_html(&mut out, events.into_iter());
    out
}

/// `` `engineering:linear` ``, `` `/review` `` or `` `grilling` `` in inline code, when it names an item.
fn code_target<'a>(code: &str, linker: &'a Linker<'_>) -> Option<&'a String> {
    let s = code.trim();
    if let Some((_, _, r)) = ref_spans(s, linker.ctx).into_iter().find(|(st, en, _)| *st == 0 && *en == s.len()) {
        return linker.link_for(&r.name, r.slash);
    }
    let slash = s.starts_with('/');
    let name = s.trim_start_matches('/');
    let valid = !name.is_empty() && name.chars().all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-');
    if valid { linker.link_for(name, slash) } else { None }
}

fn rewrite_link(dest: &str, src_dir: &Path) -> String {
    let is_absolute = dest.starts_with('#')
        || dest.starts_with('/')
        || dest.contains("://")
        || dest.starts_with("mailto:");
    if is_absolute || dest.is_empty() {
        return dest.to_string();
    }
    let (path, frag) = match dest.split_once('#') {
        Some((p, f)) => (p, format!("#{f}")),
        None => (dest, String::new()),
    };
    if let Some(stem) = path.strip_suffix("SKILL.md") {
        return format!("{stem}index.html{frag}");
    }
    if let Some(stem) = path.strip_suffix(".md") {
        return format!("{stem}.html{frag}");
    }
    let full = src_dir.join(path);
    if full.exists() {
        format!("file://{}{frag}", full.display())
    } else {
        dest.to_string()
    }
}

fn esc(s: &str) -> String {
    s.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('"', "&quot;")
        .replace('\'', "&#39;")
}

fn chips(targets: &[Target]) -> String {
    if targets.is_empty() {
        return "<span class=\"muted\">not installed</span>".into();
    }
    targets
        .iter()
        .map(|t| format!("<span class=\"chip\">{}</span>", t.as_str()))
        .collect::<Vec<_>>()
        .join(" ")
}

fn item_header(item: &ViewItem, days: u32) -> String {
    let source = match &item.plugin {
        Some(p) => format!("{}:{p}", item.source),
        None => item.source.clone(),
    };
    format!(
        "<header class=\"item\"><span class=\"kind kind-{kind}\">{kind}</span><h1>{name}</h1>{desc}\
         <dl class=\"meta\"><div><dt>Source</dt><dd>{source}</dd></div><div><dt>Version</dt><dd>{version}</dd></div>\
         <div><dt>Installed in</dt><dd>{chips}</dd></div><div><dt>Used</dt><dd>{uses}</dd></div>\
         <div><dt>File</dt><dd><a href=\"file://{file}\">{file}</a></dd></div></dl></header>",
        kind = item.kind.as_str(),
        name = esc(&item.display_name()),
        desc = item.description.as_deref().map(|d| format!("<p class=\"desc\">{}</p>", esc(d))).unwrap_or_default(),
        source = esc(&source),
        version = esc(item.version.as_deref().unwrap_or("unversioned")),
        chips = chips(&item.installed_in),
        uses = if item.uses == 0 {
            format!("not in the last {days} days <span class=\"muted\">(Claude Code and Codex logs)</span>")
        } else {
            format!("{}&times; in the last {days} days <span class=\"muted\">(Claude Code and Codex logs)</span>", item.uses)
        },
        file = esc(&main_file(item.kind, &item.path).display().to_string()),
    )
}

fn article(body: &str) -> String {
    format!("<article class=\"md\">{body}</article>")
}

fn files_section(files: &[(String, PathBuf)]) -> String {
    let others: Vec<String> = files
        .iter()
        .filter(|(rel, _)| rel != "SKILL.md")
        .map(|(rel, full)| {
            let href = if rel.ends_with(".md") {
                format!("{}.html", rel.trim_end_matches(".md"))
            } else {
                format!("file://{}", full.display())
            };
            format!("<li><a href=\"{}\">{}</a></li>", esc(&href), esc(rel))
        })
        .collect();
    if others.is_empty() {
        return String::new();
    }
    format!(
        "<section class=\"files\"><h2>Files in this skill</h2><p class=\"muted\">Read by the agent only when SKILL.md points to them.</p><ul>{}</ul></section>",
        others.join("")
    )
}

fn write_page(path: &Path, title: &str, body: &str) -> Result<()> {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent)?;
    }
    fs::write(path, page_html(title, body)).with_context(|| format!("Failed to write {}", path.display()))
}

fn page_html(title: &str, body: &str) -> String {
    format!(
        "<!doctype html><html lang=\"en\"><head><meta charset=\"utf-8\">\
         <meta name=\"viewport\" content=\"width=device-width, initial-scale=1\">\
         <title>{} · The Librarian</title><style>{CSS}</style></head><body><main>{body}</main></body></html>",
        esc(title)
    )
}

const CSS: &str = r#"
:root{--bg:#fbfaf8;--fg:#1d1c1a;--muted:#6b6862;--line:#e6e2dc;--card:#ffffff;--code:#f2efea;--accent:#3d5afe;--skill:#2e7d32;--command:#6a1b9a;--rule:#b26a00}
@media (prefers-color-scheme:dark){:root{--bg:#141413;--fg:#ecebe8;--muted:#a19d96;--line:#2c2b29;--card:#1c1b1a;--code:#232220;--accent:#8c9eff;--skill:#81c784;--command:#ce93d8;--rule:#ffb74d}}
*{box-sizing:border-box}html{-webkit-text-size-adjust:100%}
body{margin:0;background:var(--bg);color:var(--fg);font:16px/1.6 -apple-system,BlinkMacSystemFont,"Segoe UI",Inter,Roboto,sans-serif}
main{max-width:860px;margin:0 auto;padding:32px 16px 80px}
a{color:var(--accent);text-decoration:none}a:hover{text-decoration:underline}
.muted{color:var(--muted);font-size:.9em}
.crumbs{font-size:.9em;color:var(--muted);margin-bottom:20px}
h1{font-size:2rem;line-height:1.2;margin:.2em 0 .3em}h2{margin-top:1.8em}
.kind{display:inline-block;font-size:.72rem;font-weight:600;text-transform:uppercase;letter-spacing:.04em;padding:2px 8px;border-radius:999px;border:1px solid currentColor}
.kind-skill{color:var(--skill)}.kind-command{color:var(--command)}.kind-rule{color:var(--rule)}
.desc{font-size:1.1rem;color:var(--muted);margin-top:0}
.meta{display:grid;grid-template-columns:repeat(auto-fit,minmax(220px,1fr));gap:8px 24px;padding:16px;border:1px solid var(--line);border-radius:12px;background:var(--card);margin:20px 0 32px}
.meta div{min-width:0}.meta dt{font-size:.75rem;text-transform:uppercase;letter-spacing:.04em;color:var(--muted)}.meta dd{margin:0;overflow-wrap:anywhere}
.chip{display:inline-block;font-size:.78rem;padding:1px 8px;border-radius:6px;background:var(--code);margin:2px 2px 0 0}
.md{overflow-wrap:break-word}.md img{max-width:100%}
.md pre{background:var(--code);padding:14px 16px;border-radius:10px;overflow-x:auto;font-size:.88em;line-height:1.5}
.md code{background:var(--code);padding:.1em .35em;border-radius:5px;font-size:.9em;font-family:ui-monospace,SFMono-Regular,Menlo,monospace}
.md pre code{background:none;padding:0}
.md table{border-collapse:collapse;display:block;overflow-x:auto;margin:1em 0}.md th,.md td{border:1px solid var(--line);padding:6px 10px;text-align:left;vertical-align:top}
.md blockquote{margin:1em 0;padding:.2em 1em;border-left:3px solid var(--line);color:var(--muted)}
a.ref code{color:var(--accent)}
.files ul{columns:2;column-gap:24px}@media (max-width:600px){.files ul{columns:1}}
"#;

/// Open a URL or file in the default browser.
pub fn open_in_browser(target: &str) -> Result<()> {
    #[cfg(target_os = "macos")]
    let status = Command::new("open").arg(target).status();
    #[cfg(all(unix, not(target_os = "macos")))]
    let status = Command::new("xdg-open").arg(target).status();
    #[cfg(windows)]
    let status = Command::new("cmd").args(["/C", "start", "", target]).status();
    match status {
        Ok(s) if s.success() => Ok(()),
        Ok(s) => bail!("the browser opener exited with {s}"),
        Err(e) => bail!("could not start the browser opener: {e}"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn art(kind: ArtifactKind, rel: &str) -> LockedArtifact {
        LockedArtifact {
            kind,
            name: "grilling".into(),
            plugin: Some("engineering".into()),
            version: None,
            rel_path: rel.into(),
            source_hash: "h".into(),
        }
    }

    #[test]
    fn links_to_github_and_gitlab_from_any_clone_url() {
        let rel = "plugins/engineering/skills/grilling/SKILL.md";
        let want = format!("https://github.com/techguysServers/skills/blob/abc123/{rel}");
        for repo in [
            "https://github.com/techguysServers/skills.git",
            "https://github.com/techguysServers/skills/",
            "git@github.com:techguysServers/skills.git",
            "ssh://git@github.com/techguysServers/skills.git",
        ] {
            assert_eq!(blob_url(repo, "abc123", rel).as_deref(), Some(want.as_str()), "{repo}");
        }
        assert_eq!(
            blob_url("git@gitlab.com:group/sub/repo.git", "c", "a.md").as_deref(),
            Some("https://gitlab.com/group/sub/repo/-/blob/c/a.md")
        );
        assert_eq!(blob_url("/Users/me/skills", "c", "a.md"), None);
        assert_eq!(blob_url("https://example.com/r.git", "c", "a.md"), None);
    }

    #[test]
    fn web_template_wins_and_local_sources_have_no_link() {
        let mut src = SourceConfig {
            name: "tg".into(),
            repo: "https://github.com/o/r.git".into(),
            ..Default::default()
        };
        let skill = art(ArtifactKind::Skill, "plugins/engineering/skills/grilling");
        assert_eq!(
            web_url(&src, "abc", &skill).as_deref(),
            Some("https://github.com/o/r/blob/abc/plugins/engineering/skills/grilling/SKILL.md")
        );
        src.web = Some("https://skills.example/#/{kinds}/{plugin}/{name}".into());
        assert_eq!(web_url(&src, "abc", &skill).as_deref(), Some("https://skills.example/#/skills/engineering/grilling"));
        let local = SourceConfig { name: "personal".into(), path: Some("personal".into()), ..Default::default() };
        assert_eq!(web_url(&local, "local", &skill), None);
    }

    #[test]
    fn markdown_links_point_at_rendered_pages_and_refs_at_web_pages() {
        let ctx = RefContext::new(["engineering".to_string()], ["linear".to_string(), "review".to_string()]);
        let links = BTreeMap::from([
            ((ArtifactKind::Skill, "linear".to_string()), "https://github.com/o/r/blob/c/linear/SKILL.md".to_string()),
            ((ArtifactKind::Command, "review".to_string()), "https://github.com/o/r/blob/c/review.md".to_string()),
        ]);
        let linker = Linker { ctx: &ctx, links: &links };
        let md = "See [details](references/setup.md#top), load engineering:linear, run `/review`, then `/ship`.\n\n```\nengineering:linear\n```\n";
        let html = markdown_to_html(md, &linker, Path::new("/nonexistent"));
        assert!(html.contains("href=\"references/setup.html#top\""), "{html}");
        assert!(html.contains("<a class=\"ref\" href=\"https://github.com/o/r/blob/c/linear/SKILL.md\">engineering:linear</a>"), "{html}");
        assert!(html.contains("<a class=\"ref\" href=\"https://github.com/o/r/blob/c/review.md\"><code>/review</code></a>"), "{html}");
        assert!(html.contains("<code>/ship</code>") && !html.contains("<code>/ship</code></a>"), "no page, no link: {html}");
        assert!(html.contains("<pre><code>engineering:linear\n</code></pre>"), "code blocks stay as they are: {html}");
    }
}
