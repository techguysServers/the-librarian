use anyhow::{Context, Result, bail};
use clap::ValueEnum;
use serde::{Deserialize, Serialize};
use std::fmt;
use std::fs;
use std::path::Path;

#[derive(
    Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize, ValueEnum,
)]
#[serde(rename_all = "lowercase")]
pub enum Target {
    Claude,
    Cursor,
    Codex,
    Gemini,
    Agents,
}

impl Target {
    pub const ALL: [Target; 5] = [
        Target::Claude,
        Target::Cursor,
        Target::Codex,
        Target::Gemini,
        Target::Agents,
    ];

    pub const ALL_PRIMARY: [Target; 4] = [
        Target::Claude,
        Target::Cursor,
        Target::Codex,
        Target::Gemini,
    ];

    /// The target whose folder holds this target's skills. Codex reads personal skills from the
    /// shared `~/.agents/skills` (https://developers.openai.com/codex/skills), so its skills are
    /// installed and recorded under `agents`: one copy even when both are targeted.
    pub fn skill_home(self) -> Target {
        match self {
            Target::Codex => Target::Agents,
            t => t,
        }
    }

    /// True when this target installs slash commands as manual-only skills
    /// (`<skills_dir>/<name>/SKILL.md` with `disable-model-invocation: true`).
    pub fn command_is_skill(self) -> bool {
        matches!(self, Target::Cursor)
    }

    pub fn as_str(&self) -> &'static str {
        match self {
            Target::Claude => "claude",
            Target::Cursor => "cursor",
            Target::Codex => "codex",
            Target::Gemini => "gemini",
            Target::Agents => "agents",
        }
    }
}

impl fmt::Display for Target {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

#[derive(
    Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize, ValueEnum,
)]
#[serde(rename_all = "lowercase")]
pub enum ArtifactKind {
    Skill,
    Command,
    Rule,
}

impl ArtifactKind {
    pub fn as_str(&self) -> &'static str {
        match self {
            ArtifactKind::Skill => "skill",
            ArtifactKind::Command => "command",
            ArtifactKind::Rule => "rule",
        }
    }
}

impl fmt::Display for ArtifactKind {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Config {
    #[serde(default = "default_version")]
    pub version: u32,
    #[serde(default)]
    pub defaults: Defaults,
    #[serde(default)]
    pub sources: Vec<SourceConfig>,
    /// `[usage]`: token usage reporting to Milestone (`librarian usage`).
    #[serde(default, skip_serializing_if = "UsageConfig::is_empty")]
    pub usage: UsageConfig,
}

/// `[usage]` in librarian.toml. Optional, like each of its keys.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct UsageConfig {
    /// Repo globs (`owner/name`, `*` matches anything) whose sessions are never sent.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub exclude: Vec<String>,
    /// Milestone URL, for a team that points at another deployment (staging).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub endpoint: Option<String>,
}

impl UsageConfig {
    pub fn is_empty(&self) -> bool {
        self.exclude.is_empty() && self.endpoint.is_none()
    }
}

