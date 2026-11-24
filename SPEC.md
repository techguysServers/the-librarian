# The Librarian v1.0 Specification

## Goal

Manage global AI agent skills (`SKILL.md`) and workflow slash commands across multiple CLIs (Claude Code, Cursor, Codex, Gemini CLI, `~/.agents/skills`) from a single git-backed declarative manifest, with full version, drift, and duplicate visibility.

## Architecture

### Files & Directories

- `~/.config/librarian/librarian.toml` - Declarative manifest of git sources, plugin/skill filters, and target CLIs. Designed to live in a private git repository shared across computers.
- `~/.config/librarian/librarian.lock` - Pinned commit SHAs, frontmatter versions, and content hashes for deterministic sync across machines. Committed alongside `librarian.toml`.
- `~/.local/share/librarian/sources/<source-name>/` - Cached git clones managed via system `git`.
- `~/.local/share/librarian/state.json` - Per-machine ownership and installed-content hash registry (never committed).

### Sources

1. **Marketplace git repos** containing `.claude-plugin/marketplace.json` (e.g. `techguysServers/skills`). Supports selecting specific plugins via `plugins = [...]`.
2. **Standard skill git repos** containing `skills/*/SKILL.md` (and optional `commands/*.md`). Supports selecting specific skills via `skills = [...]`.

### Targets

All installs use real file copies (never symlinks) so `cursor-agent` and all CLIs load them reliably.

| Target | Skills Dir | Commands Dir | Command Translation |
|---|---|---|---|
| `claude` | `~/.claude/skills/<name>/` | `~/.claude/commands/<name>.md` | Keep as-is |
| `cursor` | `~/.cursor/skills/<name>/` | `~/.cursor/commands/<name>.md` | Rewrite `<plugin>:<skill>` -> `<skill>`, strip Claude-only frontmatter |
| `codex` | `~/.codex/skills/<name>/` | `~/.codex/prompts/<name>.md` | Rewrite `<plugin>:<skill>` -> `<skill>`, strip Claude-only frontmatter |
| `gemini` | `~/.gemini/skills/<name>/` | `~/.gemini/commands/<name>.toml` | Convert `.md` -> `.toml`, `$ARGUMENTS` -> `{{args}}`, rewrite `<plugin>:<skill>` -> `<skill>` |
| `agents` | `~/.agents/skills/<name>/` | None | N/A |

### Claude Native Plugin Visibility

Read-only inspection of `~/.claude/plugins/installed_plugins.json` and its plugin cache paths. `status` reports:
- `plugin` when a skill/command is loaded via Claude's native plugin at the same content/version as `librarian.lock`.
- `plugin!` when Claude's native plugin version differs from `librarian.lock`.
- `dup` when an item exists in both `~/.claude/skills` (or `commands`) and Claude's native plugin cache.

### Safety Rules

- `sync` never overwrites an `unmanaged` file/directory unless `--force` is passed.
- `sync` never overwrites a `drifted` (locally edited) managed file/directory unless `--force` is passed.
- `sync` only prunes files/directories recorded in `state.json` (and skips pruning if locally drifted unless `--force`).

### CLI Commands (v1.0)

- `librarian init` - Create starter `~/.config/librarian/librarian.toml`.
- `librarian status [--remote] [--all] [--json]` - Show skill & command x CLI matrix with version, commit, and status.
- `librarian sync [--dry-run] [--force]` - Materialize `librarian.lock` into enabled CLI targets.
- `librarian update [source] [--dry-run] [--force]` - Fetch latest upstream commits, update `librarian.lock`, and sync.
- `librarian add <repo> [--name ...] [--plugin ...] [--skill ...] [--targets ...] [--no-commands]` - Add a source, lock it, and sync.
- `librarian remove <source> [--dry-run] [--force]` - Remove a source from `librarian.toml` and prune owned copies.

### Deferred to v1.1

- `adopt` wizard for importing existing unmanaged skills
- `update --push` automatic commit/push of config repo
- Custom arbitrary target directories
- Rules, subagents, MCP configs, project-local `.cursor`/`.claude` folders
- Homebrew tap & GitHub Releases packaging
