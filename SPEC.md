# The Librarian v1.2 Specification

## Goal

Manage global AI agent skills (`SKILL.md`), workflow slash commands and always-on rules across multiple CLIs (Claude Code, Cursor, Codex, Gemini CLI, `~/.agents/skills`) from a single git-backed declarative manifest, with full version, drift, and duplicate visibility, health checks against each CLI's documented limits, and local usage and context-cost statistics.

## Architecture

### Files & Directories

- `~/.config/librarian/` - A git repo (`librarian init` runs `git init` and writes `.gitattributes` with `* text=auto eol=lf`); `librarian save` commits it and pushes when it has a remote; `librarian init --remote <url>` clones it on a new machine.
- `~/.config/librarian/librarian.toml` - Declarative manifest of git sources, plugin/skill filters, and target CLIs. Designed to live in a private git repository shared across computers. Commands that change it (`add`, `remove`, `new`, `adopt`, `init --remote`) edit it in place: only changed values are rewritten; comments, formatting and keys the Librarian does not read are kept, and a file that already says the same is not written. Keys the Librarian does not read are ignored, with a `warn:` line on stderr (once per run) that suggests the likely key (`plugin` -> `plugins`, `url` -> `repo`); `doctor` reports them as `config.unknown-key` (`config.removed-key` for `web`) warnings instead.
- `~/.config/librarian/librarian.lock` - Pinned commit SHAs, frontmatter versions, and content hashes for deterministic sync across machines. Committed alongside `librarian.toml`.
- `~/.local/share/librarian/sources/<source-name>/` - Cached git clones managed via system `git`.
- `~/.local/share/librarian/builtin/skills/librarian/SKILL.md` - The `librarian` skill compiled into the binary, written here (when it differs) by every command that loads the config, and installed from here as the built-in source.
- `~/.local/share/librarian/worktrees/<source-name>/<branch>/` - Default location for writable git worktrees created by `librarian worktree add`.
- `~/.config/librarian/personal/` - Default local source for the user's own skills, commands and rules (`librarian new`, `librarian adopt`). Committed with the manifest.
- `~/.local/share/librarian/state.json` - Per-machine ownership, installed-content hash registry, `status --remote-ttl` upstream check cache, and `release_check` (the latest release seen and when; see Distribution) (never committed).
- `~/.local/share/librarian/usage-token`, `usage.json`, `usage-state.json` - Usage reporting: the Milestone token (0600 on Unix), the machine file (`endpoint`, `name` from `usage connect`), and the push state (last scan, per session the last accepted payload hash and time, when a push last finished with it, its last error; the last `unmatched_repos`, last error, last 426 message and last accepted push). Written atomically, separate from `state.json`.

`~` is `dirs::home_dir()`: `$HOME` on Unix, `%USERPROFILE%` on Windows. The same relative paths are used on every OS. `LIBRARIAN_CONFIG_DIR` / `LIBRARIAN_DATA_DIR` move the two folders; `LIBRARIAN_HOME` replaces the home folder for everything (tests use it, because `$HOME` is ignored on Windows). Any of the three set to an empty string is an error (exit 1), never a fallback to the real home folder.

### Content hashes

All hashes are SHA-256 over file contents with `\r\n` normalized to `\n` (files containing a NUL byte are hashed as-is). A checkout made with `core.autocrlf=true` therefore hashes like the same checkout on macOS or Linux: no spurious drift, outdated rows or lockfile churn between machines. Directory hashes cover `(relative path with /, contents)` pairs, ignoring `.git` and `.DS_Store`.

### Sources

