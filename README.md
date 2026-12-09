# The Librarian

`librarian` is a Rust CLI for managing your AI agent skills (`SKILL.md`), slash commands and
rules. It installs them into Claude Code and Cursor (also Codex and Gemini CLI) from one
git-backed manifest, and works the same on macOS, Linux and Windows.

Skills can come from anywhere:
- a marketplace repo (such as `anthropics/skills`, or your team's own)
- any other git repo, or just one skill out of it
- a local folder
- your own skills, kept in a private git repo that follows you to every machine

`librarian` also shows versions, drift and duplicates, checks skills against each CLI's limits,
measures their context cost, and tells you which ones you actually use.

## Install

You need **git**. `librarian` is one self-contained binary; the `librarian` skill that teaches
agents its commands is inside it.

**macOS / Linux**

```bash
curl --proto '=https' --tlsv1.2 -LsSf https://github.com/techguysServers/the-librarian/releases/latest/download/the-librarian-installer.sh | sh
librarian --version
```

**Windows (PowerShell)**

```powershell
powershell -ExecutionPolicy Bypass -c "irm https://github.com/techguysServers/the-librarian/releases/latest/download/the-librarian-installer.ps1 | iex"
librarian --version
```

The installer puts `librarian` in `~/.cargo/bin` (`%USERPROFILE%\.cargo\bin` on Windows) and adds
that folder to your PATH; open a new terminal if `librarian` is not found. To update, run the same
command again, then `librarian sync` (it also updates the `librarian` skill). Each release lists
its binaries on the [releases page](https://github.com/techguysServers/the-librarian/releases),
with checksums and a build attestation (see [SECURITY.md](SECURITY.md)).

From source instead (Rust 1.85 or newer): `cargo install --git https://github.com/techguysServers/the-librarian`.

## Quick start

```bash
librarian init                                   # config folder, its git repo, the librarian skill
librarian add anthropics/skills --name anthropic --plugin example-skills
librarian new skill deploy-notes -d "Write deploy notes from the git log. Use when asked for release notes." --sync
librarian save                                   # commit your config (and push it, once it has a remote)
```

Using Claude Code? Run `librarian claude-settings --apply` once. It adds a hook that warns at
session start when a skill is out of date, and lets agents run librarian under Claude Code's Bash
sandbox. Until you do, `sync`, `update` and `save` remind you with one `warn:` line. See
[Claude Code settings](#claude-code-settings).

`librarian` installs into every CLI, Claude Code included. If Claude Code also loads the same
skills as a native plugin, `status` shows `dup!`: uninstall the plugin in Claude Code, or keep
Claude out of that source (`--targets cursor,codex,gemini`).

## Working with an agent

Once `init` has run, every agent has the `librarian` skill. You can ask things like "make me a
skill that writes deploy notes", "copy the team's `pr` skill and make it shorter", or "why isn't
my skill loading?". The agent then runs this loop:

| Step | Command |
|---|---|
| Create from a template | `librarian new skill <name> -d "<what it does and when to use it>" --sync` |
| Or start from a copy of an existing skill | `librarian new skill <new-name> --from <existing> --sync` |
| Edit | the file printed by `new`, under `~/.config/librarian/personal/` (never the installed copies) |
| Install the edit everywhere | `librarian sync` |
| Check it | `librarian doctor` (spec, size, description, broken references) |
| Save it | `librarian save -m "<message>"`: sync, commit and push the config repo |

All commands work without prompts. Most take `--json`, and the exit codes are listed under
[Exit codes](#exit-codes).

## Your own skills, commands and rules

Your content lives in the `personal` source next to the manifest:

```
~/.config/librarian/personal/
  skills/<name>/SKILL.md    # plus any reference files or scripts
  commands/<name>.md        # Claude-style slash command; $ARGUMENTS works everywhere
  rules/<name>.md           # always-on instruction; optional `paths:` to scope it
```

- **New:** `librarian new skill|command|rule <name> [-d "..."] [--sync]` writes a valid template.
  `doctor` flags a template whose description still says `TODO`.
- **Copy and change:** `librarian new skill <new-name> --from <existing>` copies a skill with its
  reference files and gives it the new name. The original stays installed next to it.
  - `<existing>` can be:
    - a name: `pr`
    - `<source>:<name>`: `techguys:pr`
    - `<plugin>:<name>`: `engineering:pr`
    - a Claude plugin skill
    - a hand-made copy in a CLI folder
    - a path to a skill folder
  - A copy of a skill from one of your sources records `metadata.forked-from` in its frontmatter.
    `librarian doctor` then tells you when the original changes upstream, and where to compare.
- **Experiment:** edit the file and run `librarian sync`, and the change is live in every CLI.
  Claude Code picks up skill changes without a restart.
  - The git history of your config repo is the undo button.
  - To delete an experiment, delete its folder and run `librarian sync`: the installed copies are
    removed.
- **Take over what you already have:** `librarian adopt <names...> [--from <cli>] [--kind
  skill|command|rule]` copies a hand-made Cursor skill, or `~/.cursor/rules/*.mdc` rules, into
  `personal/` and installs it everywhere.
  - Identical copies become managed. Differing ones are left alone unless you pass `--force`.
- **Names:** lowercase letters, digits and single hyphens, at most 64 characters, the same as the
  folder name. Two sources cannot install the same name, so a copy of a team skill needs a new
  name.
- **Edited an installed copy by mistake?** `sync` will not overwrite it (it exits 2). `doctor`
  gives the exact command to keep your edit as your own skill:
  `librarian new skill <name>-custom --from <installed path>`. After that, `librarian sync
  --force` restores the original.

## Sources

```bash
librarian add anthropics/skills --name anthropic --plugin example-skills,document-skills
librarian add someone/their-skills --skill one-skill,another     # only some skills from a repo
librarian add https://gitlab.com/org/skills.git --targets cursor  # any git URL, only for Cursor
librarian add ~/code/my-skills --local                            # a folder, read as-is (not pinned)
librarian remove their-skills                                     # remove a source and its installs
```

- Git sources are pinned in `librarian.lock`. `librarian diff` shows what upstream changed, and
  `librarian update [source]` installs it.
- A source is a marketplace repo (`.claude-plugin/marketplace.json`, filter with `--plugin`) or a
  repo or folder with `skills/*/SKILL.md`, `commands/*.md` and `rules/*.md` (filter with `--skill`).
- Local paths work in any form: `~/x`, `./x`, `/abs/x`, `C:\Users\me\x`, `~\x`.

## Your config on every machine

`~/.config/librarian` (manifest, lockfile and `personal/`) is a git repo. Back it up to a private
repo once:

```bash
librarian init --remote git@github.com:<you>/librarian-config.git
librarian save
```

On another computer, after installing `librarian`:

```bash
librarian init --remote git@github.com:<you>/librarian-config.git
```

This clones your config and installs everything in it, so a different user name or OS doesn't
matter. Line endings
are normalized (`.gitattributes`, and hashing ignores CRLF vs LF), so a Windows checkout never
shows as changed.

A sync that changes nothing leaves `librarian.lock` byte-identical, so machines don't produce
spurious diffs. The `librarian` skill comes from the binary and is never written to
`librarian.toml` or `librarian.lock`, so machines on different versions don't conflict.

## Install anywhere: cloud sessions, CI, agent sandboxes

The same three steps work on any machine that has `git` and `curl`, with no prompts:

```bash
# 1. librarian
curl --proto '=https' --tlsv1.2 -LsSf https://github.com/techguysServers/the-librarian/releases/latest/download/the-librarian-installer.sh | sh
export PATH="$HOME/.cargo/bin:$PATH"

# 2. Only if your config repo or a source is private: let git read GitHub with $GH_TOKEN.
#    The token is read when git needs it; it is never written to a file or a remote URL.
git config --global credential.https://github.com.helper '!f() { test "$1" = get && printf "username=x-access-token\npassword=%s\n" "$GH_TOKEN"; }; f'

# 3. Your config, and everything in it
librarian init --remote https://github.com/<you>/librarian-config.git && librarian sync
```

- Use the `https://` URL of your config repo: sandboxes have no SSH key.
- `GH_TOKEN` should be a fine-grained token with read-only **Contents** access to your config repo
  and to the private repos it lists. Store it as a secret of the environment, never in a file.
- `librarian` hides `user:token@` in any git error it prints.
- No home folder, or a read-only one? Point `LIBRARIAN_HOME` at a writable folder.

**Claude Code cloud sessions** (claude.ai/code): in the cloud environment's settings, paste the three
steps into the setup script and add `GH_TOKEN` to its environment variables. The default network
level allows `github.com`; if the download fails, also allow `objects.githubusercontent.com` and
`release-assets.githubusercontent.com`, where GitHub serves release files. The environment caches
the setup result, so new sessions start with the skills from when it was built; change the setup
script to rebuild it.

**CI** (GitHub Actions and others): run the same steps with `GH_TOKEN` from a secret.

## Health and understanding

| Command | What it tells you |
|---|---|
| `librarian status [--all] [--remote \| --remote-ttl 4h]` | Matrix of every skill, command and rule per CLI: `ok`, `outdated`, `drifted`, `missing`, `conflict`, `plugin`/`plugin!`, `dup!`, `manual`. `plugin!` says whether Claude's native plugin is `newer` (run `librarian update`) or `older` (update it in Claude Code) than your lockfile. `--remote-ttl` reuses a cached upstream check from `state.json` until it expires |
| `librarian status --check [--quiet]` | Same, but exits 1 when something needs attention (for scripts and CI) |
| `librarian status --warn [--remote-ttl 4h]` | One line when something needs attention, nothing otherwise, always exits 0 (for hooks) |
| `librarian worktree add <source\|item> <branch>` | Create a writable git worktree from any git source (or a skill/command/rule in it) without disturbing the pinned cache. Also `worktree list` and `worktree remove` |
| `librarian doctor [--strict]` | Unknown keys in `librarian.toml`, spec violations, oversized skills, `TODO` descriptions, references to skills that are not installed, a CLI loading the same skill twice, drift, copies whose original changed, plugin lag, ignored rule files, context cost, Claude Code settings that block librarian (Bash sandbox, file writes) |
| `librarian explain <name>` | One item: source, version, its web page and source file, size, listing cost, where it is installed, what references it, how often it was used |
| `librarian stats [--days 30]` | Context each CLI pays before you type, usage per skill and command, never-used skills, skills you used that were removed upstream |
| `librarian diff [-p]` | What `update` would bring: added, removed and changed items with the commits that touched them |
| `librarian claude-settings [--apply]` | The Claude Code settings librarian needs; `--apply` adds the missing ones. See [Claude Code settings](#claude-code-settings) |

Usage comes from local logs only: Claude Code transcripts in `~/.claude/projects` and Codex
sessions in `~/.codex/sessions`. Cursor and Gemini CLI keep no comparable logs. Nothing is sent
anywhere.

### Exit codes

| Code | Meaning |
|---|---|
| 0 | Done |
| 1 | Error. Also: `status --check` found a problem, `doctor` found an error (with `--strict`, a warning) |
| 2 | `sync`, `update`, `add`, `remove`, `adopt`, `new --sync` or `save` finished but left something alone: an edited or unmanaged copy. `librarian doctor` says how to resolve it |

`--json` works on every command except `init` and `rules`.

### Claude Code settings

`librarian claude-settings` shows what librarian needs in Claude Code's user settings,
`~/.claude/settings.json` (`%USERPROFILE%\.claude\settings.json` on Windows), and changes
nothing. `librarian claude-settings --apply` adds what is missing:

| Key | Adds | Why |
|---|---|---|
| `hooks.SessionStart` | `librarian status --warn` (skipped if a hook already runs it) | one warning at session start when something is stale |
| `sandbox.excludedCommands` | `librarian *` | under the Bash sandbox, `sync`, `update` and `save` must write into `~/.claude/skills` and the like, which Claude Code always write-protects |
| `sandbox.filesystem.allowWrite` | the data folder (`~/.local/share/librarian`) | `diff` and `status --remote` keep their git cache there |
| `permissions.additionalDirectories` | the config folder (`~/.config/librarian`) | agents edit personal skills there with Claude Code's file tools, which `blockWritesOutsideWorkingDirectories` otherwise refuses outside the session's folder |
| `permissions.allow` | `Bash(librarian <cmd> *)` for `status`, `diff`, `doctor`, `explain`, `stats`, `rules`, `claude-settings`, `sync`, `update`, `new`, `adopt`, `save` | no prompt for the everyday commands |
| `permissions.ask` | `Bash(librarian add *)`, `Bash(librarian remove *)`, `Bash(librarian init *)`, `Bash(librarian claude-settings *--apply*)`, and `Bash(librarian <cmd> *--force*)` for `sync`, `update`, `adopt` | these change your sources or overwrite edits, so Claude Code asks first. Ask rules win over allow rules |

It only adds entries: existing ones are never changed or removed, and a second run leaves the file
byte-identical. It creates the file if it is missing, refuses a file that is not valid JSON (exit 1,
nothing written), and copies the old file to `settings.json.librarian-bak` before writing. Claude
Code cannot change its own settings from inside the sandbox, so run `--apply` yourself in a
terminal (or approve the prompt). `librarian doctor` warns when the sandbox is on and does not
exclude librarian, and when file writes outside the working folders are blocked and the config
folder is not listed. Until then, a write the sandbox blocks fails with exit code 1 and an error
that names the path, followed by a `hint:` line that points at `librarian claude-settings --apply`.

`sync`, `update` and `save` print one `warn:` line pointing at `--apply` when Claude is a target,
Claude Code is in use (`~/.claude` holds more than the `skills`, `commands` and `rules` folders
librarian creates), and its settings either block librarian (one of the two `doctor` cases) or
hold none of the entries above (a missing file counts). If you applied once and then removed an
entry, you are not reminded. With `--json` the warning is a `claude_settings` field instead
(`reasons`: `sandbox`, `file-tools`, `not-set-up`; and the `message`), under `sync` for `save`.
These commands never write the settings file, and the warning does not change their exit code.

The hook checks only local state, so it is instant. To also check upstream for new commits without
hitting the network on every session start, change it to `librarian status --warn --remote-ttl 4h`
(caches the upstream commit in `state.json` for 4 hours; `--remote` checks every time). Cursor has
no equivalent hook, so run `librarian doctor` there.

### Limits `doctor` checks, and where they come from

| Check | Limit | Source |
|---|---|---|
| `name` | 1-64 chars, lowercase letters, digits, single hyphens, equal to the folder name | [Agent Skills spec](https://agentskills.io/specification) |
| `description` | required, at most 1,024 chars | [Agent Skills spec](https://agentskills.io/specification) |
| `description` + `when_to_use` | Claude Code cuts each entry at 1,536 chars in its skill listing | [Claude Code skills](https://code.claude.com/docs/en/skills) |
| Skill listing | Claude Code reserves 1% of the context window by default; beyond it, descriptions of the least-used skills are dropped | [Claude Code skills](https://code.claude.com/docs/en/skills) |
| `SKILL.md` length | keep the body under 500 lines; move details to files read on demand | [Anthropic skill authoring best practices](https://platform.claude.com/docs/en/agents-and-tools/agent-skills/best-practices) |

Token figures are estimates, at about 4 characters per token. Each CLI pays for a skill in three
ways:
- **The listing** (name and description): paid in every session.
- **The `SKILL.md` body:** paid only when the skill triggers.
- **Reference files:** paid only when read.

## Rules and Cursor

Cursor does not load `~/.cursor/rules` globally. Its global rules live in Settings > Rules >
User Rules, which no file controls. `librarian doctor` lists rule files there that are not
applied anywhere. To fix them:

```bash
librarian adopt no-em-dash avoid-speculative-overengineering --kind rule --from cursor
librarian rules > cursor-rules.txt   # then paste the text into Cursor Settings > Rules > User Rules
```

To copy it straight to the clipboard instead, use `librarian rules | pbcopy` on macOS,
`librarian rules | Set-Clipboard` in PowerShell, or `librarian rules | xclip -selection clipboard`
on Linux.

The rules then reach Claude Code (`~/.claude/rules/`), Codex (`~/.codex/AGENTS.md`) and Gemini
CLI (`~/.gemini/GEMINI.md`). A rule about one project belongs in that project's `.cursor/rules/`
(which Cursor does load), not in your personal rules.

## Where things are installed

`~` is your home folder: `$HOME` on macOS and Linux, `%USERPROFILE%` on Windows. All installs are
real copies, never symlinks.

| Target | Skills | Commands | Rules |
|---|---|---|---|
| `claude` | `~/.claude/skills/<name>/` | `~/.claude/commands/<name>.md` | `~/.claude/rules/<name>.md` |
| `cursor` | `~/.cursor/skills/<name>/` | `~/.cursor/skills/<name>/SKILL.md` (`disable-model-invocation: true`) | none: `librarian rules` prints them for Settings > Rules > User Rules |
| `codex` | `~/.agents/skills/<name>/` (shared with `agents`) | `~/.codex/prompts/<name>.md` (deprecated by Codex) | managed block in `~/.codex/AGENTS.md` |
| `gemini` | `~/.gemini/skills/<name>/` | `~/.gemini/commands/<name>.toml` | managed block in `~/.gemini/GEMINI.md` |
| `agents` | `~/.agents/skills/<name>/` | none | none |

Codex and Gemini CLI both read `~/.agents/skills`:
- Codex reads personal skills from there ([docs](https://developers.openai.com/codex/skills)), so
  the `codex` and `agents` targets share one copy.
  - Installs made by earlier versions in `~/.codex/skills` are moved on the next `sync`.
  - Skills you put in `~/.codex/skills` yourself are left alone. `doctor` lists them, and
    `librarian adopt <names...> --from codex` takes them over.
- Gemini CLI prefers `~/.agents/skills` over `~/.gemini/skills` when both have a skill, so the two
  identical copies cost nothing.

Codex has deprecated custom prompts in favor of skills
([docs](https://developers.openai.com/codex/custom-prompts)). Commands are still written to
`~/.codex/prompts` for versions that load them.

Managed blocks sit between `<!-- librarian:begin -->` and `<!-- librarian:end -->`, and text
outside them is never touched. Installed copies have no plugin namespace, so plugin references
(`engineering:linear`, `/engineering:review`) are flattened in prose markdown. Files under a
`templates/` folder are copied byte for byte.

## Files

| Path | What it holds |
|---|---|
| `~/.config/librarian/librarian.toml` | sources and target CLIs (committed). Commands that change it keep your comments and formatting. A key it does not know (a typo such as `plugin` for `plugins`) is ignored with a warning that names the likely key |
| `~/.config/librarian/librarian.lock` | pinned commits, versions and content hashes (committed) |
| `~/.config/librarian/personal/` | your own skills, commands and rules (committed) |
| `~/.local/share/librarian/sources/` | cached git clones (not committed) |
| `~/.local/share/librarian/builtin/` | this binary's `librarian` skill, installed like a source (not committed) |
| `~/.local/share/librarian/worktrees/` | writable git worktrees created by `librarian worktree add` (not committed) |
| `~/.local/share/librarian/state.json` | what this machine installed, with hashes and `--remote-ttl` cache (not committed) |

The same paths are used on Windows, under `%USERPROFILE%`. Environment variables:
- `LIBRARIAN_CONFIG_DIR` and `LIBRARIAN_DATA_DIR` move the two folders.
- `LIBRARIAN_HOME` replaces the home folder for everything, CLI folders included. It is meant for
  tests and sandboxes.
- A variable that is set but empty is an error (exit 1), so a failed `$(mktemp -d)` never falls
  back to your real home folder.

## Developing

See [AGENTS.md](AGENTS.md). In short: `cargo test` and `cargo clippy --all-targets -- -D
warnings`. CI runs both on macOS, Linux and Windows. The `librarian` skill
(`skills/librarian/SKILL.md`) is compiled into the binary: after editing it, `cargo install
--path .` and `librarian sync` to try it.

Releases are automatic: merging to `main` keeps a "release" pull request up to date from the
conventional commit messages (`feat:`, `fix:`); merging that pull request tags the version, and
the release workflow publishes binaries and installers for every OS.