fn default_version() -> u32 {
    1
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Defaults {
    #[serde(default = "default_targets")]
    pub targets: Vec<Target>,
}

impl Default for Defaults {
    fn default() -> Self {
        Self {
            targets: default_targets(),
        }
    }
}

fn default_targets() -> Vec<Target> {
    Target::ALL_PRIMARY.to_vec()
}

fn default_true() -> bool {
    true
}

fn is_true(b: &bool) -> bool {
    *b
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct SourceConfig {
    pub name: String,
    /// Git URL of the source, or `milestone`. Exactly one of `repo` or `path` is set.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub repo: String,
    /// Local directory (absolute, `~/...`, or relative to the config dir). Not pinned by git:
    /// `sync` always reads its current content. Meant for personal skills kept in the config repo.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub path: Option<String>,
    #[serde(rename = "ref", default, skip_serializing_if = "Option::is_none")]
    pub git_ref: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub plugins: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub skills: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub targets: Option<Vec<Target>>,
    #[serde(default = "default_true", skip_serializing_if = "is_true")]
    pub commands: bool,
    #[serde(default = "default_true", skip_serializing_if = "is_true")]
    pub rules: bool,
}

/// Keys `librarian.toml` reads, per table. Anything else is reported by [`unknown_keys`].
const TOP_KEYS: &[&str] = &["version", "defaults", "sources", "usage"];
const USAGE_KEYS: &[&str] = &["exclude", "endpoint"];
const DEFAULTS_KEYS: &[&str] = &["targets"];
const SOURCE_KEYS: &[&str] =
    &["name", "repo", "path", "ref", "plugins", "skills", "targets", "commands", "rules"];
/// Source keys earlier versions read (`web`: the page template of `librarian view`, removed in
/// v1.2). Still ignored, reported as no longer used.
const REMOVED_SOURCE_KEYS: &[&str] = &["web"];
/// Names people reach for, mapped to the key that means it.
const KEY_ALIASES: &[(&str, &str)] = &[
    ("url", "repo"),
    ("git", "repo"),
    ("repository", "repo"),
    ("dir", "path"),
    ("directory", "path"),
    ("local", "path"),
    ("branch", "ref"),
    ("tag", "ref"),
    ("rev", "ref"),
];

/// A key in `librarian.toml` the Librarian ignores: usually a typo (`plugin` for `plugins`),
/// which would otherwise change what is installed without a word.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct UnknownKey {
    /// `""` for the top level, `defaults`, or `sources.<name>` (`sources.#<n>` when unnamed).
    pub table: String,
    pub key: String,
    /// The key it was probably meant to be.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub suggestion: Option<&'static str>,
    /// A key an earlier version read and this one no longer uses.
    pub removed: bool,
}

impl UnknownKey {
    fn place(&self) -> String {
        match self.table.as_str() {
            "" => "at the top level".to_string(),
            "defaults" => "in [defaults]".to_string(),
            "usage" => "in [usage]".to_string(),
            t => format!("in source '{}'", t.strip_prefix("sources.").unwrap_or(t)),
        }
    }

    pub fn message(&self) -> String {
        if self.removed {
            format!("`{}` {} is no longer used and is ignored", self.key, self.place())
        } else {
            format!("unknown key `{}` {} is ignored", self.key, self.place())
        }
    }

    pub fn hint(&self) -> String {
        match self.suggestion {
            Some(s) => format!("rename it to `{s}`"),
            None => "remove it from librarian.toml".to_string(),
        }
    }
}

/// Keys of `raw` (the text of a `librarian.toml`) that the Librarian does not read. Empty when
/// `raw` is not valid TOML: loading reports that.
pub fn unknown_keys(raw: &str) -> Vec<UnknownKey> {
    let Ok(doc) = raw.parse::<toml_edit::DocumentMut>() else {
        return Vec::new();
    };
    let mut out = Vec::new();
    let mut check = |table: String, t: &dyn toml_edit::TableLike, known: &[&'static str]| {
        for (key, _) in t.iter() {
            if known.contains(&key) {
                continue;
            }
            let removed = known == SOURCE_KEYS && REMOVED_SOURCE_KEYS.contains(&key);
            out.push(UnknownKey {
                table: table.clone(),
                key: key.to_string(),
                suggestion: if removed { None } else { suggest_key(key, known) },
                removed,
            });
        }
    };
    let root = doc.as_table();
    check(String::new(), root, TOP_KEYS);
    if let Some(defaults) = root.get("defaults").and_then(|i| i.as_table_like()) {
        check("defaults".into(), defaults, DEFAULTS_KEYS);
    }
    if let Some(usage) = root.get("usage").and_then(|i| i.as_table_like()) {
        check("usage".into(), usage, USAGE_KEYS);
    }
    let sources: Vec<&dyn toml_edit::TableLike> = match root.get("sources") {
        Some(toml_edit::Item::ArrayOfTables(aot)) => {
            aot.iter().map(|t| t as &dyn toml_edit::TableLike).collect()
        }
        Some(item) => item
            .as_array()
            .map(|a| {
                a.iter()
                    .filter_map(|v| v.as_inline_table())
                    .map(|t| t as &dyn toml_edit::TableLike)
                    .collect()
            })
            .unwrap_or_default(),
        None => Vec::new(),
    };
    for (i, src) in sources.into_iter().enumerate() {
        let name = match src.get("name").and_then(|n| n.as_str()) {
            Some(n) => format!("sources.{n}"),
            None => format!("sources.#{}", i + 1),
        };
        check(name, src, SOURCE_KEYS);
    }
    out
}

/// [`unknown_keys`] of the file at `path` (empty when it cannot be read).
pub fn unknown_keys_in(path: &Path) -> Vec<UnknownKey> {
    fs::read_to_string(path).map(|raw| unknown_keys(&raw)).unwrap_or_default()
}

fn suggest_key(key: &str, known: &[&'static str]) -> Option<&'static str> {
    let lower = key.to_ascii_lowercase();
    if let Some((_, to)) = KEY_ALIASES.iter().find(|(from, _)| *from == lower)
        && known.contains(to)
    {
        return known.iter().copied().find(|k| k == to);
    }
    let max = if lower.len() <= 4 { 1 } else { 2 };
    known
        .iter()
        .map(|k| (edit_distance(&lower, k), *k))
        .filter(|(d, _)| *d <= max)
        .min_by_key(|(d, _)| *d)
        .map(|(_, k)| k)
}

fn edit_distance(a: &str, b: &str) -> usize {
    let b: Vec<char> = b.chars().collect();
    let mut prev: Vec<usize> = (0..=b.len()).collect();
    for (i, ca) in a.chars().enumerate() {
        let mut cur = vec![i + 1];
        for (j, cb) in b.iter().enumerate() {
            let sub = prev[j] + usize::from(ca != *cb);
            cur.push(sub.min(prev[j + 1] + 1).min(cur[j] + 1));
        }
        prev = cur;
    }
    prev[b.len()]
}

/// The TOML value of `item` as plain data, so `["a", "b"]` and a multi-line array with
/// comments compare equal.
fn plain_value(item: &toml_edit::Item) -> Option<toml::Value> {
    let v = item.as_value()?;
    toml::from_str::<toml::Table>(&format!("v = {v}")).ok()?.remove("v")
}

fn parse_table<T: serde::de::DeserializeOwned>(table: &toml_edit::Table) -> Option<T> {
    toml::from_str(&table.to_string()).ok()
}

/// `value` serialized as a table with no position in any document, so `toml_edit` places it
/// after its siblings.
fn fresh_table<T: Serialize>(value: &T) -> Option<toml_edit::Table> {
    let doc: toml_edit::DocumentMut = toml::to_string(value).ok()?.parse().ok()?;
    let mut table = toml_edit::Table::new();
    for (k, v) in doc.as_table().iter() {
        table.insert(k, v.clone());
    }
    table.decor_mut().set_prefix("\n");
    Some(table)
}

/// Write `want` into `table`, rewriting only the keys whose values changed and dropping the
/// keys `want` no longer sets. Comments, formatting, key order and unknown keys stay.
fn reconcile<T>(table: &mut toml_edit::Table, want: &T) -> Option<()>
where
    T: Serialize + serde::de::DeserializeOwned + PartialEq,
{
    if parse_table::<T>(table).as_ref() == Some(want) {
        return Some(());
    }
    let fresh = fresh_table(want)?;
    for (key, item) in fresh.iter() {
        if table.get(key).and_then(plain_value) == plain_value(item) {
            continue;
        }
        match table.get_mut(key).and_then(|i| i.as_value_mut()) {
            Some(old) => {
                let decor = old.decor().clone();
                *old = item.as_value()?.clone();
                *old.decor_mut() = decor;
            }
            None => {
                table.insert(key, item.clone());
            }
        }
    }
    // A key `want` leaves out is either at its default (`commands = true`: kept, it says the
    // same thing), unknown (kept), or set to something `want` no longer has (removed).
    let extra: Vec<String> = table
        .iter()
        .map(|(k, _)| k.to_string())
        .filter(|k| !fresh.contains_key(k))
        .collect();
    for key in extra {
        let mut without = table.clone();
        without.remove(&key);
        if parse_table::<T>(&without) != parse_table::<T>(table) {
            table.remove(&key);
        }
    }
    (parse_table::<T>(table).as_ref() == Some(want)).then_some(())
}

/// Lockfile "commit" for local `path` sources, which are not pinned by git.
pub const LOCAL_COMMIT: &str = "local";

/// The `repo` of a source Milestone serves to signed-in machines (see `team_skills.rs`).
pub const MILESTONE_REPO: &str = "milestone";

/// Name of the built-in source holding the `librarian` skill (see `builtin.rs`). Reserved: it is
/// never written to `librarian.toml` or `librarian.lock`.
pub const BUILTIN_SOURCE: &str = "librarian";

impl SourceConfig {
    pub fn is_local(&self) -> bool {
        self.path.is_some()
    }

    /// Served by Milestone: there is no git remote to ask.
    pub fn is_milestone(&self) -> bool {
        self.path.is_none() && self.repo.trim() == MILESTONE_REPO
    }

    /// The repo URL, or `path:<dir>` for local sources (stored in the lockfile).
    pub fn origin(&self) -> String {
        match &self.path {
            Some(p) => format!("path:{p}"),
            None => self.repo.clone(),
        }
    }

    pub fn effective_targets<'a>(&'a self, defaults: &'a Defaults) -> &'a [Target] {
        match &self.targets {
            Some(t) => t.as_slice(),
            None => defaults.targets.as_slice(),
        }
    }
}

impl Default for Config {
    fn default() -> Self {
        Self {
            version: 1,
            defaults: Defaults::default(),
            sources: Vec::new(),
            usage: UsageConfig::default(),
        }
    }
}

impl Config {
    pub fn load(path: &Path) -> Result<Self> {
        let raw = fs::read_to_string(path).with_context(|| {
            format!(
                "Could not read {}. Run `librarian init` first.",
                path.display()
            )
        })?;
        let cfg: Config =
            toml::from_str(&raw).with_context(|| format!("Invalid TOML in {}", path.display()))?;
        cfg.validate()?;
        Ok(cfg)
    }

    /// Write the config, editing the existing file in place: comments, formatting and keys the
    /// Librarian does not know are kept, and a file that already says the same is not touched.
    /// The built-in `librarian` source is never written (an old entry for it is removed).
    pub fn save(&self, path: &Path) -> Result<()> {
        let mut cfg = self.clone();
        cfg.sources.retain(|s| s.name != BUILTIN_SOURCE);
        cfg.validate()?;
        let existing = fs::read_to_string(path).ok();
        let body = match existing.as_deref().and_then(|raw| cfg.render_into(raw)) {
            Some(body) => body,
            None => toml::to_string_pretty(&cfg).context("Failed to serialize librarian.toml")?,
        };
        if existing.as_deref() == Some(body.as_str()) {
            return Ok(());
        }
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent).with_context(|| format!("Failed to create {}", parent.display()))?;
        }
        fs::write(path, body).with_context(|| format!("Failed to write {}", path.display()))?;
        Ok(())
    }

    /// `raw` with this config written into it, changing only what differs. None when `raw` is
    /// not TOML or has a shape this cannot edit (inline `sources`), or when the result would
    /// not read back as this config; the caller then writes a fresh file.
    fn render_into(&self, raw: &str) -> Option<String> {
        use toml_edit::{ArrayOfTables, Item};
        if toml::from_str::<Config>(raw).ok().as_ref() == Some(self) {
            return Some(raw.to_string());
        }
        let mut doc: toml_edit::DocumentMut = raw.parse().ok()?;
        // Comments after the last table (the starter's commented-out examples) stay above the
        // first `[[sources]]` table this adds, instead of ending up below it.
        let trailing = if doc.get("sources").is_none() && !self.sources.is_empty() {
            let t = doc.trailing().as_str().unwrap_or_default().to_string();
            doc.set_trailing("");
            t
        } else {
            String::new()
        };
        let root = doc.as_table_mut();

        let version = toml_edit::value(i64::from(self.version));
        match root.get_mut("version").and_then(|i| i.as_value_mut()) {
            Some(old) if plain_value(&Item::Value(old.clone())) == plain_value(&version) => {}
            Some(old) => {
                let decor = old.decor().clone();
                *old = version.as_value()?.clone();
                *old.decor_mut() = decor;
            }
            None if self.version == default_version() => {}
            None => {
                root.insert("version", version);
            }
        }

        match root.get_mut("defaults") {
            Some(item) => reconcile(item.as_table_mut()?, &self.defaults)?,
            None if self.defaults == Defaults::default() => {}
            None => {
                root.insert("defaults", Item::Table(fresh_table(&self.defaults)?));
            }
        }

        if root.get("sources").is_none() {
            root.insert("sources", Item::ArrayOfTables(ArrayOfTables::new()));
        }
        let aot = root.get_mut("sources")?.as_array_of_tables_mut()?;
        let name_at = |aot: &ArrayOfTables, i: usize| {
            aot.get(i)
                .and_then(|t| t.get("name"))
                .and_then(|n| n.as_str())
                .map(str::to_string)
        };
        let mut i = 0;
        while i < aot.len() {
            let name = name_at(aot, i);
            if self.sources.iter().any(|s| Some(&s.name) == name.as_ref()) {
                i += 1;
            } else {
                aot.remove(i);
            }
        }
        for src in &self.sources {
            match (0..aot.len()).find(|&i| name_at(aot, i).as_deref() == Some(src.name.as_str())) {
                Some(i) => reconcile(aot.get_mut(i)?, src)?,
                None => aot.push(fresh_table(src)?),
            }
        }
        if !trailing.is_empty()
            && let Some(first) = aot.get_mut(0)
        {
            first.decor_mut().set_prefix(format!("{trailing}\n"));
        }
        if aot.is_empty() {
            root.remove("sources");
        }

        let body = doc.to_string();
        (toml::from_str::<Config>(&body).ok().as_ref() == Some(self)).then_some(body)
    }

    pub fn validate(&self) -> Result<()> {
        if self.version != 1 {
            bail!(
                "Unsupported librarian.toml version {} (expected 1)",
                self.version
            );
        }
        let mut seen = std::collections::BTreeSet::new();
        for src in &self.sources {
            if src.name.trim().is_empty() {
                bail!("Source name cannot be empty");
            }
            if src.name.contains('/') || src.name.contains('\\') || src.name.contains("..") {
                bail!("Invalid source name '{}'", src.name);
            }
            if !seen.insert(src.name.clone()) {
                bail!("Duplicate source name '{}' in librarian.toml", src.name);
            }
            let has_repo = !src.repo.trim().is_empty();
            let has_path = src.path.as_deref().is_some_and(|p| !p.trim().is_empty());
            if has_repo == has_path {
                bail!(
                    "Source '{}' must set exactly one of `repo` (git URL) or `path` (local directory)",
                    src.name
                );
            }
            if src.is_milestone() && src.git_ref.is_some() {
                bail!("Source '{}': Milestone serves one version of the skills, so `ref` cannot be set", src.name);
            }
        }
        Ok(())
    }

    pub fn active_targets(&self) -> Vec<Target> {
        let mut set = std::collections::BTreeSet::new();
        for t in &self.defaults.targets {
            set.insert(*t);
        }
        for s in &self.sources {
            if let Some(targets) = &s.targets {
                for t in targets {
                    set.insert(*t);
                }
            }
        }
        // Always include Claude so native plugin visibility is shown in status
        set.insert(Target::Claude);
        set.into_iter().collect()
    }
}

/// The config of a cloud session with no config repo: the team's skills, as Milestone serves them.
pub fn milestone_toml() -> String {
    format!("{}\n[[sources]]\nname = \"{MILESTONE_REPO}\"\nrepo = \"{MILESTONE_REPO}\"\n", starter_toml())
}

pub fn starter_toml() -> &'static str {
    r#"version = 1

[defaults]
targets = ["claude", "cursor", "codex", "gemini"]

# Personal skills, commands and rules kept next to this file (created by `librarian new`):
# [[sources]]
# name = "personal"
# path = "personal"

# Example: a marketplace repo, two of its plugins (`librarian add` writes this for you)
# [[sources]]
# name = "anthropic"
# repo = "https://github.com/anthropics/skills.git"
# plugins = ["example-skills", "document-skills"]
"#
}