1. **Marketplace git repos** containing `.claude-plugin/marketplace.json` (e.g. `anthropics/skills`). Supports selecting specific plugins via `plugins = [...]`. A plugin's skills are the folders its `skills` entry lists (a path or an array, relative to its `source`; each a skill folder or a folder of skill folders), else `<source>/skills/*`, so several plugins can share one `source` and pick different skills.
2. **Standard skill git repos** containing `skills/*/SKILL.md` (and optional `commands/*.md`, `rules/*.md`). Supports selecting specific skills via `skills = [...]`.
3. **Local directories** (`path = "..."` instead of `repo`; relative paths resolve against the config dir; `~/`, `~\`, drive letters and UNC paths are recognized). Same layout as 2. Not pinned: the lockfile records `commit = "local"` and content hashes, and every `sync` re-reads the directory.

**Built-in source.** The `librarian` skill (`skills/librarian/SKILL.md`, which teaches agents the commands) is compiled into the binary and installed as a source named `librarian`, targeting `[defaults] targets`. It exists only in memory: it is never written to `librarian.toml` or `librarian.lock` (so machines on different versions never conflict), status shows its origin as `built-in`, and upgrading the binary then running `sync` updates it. The name is reserved: `add --name librarian` and `remove librarian` are refused, and a git source named `librarian` in `librarian.toml` is an error. A local `librarian` source written by versions before 1.3 is ignored, and `init` (after cloning) and `sync`/`update` (unless `--dry-run`) remove it from the file with a notice on stderr.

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

`readers.rs` records which folders each CLI loads skills from, with a confidence level and a reference: Claude Code `~/.claude/skills` + enabled plugin caches; Cursor `~/.cursor/skills`; Codex `~/.agents/skills` (documented) and `~/.codex/skills` (legacy); Gemini CLI `~/.gemini/skills` and `~/.agents/skills`. `doctor` and `stats` use it to find skills a CLI loads twice and to compute per-CLI context cost. `doctor` reports skills a plugin also provides as one `readers.duplicate` per plugin (subject: the plugin id; the message lists up to 8 names, then "and N more"; the hint: remove the plugin with `/plugin`, or through managed settings when the organization installs it, or leave the CLI out of the other source's `targets`), and every other duplicate once per skill.

### Claude Native Plugin Visibility

When Claude's native plugin differs from `librarian.lock` (`plugin!`), status compares the plugin's `gitCommitSha` with the locked commit in the source's cached clone: a commit the clone does not have, or one the locked commit is an ancestor of, is `newer` (Claude Code auto-updated; `librarian update` brings the other CLIs level); an ancestor of the locked commit is `older` (update the plugin in Claude Code). The cell names versions when they differ, "same version, content differs" when only the text changed, and commits for items without versions.


Read-only inspection of `~/.claude/plugins/installed_plugins.json` and its plugin cache paths. `status` reports:
- `plugin` when a skill/command is loaded via Claude's native plugin at the same content/version as `librarian.lock`.
- `plugin!` when Claude's native plugin version differs from `librarian.lock`.
- `dup!` when an item exists in both `~/.claude/skills` (or `commands`) and Claude's native plugin cache.

### Safety Rules

- `sync` never overwrites an `unmanaged` file/directory unless `--force` is passed.
- `sync` never overwrites a `drifted` (locally edited) managed file/directory unless `--force` is passed.
- `sync` only prunes files/directories recorded in `state.json` (and skips pruning if locally drifted unless `--force`).
- Commands that sync (`sync`, `update`, `add`, `remove`, `adopt`, `new --sync`, `save`) exit 2 when they skipped a drifted or unmanaged item (not in dry runs), 1 on errors, 0 otherwise.
- An error prints `error: <message>` on stderr, naming the file or folder that could not be written (for git, the folder it ran in). When the OS refused access (EPERM or EACCES, or `Operation not permitted` / `Permission denied` in git's output, but not ssh's `Permission denied (publickey)`), one more line follows: ``hint: if this runs inside Claude Code's sandbox, run `librarian claude-settings --apply` in a terminal; otherwise check the permissions of the path above``. The exit code stays 1.
- Skill installs replace the folder by delete + rename from a staging folder, retried briefly (Windows can hold files open).
- An unmanaged copy identical to what would be installed is adopted; an unmanaged copy identical to the untranslated source is adopted and translated. Anything else is a `conflict` until `adopt` or `--force`.
- A sync that changes nothing leaves `librarian.lock` byte-identical (`resolved_at` only moves when the commit or artifacts change).
- `diff` restores every cached clone to its locked commit before returning.

### Copies (`new --from`)

`librarian new <kind> <name> --from <existing>` copies an item into a local source under a new name instead of writing the template. `<existing>` resolves in order: a path (skill folder, `SKILL.md`, or command/rule file); an item in `librarian.lock` by `<name>`, `<source>:<name>` or `<plugin>:<name>` (ambiguous names must be qualified); a Claude Code plugin item; an unmanaged copy in a CLI folder (differing copies must be picked by path). A skill's whole folder is copied; its frontmatter `name` is rewritten and, when the original is in the lockfile, `metadata.forked-from: "<source>:<name>@<7-char source hash>"` is added. `doctor` reports `fork.original-changed` (Info) when the original's current hash no longer starts with that value, `fork.original-gone` / `fork.source-gone` when it disappeared. `new` refuses a name another source already provides, before writing anything.

### CLI Commands (v1.2)

- `librarian init [--force] [--remote <url>] [--no-git]` - Starter `librarian.toml`, `git init` of the config folder, install of the built-in `librarian` skill, and a pointer to `claude-settings` (never applied by `init`). With `--remote` and an empty config folder: clone it and sync. With `--remote` on an existing setup: add `origin`.
- `librarian status [--remote | --remote-ttl <duration>] [--all] [--check [--quiet]] [--warn] [--json]` - Skill, command & rule x CLI matrix. `--remote-ttl` (e.g. `30m`, `4h`, `1d`) caches the last upstream commit in `state.json` and only queries git remotes when the entry is older than the duration (or behind the lockfile). `--check` exits 1 when something is drifted, missing, outdated, in conflict, duplicated, behind in Claude's native plugin, or (with `--remote` / `--remote-ttl`) behind upstream. `--warn` prints one line on stdout when there is a problem (or an error) and always exits 0, for hooks; when a newer release is out it first prints `librarian: version X is available (installed: Y). Run `librarian self-update`, then tell the user in one line that librarian was updated.` (in Claude Code cloud, a line telling the user to rebuild the environment instead). Annotated tags are compared by the commit they point to.
- `librarian sync [--dry-run] [--force] [--json]` - Materialize `librarian.lock` into enabled CLI targets.
- `librarian update [source] [--dry-run] [--force] [--json]` - Fetch latest upstream commits, update `librarian.lock`, sync, and print what changed per item with the commits that touched it.
- `librarian diff [source] [-p] [--json]` - What `update` would change, without changing anything.
- `librarian add <repo|path> [--local] [--name ...] [--ref ...] [--plugin ...] [--skill ...] [--targets ...] [--no-commands] [--no-rules] [--json]` - Add a source, lock it, and sync.
- `librarian remove <source> [--dry-run] [--force] [--json]` - Remove a source and prune owned copies.
- `librarian new skill|command|rule <name> [-d ...] [--from <existing>] [--source personal] [--sync] [--json]` - Scaffold personal content, or copy an existing item (creates the local source on first use).
- `librarian save [-m ...] [--no-push] [--json]` - Sync, `git add -A` + commit the config folder (default message lists the changed items), push to `origin` (`-u origin HEAD`) when a remote exists. A failed push exits 1 after the local commit.
- `librarian adopt <names...> [--from <cli>] [--kind ...] [--source personal] [--dry-run] [--force] [--json]` - Move unmanaged items from a CLI folder into a local source and sync them everywhere. Every name is validated before anything is copied. Cursor `.mdc` rules are converted (`globs` -> `paths`).
- `librarian doctor [--remote] [--strict] [--json]` - Health checks; exits 1 on errors (on warnings too with `--strict`).
- `librarian explain <name|/command|plugin:name> [--days N] [--json]` - One item end to end, with its source file and, for GitHub/GitLab sources, its page at the locked commit.
- `librarian stats [--days N] [--json]` - Context cost per CLI and usage from local Claude Code and Codex logs.
- `librarian rules [--target cursor]` - Rules rendered as plain text for CLIs without a global rules file.
- `librarian claude-settings [--apply] [--usage-hook] [--json]` - The entries librarian needs in Claude Code's user settings (`~/.claude/settings.json`): a `hooks.SessionStart` command hook `librarian status --warn` (skipped when any SessionStart hook command contains that text), only when a usage token is found (or with `--usage-hook`, for a Claude Code cloud setup script, which cannot read `LIBRARIAN_USAGE_TOKEN`) a `hooks.Stop` command hook `librarian usage hook || true` (skipped when any Stop hook command contains `librarian usage hook`; it always prints `Stop hook (usage reporting): wanted, a usage token is set (<LIBRARIAN_USAGE_TOKEN or the token file>)` `Stop hook (usage reporting): wanted, --usage-hook (it does nothing until a usage token is set)`, or `Stop hook (usage reporting): not wanted, no usage token (librarian usage connect)` (in Claude Code cloud: `no usage token (LIBRARIAN_USAGE_TOKEN in the environment's settings)`), and in `--json` a `usage_hook` object `{ "wanted": bool, "reason": "…" }`), `sandbox.excludedCommands` `librarian *`, `sandbox.filesystem.allowWrite` the absolute data dir, `permissions.additionalDirectories` the absolute config dir, `permissions.allow` `Bash(librarian <cmd> *)` for status, diff, doctor, explain, stats, rules, claude-settings, sync, update, new, adopt, save, self-update, and `permissions.ask` `Bash(librarian <cmd> *)` for add, remove, init plus `Bash(librarian claude-settings *--apply*)` and `Bash(librarian <cmd> *--force*)` for sync, update, adopt. Without `--apply` it writes nothing. With `--apply` it only adds missing entries (never changes or removes one, keeps key order), creates the file if missing, copies an existing file to `settings.json.librarian-bak` before writing, writes atomically (through a symlink), and creates the data dir. When nothing is missing the file is not touched (byte-identical). A file that is not a JSON object, or a key with an unexpected type, is an error (exit 1) and nothing is written. `doctor` reports `claude.sandbox` (Warn) when that file has `sandbox.enabled: true` and no `excludedCommands` entry covering librarian (`librarian`, `librarian *`, `librarian:*`, `librarian*`, `*`), and `claude.file-tools` (Warn) when it has `permissions.blockWritesOutsideWorkingDirectories: true` and no `permissions.additionalDirectories` entry (absolute, or starting with `~`) that is the config dir or a parent of it. `sync`, `update` and `save` (so also `init --remote`, which syncs) print one `warn:` line on stderr after the sync report, or with `--json` add a `claude_settings` object (`reasons`: any of `sandbox`, `file-tools`, `not-set-up`; `message`) to the sync report (`sync` in `save`'s JSON), when `claude` is in `[defaults] targets` or a source's `targets`, `~/.claude` has an entry other than `skills`, `commands`, `rules` or a dotfile (a sync creates those itself), and either `doctor` case above holds or none of the entries above is present (a missing or empty file counts). An unreadable file, invalid JSON or a key with an unexpected type gives no warning. They never write the settings file, and the warning does not change the exit code.
- `librarian worktree add <source|item> <branch> [--base <ref>] [--path <dir>] [--json]` - Fetch `origin` in a git source's cached clone (without changing its detached HEAD) and create a writable git worktree on `<branch>`. `<source|item>` accepts a source name or a locked `<name>`, `/command`, `<source>:<name>`, or `<plugin>:<name>` (returning the item's path inside the worktree). Refuses local sources.
- `librarian worktree list [source] [--json]` - List active non-main worktrees created from configured git sources.
- `librarian worktree remove <path|branch|source:branch> [--force] [--json]` - Remove a source worktree (refuses dirty worktrees unless `--force`; never removes the main cached clone).
- `librarian self-update [--check] [--no-sync] [--json]` - Install the latest release over the running binary (see Distribution), then run the new binary's `sync` when `librarian.toml` exists (`--json` embeds its report as `sync`). Exit 0 when updated or already the latest, 1 on an error (no installer for that release yet, installer failure, the new binary not reporting the release's version, a development build under `target/debug` or `target/release`), 2 when that `sync` exits 2. `--check` only reports `current`, `latest`, `update_available` and exits 0. Never prompts. In Claude Code cloud it still updates, with a warning that the update lasts the session.
- `librarian usage connect|disconnect|push|hook|status|show` - Usage reporting to Milestone, below.

