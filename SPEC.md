# The Librarian v1.1 Specification

## Goal

Manage global AI agent skills (`SKILL.md`), workflow slash commands and always-on rules across multiple CLIs (Claude Code, Cursor, Codex, Gemini CLI, `~/.agents/skills`) from a single git-backed declarative manifest, with full version, drift, and duplicate visibility, health checks against each CLI's documented limits, and local usage and context-cost statistics.

## Architecture

### Files & Directories

- `~/.config/librarian/librarian.toml` - Declarative manifest of git sources, plugin/skill filters, and target CLIs. Designed to live in a private git repository shared across computers.
- `~/.config/librarian/librarian.lock` - Pinned commit SHAs, frontmatter versions, and content hashes for deterministic sync across machines. Committed alongside `librarian.toml`.
- `~/.local/share/librarian/sources/<source-name>/` - Cached git clones managed via system `git`.
- `~/.config/librarian/personal/` - Default local source for the user's own skills, commands and rules (`librarian new`, `librarian adopt`). Committed with the manifest.
- `~/.local/share/librarian/state.json` - Per-machine ownership and installed-content hash registry (never committed).

### Sources

1. **Marketplace git repos** containing `.claude-plugin/marketplace.json` (e.g. `techguysServers/skills`). Supports selecting specific plugins via `plugins = [...]`.
2. **Standard skill git repos** containing `skills/*/SKILL.md` (and optional `commands/*.md`, `rules/*.md`). Supports selecting specific skills via `skills = [...]`.
3. **Local directories** (`path = "..."` instead of `repo`; relative paths resolve against the config dir). Same layout as 2. Not pinned: the lockfile records `commit = "local"` and content hashes, and every `sync` re-reads the directory.

Each source sets exactly one of `repo` or `path`. `commands = false` / `rules = false` skip those kinds.

### Targets

All installs use real file copies (never symlinks) so `cursor-agent` and all CLIs load them reliably.

| Target | Skills Dir | Commands Dir | Rules | Command Translation |
|---|---|---|---|---|
| `claude` | `~/.claude/skills/<name>/` | `~/.claude/commands/<name>.md` | `~/.claude/rules/<name>.md` (only `paths` frontmatter kept) | Keep frontmatter |
| `cursor` | `~/.cursor/skills/<name>/` | `~/.cursor/skills/<name>/SKILL.md` | Manual: Cursor has no global rules file; `librarian rules` prints them for Settings > Rules | Manual-only skill (`name`, `description`, `disable-model-invocation: true`) |
| `codex` | `~/.agents/skills/<name>/` (shared with `agents`) | `~/.codex/prompts/<name>.md` (deprecated by Codex) | Managed block in `~/.codex/AGENTS.md` | Strip Claude-only frontmatter |
| `gemini` | `~/.gemini/skills/<name>/` | `~/.gemini/commands/<name>.toml` | Managed block in `~/.gemini/GEMINI.md` | Convert `.md` -> `.toml`, `$ARGUMENTS` -> `{{args}}` |
| `agents` | `~/.agents/skills/<name>/` | None | None | N/A |

### Shared skill folder

Codex reads personal skills from `~/.agents/skills`, so `Target::skill_home()` maps `codex` to `agents`: skills for either target are planned, installed and recorded once, under `agents`. Status shows the same cell in both columns. A `codex` skill record in `state.json` (written before this change) points at `~/.codex/skills/<name>`; the next sync installs into `~/.agents/skills` and prunes that legacy copy (unless it was edited locally). Unmanaged skills in `~/.codex/skills` are never touched; `adopt --from codex` looks in both folders.

Gemini CLI reads `~/.agents/skills` before `~/.gemini/skills` and keeps one skill per name, so a skill in both is shadowed, not listed twice. `doctor` warns only when the two copies differ.

### Reference translation

Installed copies have no plugin namespace, so for every target `<plugin>:<name>` and `/<plugin>:<name>` are rewritten to `<name>` / `/<name>` when `<plugin>` is a plugin in the lockfile and `<name>` is an artifact in it. This applies to commands, rules, and the prose markdown (`*.md`) of skills. Files under a `templates/` folder and non-markdown files are copied byte for byte (they are written into other repos, where the namespaced name is correct). Unknown names are left as-is and reported by `doctor`.

The installed hash recorded in `state.json` is the hash of the translated content, so translation changes show up as normal updates and a no-op sync stays a no-op.

### Rules blocks

Codex and Gemini get all their rules in one block between `<!-- librarian:begin -->` and `<!-- librarian:end -->`, one `<!-- rule: <name> -->` section per rule, sorted by name. Text outside the block is never modified. The block is drift-checked like any installed file (edits inside it are `drifted`), and removed when no rules target that CLI (the file is deleted if nothing else is left in it).

### What each CLI reads