pub fn normalize_repo_url(input: &str) -> String {
    let trimmed = input.trim();
    if trimmed.starts_with("http://")
        || trimmed.starts_with("https://")
        || trimmed.starts_with("git@")
        || trimmed.starts_with("ssh://")
        || trimmed.starts_with("file://")
        || trimmed.starts_with('/')
        || trimmed.starts_with("./")
        || trimmed.starts_with("../")
        || trimmed.starts_with('~')
    {
        return trimmed.to_string();
    }
    // Treat `owner/repo` shorthand as GitHub HTTPS
    if trimmed.split('/').count() == 2 && !trimmed.contains(':') {
        let cleaned = trimmed.trim_end_matches(".git");
        return format!("https://github.com/{cleaned}.git");
    }
    trimmed.to_string()
}

pub fn infer_source_name(repo: &str) -> String {
    let trimmed = repo.trim().trim_end_matches('/').trim_end_matches(".git");
    let last = trimmed
        .rsplit(['/', '\\', ':'])
        .next()
        .unwrap_or("source")
        .trim();
    if last.is_empty() {
        "source".to_string()
    } else {
        last.to_lowercase()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn normalizes_github_shorthand() {
        assert_eq!(
            normalize_repo_url("techguysServers/skills"),
            "https://github.com/techguysServers/skills.git"
        );
        assert_eq!(
            normalize_repo_url("https://github.com/org/repo.git"),
            "https://github.com/org/repo.git"
        );
        assert_eq!(
            normalize_repo_url("git@github.com:org/repo.git"),
            "git@github.com:org/repo.git"
        );
    }

    const HAND_WRITTEN: &str = r#"version = 1 # schema

# Where everything goes.
[defaults]
targets = [
    "claude",   # the main one
    "cursor",
]

# Team skills.
[[sources]]
name = "team"
repo = "https://github.com/o/team.git"
plugins = ["engineering"]
commands = true
favourite = "yes"

# My own.
[[sources]]
name = "personal"
path = "personal"  # next to this file
"#;

    fn save_and_read(cfg: &Config, raw: &str) -> String {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("librarian.toml");
        fs::write(&path, raw).unwrap();
        cfg.save(&path).unwrap();
        let body = fs::read_to_string(&path).unwrap();
        assert_eq!(&toml::from_str::<Config>(&body).unwrap(), cfg, "{body}");
        body
    }

    #[test]
    fn saving_an_unchanged_config_leaves_the_file_alone() {
        let cfg: Config = toml::from_str(HAND_WRITTEN).unwrap();
        assert_eq!(save_and_read(&cfg, HAND_WRITTEN), HAND_WRITTEN);
    }

    #[test]
    fn saving_edits_only_what_changed() {
        let mut cfg: Config = toml::from_str(HAND_WRITTEN).unwrap();
        cfg.sources[0].plugins.push("design".into());
        cfg.sources[1].path = Some("~/skills".into());
        let body = save_and_read(&cfg, HAND_WRITTEN);
        let expected = HAND_WRITTEN
            .replace(r#"plugins = ["engineering"]"#, r#"plugins = ["engineering", "design"]"#)
            .replace(r#"path = "personal"  # next"#, r#"path = "~/skills"  # next"#);
        assert_eq!(body, expected);
    }

    #[test]
    fn saving_adds_and_removes_sources_without_touching_the_rest() {
        let mut cfg: Config = toml::from_str(HAND_WRITTEN).unwrap();
        cfg.sources.remove(1);
        cfg.sources.push(SourceConfig {
            name: "extra".into(),
            repo: "https://github.com/o/extra.git".into(),
            skills: vec!["one".into()],
            git_ref: Some("v2".into()),
            commands: false,
            rules: true,
            ..Default::default()
        });
        let body = save_and_read(&cfg, HAND_WRITTEN);
        assert!(body.starts_with("version = 1 # schema\n\n# Where everything goes."), "{body}");
        assert!(body.contains("\"claude\",   # the main one"), "{body}");
        assert!(body.contains("# Team skills.\n[[sources]]\nname = \"team\""), "{body}");
        assert!(body.contains("favourite = \"yes\""), "{body}");
        assert!(!body.contains("personal"), "{body}");
        assert!(
            body.ends_with(
                "\n[[sources]]\nname = \"extra\"\nrepo = \"https://github.com/o/extra.git\"\nref = \"v2\"\nskills = [\"one\"]\ncommands = false\n"
            ),
            "{body}"
        );
    }

    #[test]
    fn saving_drops_a_key_set_back_to_its_default() {
        let raw = "[[sources]]\nname = \"a\"\nrepo = \"r\"\nref = \"main\"\ncommands = false\nrules = true\n";
        let mut cfg: Config = toml::from_str(raw).unwrap();
        cfg.sources[0].git_ref = None;
        cfg.sources[0].commands = true;
        assert_eq!(save_and_read(&cfg, raw), "[[sources]]\nname = \"a\"\nrepo = \"r\"\nrules = true\n");
    }

    #[test]
    fn a_new_file_is_written_from_scratch() {
        let cfg = Config {
            sources: vec![SourceConfig { name: "p".into(), path: Some("personal".into()), commands: true, rules: true, ..Default::default() }],
            ..Default::default()
        };
        let body = save_and_read(&cfg, "not = [valid");
        assert!(body.contains("name = \"p\"\npath = \"personal\"\n"), "{body}");
        assert!(!body.contains("commands"), "{body}");
    }

    #[test]
    fn reports_unknown_keys_with_a_suggestion() {
        let raw = "verison = 1\n[defaults]\ntarget = [\"claude\"]\n[[sources]]\nname = \"team\"\nurl = \"x\"\nplugin = [\"a\"]\nweb = \"{url}\"\nzzz = 1\n[[sources]]\npath = \"p\"\nskils = []\n";
        let found: Vec<(String, String, Option<&str>, bool)> = unknown_keys(raw)
            .into_iter()
            .map(|k| (k.table, k.key, k.suggestion, k.removed))
            .collect();
        let s = |a: &str, b: &str, c: Option<&'static str>, d| (a.to_string(), b.to_string(), c, d);
        assert_eq!(found, vec![
            s("", "verison", Some("version"), false),
            s("defaults", "target", Some("targets"), false),
            s("sources.team", "url", Some("repo"), false),
            s("sources.team", "plugin", Some("plugins"), false),
            s("sources.team", "web", None, true),
            s("sources.team", "zzz", None, false),
            s("sources.#2", "skils", Some("skills"), false),
        ]);
        assert!(unknown_keys(HAND_WRITTEN.replace("favourite = \"yes\"\n", "").as_str()).is_empty());
        assert!(unknown_keys(starter_toml()).is_empty());
    }

    #[test]
    fn infers_source_name() {
        assert_eq!(infer_source_name("techguysServers/skills"), "skills");
        assert_eq!(infer_source_name(r"C:\Users\me\my-skills"), "my-skills");
        assert_eq!(
            infer_source_name("https://github.com/vercel-labs/agent-browser.git"),
            "agent-browser"
        );
    }
}