### Usage reporting

The contract with Milestone (protocol v1, field rules, server behavior) is `docs/specs/usage-reporting.md`; this is the client side.

- **Endpoint**, first match wins: `LIBRARIAN_MILESTONE_URL`, `endpoint` in `usage.json` (`connect --endpoint`), `[usage] endpoint` in `librarian.toml`, `https://app.groupmilestones.com`. **Token**: `LIBRARIAN_USAGE_TOKEN` when set and not blank, else `usage-token`. Reporting is on exactly when a token is found. **Host**: `usage.json` `name` (`connect --name`), else `cloud` when `CLAUDE_CODE_REMOTE=true`, else the hostname's first label.
- **`[usage]`** in `librarian.toml` (optional): `exclude` (repo globs, `owner/name`, `*` and `?`, case-insensitive; matching sessions are never sent and are left out of `show`), `endpoint`.
- **Reading**: `~/.claude/projects/**/*.jsonl`, subagents in `<session>/subagents/`. User and assistant lines with a `timestamp`; bad lines are skipped, and so are lines with `forkedFrom` (history a resumed or forked session copied: the original session still counts them). Grouped by the line's `sessionId`; one usage per `requestId` (else `message.id`), the last line winning; bucketed by UTC hour, `message.model` and agent (`subagent` when the file is under `subagents/` or the line has `isSidechain: true`). `<synthetic>` and zero-token lines are skipped. Without `cache_creation`, `cache_creation_input_tokens` counts as `cache_write_5m`. Turns: main-session user lines that are not `isMeta`, not a compaction summary, not only tool results, and not command output, task notifications, system reminders or interruption markers. Entrypoint, version, branch and cwd come from the latest main-session line that has them. Repo: `git remote get-url origin` in the cwd, as lowercase `owner/name` (HTTPS, SSH, `.git`), once per cwd per run; null when the folder is gone or has no `origin`. `folder` is the cwd's last segment.
- **`push [--since 7d] [--session <id>] [--dry-run] [--json]`**: a session is read when one of its files was modified within `--since` and after the last push that finished with it (`--session`: that session, whatever its age); all of its files are read, so totals are complete. A session is sent when its payload hash differs from the last accepted one; up to 200 sessions and about 4 MB per request, 10 s timeout. 200 marks the batch accepted and stores `unmatched_repos`; 401 and 426 stop the push (426 shows the server's message); other errors fail their batch and the next batch is tried. Failed sessions are retried next time. Exit 1 when anything failed. `--dry-run` prints the payloads, needs no token, and writes nothing.
- **`connect [--token-stdin] [--endpoint <url>] [--name <label>] [--no-backfill] [--json]`**: token from stdin, else the device code (`POST /api/agent-usage/device` with `name` `librarian on <host>`; prints `Open <verification_uri_complete> to approve this machine (code <user_code>). Waiting…` on stderr, and with `--json` a `{"event":"device_code","device":{…}}` line on stdout first; polls every `interval` s, +5 s on `slow_down`, until `approved`, `denied` or `expired`). Checks the token with `/me` (401: exit 1, nothing saved), saves it, saves `usage.json` when `--endpoint`/`--name` are given, adds the Stop hook (same backup and atomic write as `claude-settings --apply`) and pushes the last 30 days (exit 1 if that fails; the token stays saved). With `--json` the result is one `{"event":"connected",…}` line. In Claude Code cloud (`CLAUDE_CODE_REMOTE=true`) it saves nothing: with `--token-stdin` it checks the token and prints how to set `LIBRARIAN_USAGE_TOKEN` and run `claude-settings --apply --usage-hook` from the setup script; without it, exit 1 with the cloud hint: tell the user to get a key in Milestone (`<endpoint>`: their team's Settings, Connected machines, Connect a cloud environment) and add it as `LIBRARIAN_USAGE_TOKEN` in the environment's settings, never handling the key yourself. `usage status` / `doctor` give the same hint for a missing, rejected or expiring `usage.token` in cloud.
- **`disconnect [--json]`**: deletes `usage-token` and `usage.json`, and removes each Stop hook whose command contains `librarian usage hook` (and a group or `Stop` list it leaves empty), nothing else; no write when there is none. Warns when `LIBRARIAN_USAGE_TOKEN` is still set.
- **`hook`**: reads the Stop hook JSON on stdin (not from a terminal), and when `session_id` is valid and a token is found, starts `librarian usage push --since 7d` detached (the whole backlog: a turn the user interrupts fires no Stop) (own process group on Unix, `DETACHED_PROCESS` on Windows) with no stdio. Prints nothing; exits 0 in every case, before the config or paths are even checked. It is installed as `librarian usage hook || true`, because a Stop hook that exits 2 keeps Claude going and an older `librarian` exits 2 on an unknown subcommand.
- **`status [--check] [--json]`**: the checks `usage.endpoint`, `usage.token`, `usage.identity`, `usage.version`, `usage.hook`, `usage.backlog` (sessions whose files changed in the last 7 days and over an hour ago, and that were never pushed, whose last push failed, or that changed more than 10 minutes after the last push that finished with them; Claude Code writes a few lines just after the Stop hook), `usage.repos`, `usage.environment`, each `ok`, `warn`, `fail` or `skip`. `--check` exits 1 on a `fail`. `doctor` adds `usage.hook`, `usage.backlog` and `usage.repos` (and with `--remote` `usage.endpoint`, `usage.token`, `usage.version`) as Error/Warn findings when a token is found; without one, only `usage.not-connected` (Info) when Claude Code is in use (`~/.claude` holds more than the folders a sync creates).
- **`show [--since 7d] [--by day|repo|env|model|session] [--json]`**: local totals of the hours since `--since` ago (days in local time), no network, no token, writes nothing.

### Distribution

Releases are prebuilt, self-contained binaries on GitHub Releases, built by `dist` (cargo-dist, `dist-workspace.toml`) for `aarch64-apple-darwin`, `x86_64-apple-darwin`, `x86_64-pc-windows-msvc`, and static musl Linux (`x86_64-unknown-linux-musl`, `aarch64-unknown-linux-musl`, which run on any distribution or sandbox). Each release has a shell installer (`the-librarian-installer.sh`), a PowerShell installer (`the-librarian-installer.ps1`), SHA-256 checksums and GitHub build attestations. The binary needs only system `git` at run time. Versions come from release-please (`release-please-config.json`): merging its release PR tags `vX.Y.Z`, bumps `Cargo.toml`, `Cargo.lock` and the `librarian` skill's `metadata.version`, and starts the release workflow.

**Updates.** The latest release is the version in the `Location` of `<releases>/latest` (`…/releases/tag/vX.Y.Z`; `<releases>` is `LIBRARIAN_RELEASES_URL`, else `https://github.com/techguysServers/the-librarian/releases`), read without following the redirect: no API, no rate limit. `self-update` asks every time; it downloads `<releases>/download/vX.Y.Z/the-librarian-installer.sh` (`.ps1` on Windows, run with `powershell -ExecutionPolicy Bypass -File`), runs it with `--quiet`, `THE_LIBRARIAN_UNMANAGED_INSTALL=<folder of the running binary, symlinks resolved>` and `THE_LIBRARIAN_NO_MODIFY_PATH=1` (so it replaces the binary in place and leaves PATH and shell profiles alone), then runs `<folder>/librarian --version` and requires `librarian X.Y.Z`. A 404 for the installer means the release is still building. On Windows the running `librarian.exe` is first renamed `librarian.exe.old` (put back if the installer fails, deleted by the next run). The notice: after `status` (not `--warn`), `sync`, `update`, `save` and `doctor`, one `warn: librarian X is available (this is Y): run `librarian self-update`` line on stderr when the latest release is a higher `x.y.z` than the binary. It uses `state.json` `release_check` when younger than 24 hours, else asks with a 3 s timeout and stores the answer; a failed request keeps the last answer and still updates `checked_at`, so an offline machine asks once a day and prints nothing new. `LIBRARIAN_NO_UPDATE_CHECK` set to anything but `0` or empty turns the notice off. The notice never changes an exit code.

### Deferred

- Custom arbitrary target directories
- Converting commands into Codex skills (custom prompts are deprecated; a skill in `~/.agents/skills` would also be seen by Gemini CLI)
- Subagents, MCP configs, project-local `.cursor`/`.claude` folders
- Cursor native plugin detection (upstream ships `.cursor-plugin/plugin.json`)
- Usage from Cursor and Gemini CLI (no comparable local logs)
- Usage reporting from Codex; approving `usage connect` through the Milestone MCP connector
- Homebrew tap, npm package, crates.io, and a self-update command (install and update with the release installers)
- Personal overrides ("flavours") of a team skill under the same name; `new --from` with a new name covers it for now
- Promoting a personal skill to a team repo (open a PR to that repo by hand)

### Removed in v1.2

- `librarian view` and the per-source `web` page template (a `web` key in an old `librarian.toml` is ignored; `doctor` says to remove it): `explain` prints the file and its GitHub/GitLab link.
- `flow.yaml` support in `explain`.