`readers.rs` records which folders each CLI loads skills from, with a confidence level and a reference: Claude Code `~/.claude/skills` + enabled plugin caches; Cursor `~/.cursor/skills`; Codex `~/.agents/skills` (documented) and `~/.codex/skills` (legacy); Gemini CLI `~/.gemini/skills` and `~/.agents/skills`. `doctor` and `stats` use it to find skills a CLI loads twice and to compute per-CLI context cost.

### Claude Native Plugin Visibility

When Claude's native plugin differs from `librarian.lock` (`plugin!`), status compares the plugin's `gitCommitSha` with the locked commit in the source's cached clone: a commit the clone does not have, or one the locked commit is an ancestor of, is `newer` (Claude Code auto-updated; `librarian update` brings the other CLIs level); an ancestor of the locked commit is `older` (update the plugin in Claude Code). The cell names versions when they differ, "same version, content differs" when only the text changed, and commits for items without versions.


Read-only inspection of `~/.claude/plugins/installed_plugins.json` and its plugin cache paths. `status` reports:
- `plugin` when a skill/command is loaded via Claude's native plugin at the same content/version as `librarian.lock`.
- `plugin!` when Claude's native plugin version differs from `librarian.lock`.
- `dup` when an item exists in both `~/.claude/skills` (or `commands`) and Claude's native plugin cache.

### Safety Rules

- `sync` never overwrites an `unmanaged` file/directory unless `--force` is passed.
- `sync` never overwrites a `drifted` (locally edited) managed file/directory unless `--force` is passed.
- `sync` only prunes files/directories recorded in `state.json` (and skips pruning if locally drifted unless `--force`).
- An unmanaged copy identical to what would be installed is adopted; an unmanaged copy identical to the untranslated source is adopted and translated. Anything else is a `conflict` until `adopt` or `--force`.
- A sync that changes nothing leaves `librarian.lock` byte-identical (`resolved_at` only moves when the commit or artifacts change).
- `diff` restores every cached clone to its locked commit before returning.

### CLI Commands (v1.1)

- `librarian init` - Create starter `~/.config/librarian/librarian.toml`.
- `librarian status [--remote] [--all] [--check [--quiet]] [--json]` - Skill, command & rule x CLI matrix. `--check` exits 1 when something is drifted, missing, outdated, in conflict, duplicated, behind in Claude's native plugin, or (with `--remote`) behind upstream. Annotated tags are compared by the commit they point to.
- `librarian sync [--dry-run] [--force] [--json]` - Materialize `librarian.lock` into enabled CLI targets.
- `librarian update [source] [--dry-run] [--force] [--json]` - Fetch latest upstream commits, update `librarian.lock`, sync, and print what changed per item with the commits that touched it.
- `librarian diff [source] [-p] [--json]` - What `update` would change, without changing anything.
- `librarian add <repo|path> [--local] [--name ...] [--ref ...] [--plugin ...] [--skill ...] [--targets ...] [--no-commands] [--no-rules] [--json]` - Add a source, lock it, and sync.
- `librarian remove <source> [--dry-run] [--force] [--json]` - Remove a source and prune owned copies.
- `librarian new skill|command|rule <name> [-d ...] [--source personal] [--sync] [--json]` - Scaffold personal content (creates the local source on first use).
- `librarian adopt <names...> [--from <cli>] [--kind ...] [--source personal] [--dry-run] [--force] [--json]` - Move unmanaged items from a CLI folder into a local source and sync them everywhere. Every name is validated before anything is copied. Cursor `.mdc` rules are converted (`globs` -> `paths`).
- `librarian doctor [--remote] [--strict] [--json]` - Health checks; exits 1 on errors (on warnings too with `--strict`).
- `librarian explain <name|/command|plugin:name> [--days N] [--json]` - One item end to end.
- `librarian stats [--days N] [--json]` - Context cost per CLI and usage from local Claude Code and Codex logs.
- `librarian rules [--target cursor]` - Rules rendered as plain text for CLIs without a global rules file.
- `librarian view <name> [--local] [--print] [--days N]` - Read one item without raw markdown: the source's `web` template if set, else the file on GitHub/GitLab at the locked commit, else (or with `--local`) a page rendered on demand. Only the requested item and its own `.md` files are rendered, into `<data dir>/view/`, which is emptied on every run (and never replaced if it was not made by `view`). Markdown via pulldown-cmark; `.md` links point at the rendered pages, other relative links at the file on disk, references to other items at their web pages.

### Deferred

- `update --push` automatic commit/push of config repo
- Custom arbitrary target directories
- Converting commands into Codex skills (custom prompts are deprecated; a skill in `~/.agents/skills` would also be seen by Gemini CLI)
- Subagents, MCP configs, project-local `.cursor`/`.claude` folders
- Cursor native plugin detection (upstream ships `.cursor-plugin/plugin.json`)
- Usage from Cursor and Gemini CLI (no comparable local logs)
- Homebrew tap & GitHub Releases packaging
