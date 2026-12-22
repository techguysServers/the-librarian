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
measures their context cost, and tells you which ones you actually use. If your team uses
Milestone, it can also report how many tokens Claude Code spends, per person, environment and
repo ([Usage reporting](#usage-reporting-milestone)).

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
that folder to your PATH; open a new terminal if `librarian` is not found. `librarian init` then
turns on [background updates](#always-up-to-date-in-the-background): from there librarian and your
skills stay current with nobody running anything. Each release lists
its binaries on the [releases page](https://github.com/techguysServers/the-librarian/releases),
with checksums and a build attestation (see [SECURITY.md](SECURITY.md)).

From source instead (Rust 1.89 or newer): `cargo install --git https://github.com/techguysServers/the-librarian`.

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

`librarian` installs into every CLI, Claude Code included. When Claude Code already loads a
plugin natively (one your organization installs, for example), `sync` installs no Claude copy of
that plugin's skills and commands, and `status` shows them as `plugin`. Where it is not installed,
as in Claude Code cloud, where organization plugins do not load, Claude gets the copies. So one
config works in both places.

## Always up to date, in the background

After `librarian init`, a short job runs at login and every 30 minutes. Each run:

1. updates librarian to the latest release, and lets the new version do the rest. A release that
   does not start is undone;
2. pulls your config repo, so skills saved on another machine arrive. Your uncommitted edits are
   never touched, committed or pushed: `librarian save` stays yours to run;
3. installs the latest skills from your sources, as `librarian update` does. A copy you edited is
   left alone;
4. puts back librarian's SessionStart hook, and its Stop hook when a usage token is saved, if they
   went missing from `~/.claude/settings.json` (only when Claude Code is in use);
5. sends usage that has not reached Milestone, when this machine is connected.

| Where | What starts it |
|---|---|
| macOS | launchd: `~/Library/LaunchAgents/com.github.techguysservers.librarian.plist` |
| Linux | a systemd user timer: `~/.config/systemd/user/librarian-background.timer` |
| Windows, and Linux without systemd | the Claude Code hooks, at most every 30 minutes while you use it |
| Claude Code cloud | each session's start, then the Stop hook at most every 30 minutes (it updates librarian and sends usage; the session keeps the skills it started with until `librarian pull`) |

```bash
librarian background status   # is it on, and how did the last run go?
librarian background run      # do one run now
librarian background off      # stop, and stay off until `librarian background on`
```

On a machine set up before this existed, the next `librarian sync` turns it on once and says so, and
`self-update` runs one. The SessionStart hook does it too. It is never turned on by itself in CI, with `LIBRARIAN_HOME` set, or after `off` or `init
--no-background`. The hook also puts a missing service back, and starts a run when the service has
not for an hour. A run that fails is tried again 30 minutes later; when every run has failed for a
day, the hook tells your agent why, and `librarian doctor` does too. The log is
`~/.local/share/librarian/background.log`.

The service keeps the `PATH`, proxy and `LIBRARIAN_*` settings of the terminal that turned it on:
run `librarian background on` again after changing them. A usage token is never written there, so
with only `LIBRARIAN_USAGE_TOKEN` set in your shell the Stop hook alone sends usage. On macOS the
job leaves sessions in Documents, Desktop, Downloads, cloud drives and other volumes to the Stop
hook, because macOS would ask you for access after every update.

With `LIBRARIAN_NO_UPDATE_CHECK=1` runs skip step 1. To update by hand, `librarian self-update`
installs the latest release over this one, wherever it lives, then runs `librarian sync`. While
background updates are off or failing, `status`, `sync`, `update`, `save` and `doctor` print
`warn: librarian X is available` once a newer one is out, and the SessionStart hook tells your
agent.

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
| Get what was saved on another machine | `librarian pull`: bring the config repo up to date with its remote, then sync |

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
librarian add milestone                                           # the skills your team's Milestone serves
librarian remove their-skills                                     # remove a source and its installs
```

- Git sources are pinned in `librarian.lock`. `librarian diff` shows what upstream changed, and
  `librarian update [source]` installs it.
- A source is a marketplace repo (`.claude-plugin/marketplace.json`, filter with `--plugin`) or a
  repo or folder with `skills/*/SKILL.md`, `commands/*.md` and `rules/*.md` (filter with `--skill`).
- `milestone` needs no GitHub account or token: sign in once with `librarian usage connect`. Only
  the current version is served, so a machine that never had the locked one installs the current
  one, and there are no worktrees or commit messages for it. Items your Claude Code plugins
  already provide are still left to them.
- When a skill and a command have the same name, Cursor gets only the skill (both would use one
  folder there), and librarian says so. The other CLIs get both. When two
  plugins of one source have an item with the same name, the first plugin's is installed.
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

## Shift left: corrections that stay fixed

When you correct an agent, or a tool or doc costs it retries, the fix should outlive the chat. A
**papercut** is one markdown file in `~/papercuts/` about one such problem, and it can only be
closed by saying what it became. Prefer them in this order:

| Outcome | Use it when | Needs |
|---|---|---|
| `check` | a test, lint rule or CI step can fail when the problem comes back | `--link` to it |
| `rule` | it is a fact the agent cannot know and no check can hold: a line in the repo's instructions or a skill | `--why` it cannot be a check |
| `drop` | neither is worth it | `--why` |

```bash
librarian papercut add "sync exits 0 when the clone fails" --target librarian --happened "exit code 0, no skills"
librarian papercut list                                    # open ones, most often seen first
librarian papercut seen sync-exits-0-when-the-clone-fails  # it happened again
librarian papercut close sync-exits-0-when-the-clone-fails --as check --link https://github.com/o/r/pull/12
librarian report                                           # what became of them, as markdown
```

Adding a title that is already on file counts one more sighting. A closed papercut that is seen
again is opened again, and `list` and `report` say it came back: the check or rule did not hold.
Files written by hand work too, as long as their frontmatter has a `title`.

The files stay on your machine. `add` replaces your home folder with `~` and removes credentials
from URLs, but it cannot recognize every secret, so read a papercut before you share it. In Claude
Code cloud the folder disappears with the container, and `add` and `seen` say so: file the problem
in your issue tracker too.

`librarian report` prints a summary to paste into an issue or a project update: papercuts logged in
the last week, what the closed ones became, what is still open, and the skills this machine has not
used in 60 days. Claude Code deletes old transcripts (after 30 days unless you change
`cleanupPeriodDays`), so the report says how far back its logs go.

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
- Behind a proxy that re-signs HTTPS? `librarian` trusts the certificates in the file
  `SSL_CERT_FILE` names. Claude Code cloud sets it for you.
- No home folder, or a read-only one? Point `LIBRARIAN_HOME` at a writable folder.

**Claude Code cloud sessions** (claude.ai/code): the environment's setup script runs once per
build, is cached, and cannot read the environment's variables; the container is thrown away after
each session. So the setup script only installs librarian and hands over to it:

```bash
set -o pipefail
curl -LsSf https://github.com/techguysServers/the-librarian/releases/latest/download/the-librarian-installer.sh | sh || cargo install the-librarian --locked
"$HOME/.cargo/bin/librarian" cloud setup --remote https://github.com/<you>/librarian-config.git
```

The installer downloads a prebuilt binary in about 2 seconds. `cargo install` is the way out for a
session whose GitHub proxy refuses the download (it has, for repos not attached to the session): it
builds from crates.io, in about 40 seconds.

**Without a config repo**, leave `--remote` out: sessions get the skills your team's Milestone
serves (one `milestone` source), and need no GitHub token, only the Milestone key below.

**A repo's own packages** go in `scripts/cloud-setup.sh` in that repo, not in the setup script:

```bash
#!/bin/bash
set -e
npm ci
```

`cloud setup` runs that script in the current repo, or in each repo directly in the current folder
(where a session with several repos starts), all at the same time, from the repo's root. So keep it
the last line, and don't `cd` before it. A script that fails is a warning, and the session tries it
again. Claude Code caches the result for about two days and does not rebuild it when a repo
changes, so each session compares the script and the repo's tracked lockfiles with the last
successful run; when they differ it runs the script again in the background and tells the agent
which file to watch before it builds. The scripts don't see librarian's tokens. To run them
yourself: `librarian cloud repos`.

With `--remote`, add `LIBRARIAN_GITHUB_TOKEN` (the token above; `--token-env` picks another name) to the
environment variables. `cloud setup` links librarian into `/usr/local/bin` (`--link-dir`), makes
`librarian cloud session --remote <url>` the first SessionStart hook (replacing the older
`librarian-bootstrap` hook) and applies `claude-settings --apply --usage-hook`. Each session,
`cloud session`:

1. updates librarian to the latest release (the prebuilt one from GitHub, or crates.io and
   `cargo install` when GitHub refuses), then lets the new binary do the rest, so a new release reaches the environment without editing
   or rebuilding it. A release made during the session arrives with the Stop hook;
2. gives the token to the config repo and to each `https://github.com/` source in its
   librarian.toml, one git credential helper per exact repo (never the whole owner, so the
   session's own access to its attached repos is untouched);
3. clones the config, or pulls it when the environment's cache already has a copy (a failed pull
   is logged and the copy is synced as it is; without `--remote`, it writes a config with one
   `milestone` source), and runs `librarian update`: team sources move to
   their latest commit, so a skill the team published today is in today's sessions, even if
   nobody has run `librarian update` on a laptop since. It prints `librarian: skills synced` (or
   `librarian: updated X -> Y, skills synced`) and a line telling the session's agent that skills
   saved or published after the session started arrive with `librarian pull` (which in the cloud
   also moves team sources to their latest commit), followed by any `librarian status --warn`
   line. On a failure it prints `librarian: setup failed (<reason>), see <data
   folder>/cloud-session.log`. It always exits 0;
4. with a usage token, reports how it went to Milestone ([Usage reporting](#usage-reporting-milestone)),
   so a broken environment shows without opening a session in it.
5. runs the `scripts/cloud-setup.sh` of each repo that changed, in the background (above).

With limited network access, keep **Allow package managers** checked (crates.io) and add
`app.groupmilestones.com` for usage reporting and a `milestone` source.

To report token usage and session health from cloud sessions too, get a key in Milestone (your
team's Settings, Librarian, **Connect**). Anyone who uses the environment can read its variables, so
save the key as a network secret instead, where the environment has them: host
`app.groupmilestones.com`, header `Authorization`, prefix `Bearer`. Claude Code adds it to the
requests and the session never sees it. Then set `LIBRARIAN_USAGE_TOKEN` to any placeholder, such as
`mlst_network-secret`, which turns reporting on. `cloud setup` already added the Stop hook; it does nothing in a session
without the token (see [Usage reporting](#usage-reporting-milestone)). A `milestone` source needs the
same, with a key that includes the team's skills. Sessions report as host
`cloud`. In a cloud session, `librarian usage status` and `usage connect` give these steps when the
token is missing.

**CI** (GitHub Actions and others): run the same steps with `GH_TOKEN` from a secret.

## Health and understanding

| Command | What it tells you |
|---|---|
| `librarian status [--all] [--remote \| --remote-ttl 4h]` | Matrix of every skill, command and rule per CLI: `ok`, `outdated`, `drifted`, `missing`, `conflict`, `plugin`/`plugin!`, `dup!`, `manual`. `plugin!` says whether Claude's native plugin is `newer` (run `librarian update`) or `older` (update it in Claude Code) than your lockfile, or `from <repo>` when it comes from another repo than your source (nothing to run: each follows its own). `--remote-ttl` reuses a cached upstream check from `state.json` until it expires |
| `librarian status --check [--quiet]` | Same, but exits 1 when something needs attention (for scripts and CI) |
| `librarian status --warn [--remote-ttl 4h]` | One line when something needs attention, nothing otherwise, always exits 0 (for hooks). A newer librarian release gets its own line first, telling the agent to run `librarian self-update`; team sources with new or changed skills (checked once a day) get the next, telling it to run `librarian update` |
| `librarian worktree add <source\|item> <branch>` | Create a writable git worktree from any git source (or a skill/command/rule in it) without disturbing the pinned cache. Also `worktree list` and `worktree remove` |
| `librarian doctor [--strict]` | Unknown keys in `librarian.toml`, spec violations, oversized skills, `TODO` descriptions, references to skills that are not installed, a CLI loading the same skill twice (one warning per plugin that duplicates skills, listing them), drift, copies whose original changed, plugin lag, ignored rule files, context cost, Claude Code settings that block librarian (Bash sandbox, file writes), usage reporting (offline checks; `--remote` adds the network ones) |
| `librarian explain <name>` | One item: source, version, its web page and source file, size, listing cost, where it is installed, what references it, how often it was used |
| `librarian stats [--days 30]` | Context each CLI pays before you type, usage per skill and command, never-used skills, skills you used that were removed upstream |
| `librarian papercut add\|list\|seen\|close` | Problems to fix for good, and what each became. See [Shift left](#shift-left-corrections-that-stay-fixed) |
| `librarian report [--since 7d] [--unused-days 60]` | Markdown summary to post: papercuts and their outcomes, skills unused on this machine |
| `librarian diff [-p]` | What `update` would bring: added, removed and changed items with the commits that touched them |
| `librarian claude-settings [--apply] [--usage-hook]` | The Claude Code settings librarian needs; `--apply` adds the missing ones. `--usage-hook` wants the usage Stop hook even without a token (for a cloud setup script). See [Claude Code settings](#claude-code-settings) |
| `librarian self-update [--check] [--no-sync]` | Install the latest release over this binary, check its version, then `sync` with it (skipped without a `librarian.toml`). `--check` only compares versions. A development build under `target/` is refused |
| `librarian background on\|off\|status\|run` | Keep librarian and the skills up to date with nobody asking. `status --check` exits 1 when it is off, not installed or failing for over a day. See [In the background](#always-up-to-date-in-the-background) |
| `librarian cloud setup [--remote <url>] [--token-env <name>] [--link-dir <dir>] [--json]` | For a Claude Code cloud environment's setup script: link librarian where hooks find it and add the `librarian cloud session` SessionStart hook and the usage Stop hook, then run each repo's `scripts/cloud-setup.sh`. See [cloud sessions](#install-anywhere-cloud-sessions-ci-agent-sandboxes) |
| `librarian cloud session [--remote <url>] [--token-env <name>]` | The SessionStart hook: update librarian, give the token to the config and source repos, clone or pull the config (without `--remote`: the skills Milestone serves), install the latest team skills (`update`), report the session's health when there is a usage token, print one line. Always exits 0 |
| `librarian cloud repos [--json]` | Run `scripts/cloud-setup.sh` in the current repo, or in each repo directly in the current folder, at the same time. Skips a repo whose script and lockfiles have not changed since it last succeeded. Exits 1 when one fails |

`stats` and `explain` read local logs only: Claude Code transcripts in `~/.claude/projects` and
Codex sessions in `~/.codex/sessions`. Cursor and Gemini CLI keep no comparable logs. Nothing is
sent anywhere. Only `librarian usage` sends anything, and only once you connect it.

### Exit codes

| Code | Meaning |
|---|---|
| 0 | Done |
| 1 | Error. Also: `status --check` found a problem, `doctor` found an error (with `--strict`, a warning), `usage status --check` found a failure, `background status --check` found it off or failing, a step of `background run` failed, `usage push` could not send |
| 2 | `sync`, `update`, `add`, `remove`, `adopt`, `new --sync`, `save`, `pull` or the `sync` after `self-update` finished but left something alone: an edited or unmanaged copy. `librarian doctor` says how to resolve it |

`--json` works on every command except `init`, `rules` and `usage hook` (which prints nothing and
always exits 0).

### Claude Code settings

`librarian claude-settings` shows what librarian needs in Claude Code's user settings,
`~/.claude/settings.json` (`%USERPROFILE%\.claude\settings.json` on Windows), and changes
nothing. `librarian claude-settings --apply` adds what is missing:

| Key | Adds | Why |
|---|---|---|
| `hooks.SessionStart` | `librarian status --warn` (skipped if a hook already runs it) | one warning at session start when something is stale, or when a newer librarian is out |
| `hooks.Stop` | `librarian usage hook \|\| true`, **only when a usage token is found** or with `--usage-hook` (skipped if a hook already runs it) | reports each session's token usage to Milestone after every turn ([Usage reporting](#usage-reporting-milestone)) |
| `sandbox.excludedCommands` | `librarian *` | under the Bash sandbox, `sync`, `update` and `save` must write into `~/.claude/skills` and the like, which Claude Code always write-protects |
| `sandbox.filesystem.allowWrite` | the data folder (`~/.local/share/librarian`) | `diff` and `status --remote` keep their git cache there |
| `permissions.additionalDirectories` | the config folder (`~/.config/librarian`) | agents edit personal skills there with Claude Code's file tools, which `blockWritesOutsideWorkingDirectories` otherwise refuses outside the session's folder |
| `permissions.allow` | `Bash(librarian <cmd> *)` for `status`, `diff`, `doctor`, `explain`, `stats`, `rules`, `claude-settings`, `sync`, `update`, `new`, `adopt`, `save`, `pull`, `self-update`, `papercut`, `report`, `background` | no prompt for the everyday commands, and none for an agent that updates librarian |
| `permissions.ask` | `Bash(librarian add *)`, `Bash(librarian remove *)`, `Bash(librarian init *)`, `Bash(librarian claude-settings *--apply*)`, `Bash(librarian background off *)`, and `Bash(librarian <cmd> *--force*)` for `sync`, `update`, `adopt` | these change your sources or overwrite edits, so Claude Code asks first. Ask rules win over allow rules |

It always prints one line about the Stop hook: `Stop hook (usage reporting): wanted, a usage token
is set (<where>)` or `Stop hook (usage reporting): not wanted, no usage token (librarian usage
connect)` (`usage_hook` with `wanted` and `reason` in `--json`).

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

While [background updates](#always-up-to-date-in-the-background) work, the hook only reports
problems. Otherwise it checks local state, and once a day asks each team source for new commits (`git
ls-remote`, or Milestone for a `milestone` source, cached in `state.json`; a failed check stays
quiet). When the team published or
changed skills, it tells the session's agent to run `librarian update` and say in one line what
changed, so new team skills reach everyone without anyone remembering to update.
`LIBRARIAN_NO_UPDATE_CHECK=1` turns that off; `librarian status --warn --remote-ttl 4h` checks
more often (`--remote` every time). Cursor has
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

## Usage reporting (Milestone)

`librarian usage` reports how many tokens Claude Code spends to Milestone
(`https://app.groupmilestones.com`), so a team sees usage per person, environment (Claude Code
CLI, T3 Code, Claude Desktop, Claude Code cloud) and repo. It reads the Claude Code transcripts
in `~/.claude/projects` and sends, per session and UTC hour, the request count and token counts
per model (main session and subagents apart), the number of prompts typed, the skills and commands
used with their counts, and the session's repo (`owner/name` from `git remote get-url origin`),
folder name, branch, Claude Code version and entrypoint. **Never sent:** prompts, replies, file
paths (only the last folder name), tool inputs or outputs, or what you type after a command. Names
of your personal skills and commands are sent like the others. Subagents count toward their parent
session.

In Claude Code cloud, `librarian cloud session` also reports how each session started: librarian's
version, whether the update and the sync worked (with the error, credentials removed), whether the
GitHub token is set (never its value) and the session's repos.

Reporting is on exactly when this machine has a usage token, and off after `disconnect`.

```bash
librarian usage connect          # prints a link and a code; approve it in Milestone
librarian usage show --by repo   # local totals, no network
librarian usage status           # is it working?
```

| Command | What it does |
|---|---|
| `librarian usage connect [--token-stdin] [--endpoint <url>] [--name <label>] [--no-backfill] [--json]` | Gets a token: from stdin, else a device code. It prints `Open <link> to approve this machine (code ABCD-EFGH). Waiting…` on stderr and waits until you approve or deny it in Milestone, or it expires (never reads the keyboard; `--json` also prints the code and link as a JSON line first). Checks the token, saves it to `~/.local/share/librarian/usage-token` (readable only by you on macOS and Linux), adds the Stop hook to `~/.claude/settings.json` (backup first) and sends the last 30 days. The token also reads the team's skills, for a `milestone` source |
| `librarian usage disconnect [--json]` | Deletes the token and machine files and removes only the `librarian usage hook` Stop hook |
| `librarian usage push [--since 7d] [--session <id>] [--dry-run] [--json]` | Sends every session whose totals changed since Milestone last accepted them (full running totals, so sending twice changes nothing). `--dry-run` prints the payload and sends nothing (no token needed). Exits 1 when sending fails; failed sessions go again next time. The first push after updating to 1.11 sends the last 30 days again, with their skills; so does the first one after an update that adds or corrects the active time |
| `librarian usage hook` | The Stop hook (installed as `librarian usage hook \|\| true`, so an older or broken `librarian` can never keep Claude from stopping): starts `usage push --since 7d` in the background and returns at once. Prints nothing and always exits 0 (bad input, no token, server down) |
| `librarian usage status [--check] [--json]` | Health checks (contacts Milestone): `usage.endpoint` (reachable, and where the URL came from), `usage.token` (missing, rejected, expires within 14 days), `usage.identity` (user, team, token name and scope), `usage.version` (Milestone answered 426: update librarian), `usage.hook` (token but no Stop hook), `usage.backlog` (sessions changed over an hour ago and not accepted, with the last error), `usage.repos` (repos no Milestone project lists), `usage.environment` (host name, latest entrypoint, cloud or not). `--check` exits 1 on a failure |
| `librarian usage show [--since 7d] [--by day\|repo\|env\|model\|session] [--json]` | Local totals of the hours inside `--since` from the transcripts: sessions, requests, input, output, cache write, cache read, total tokens, turns and active time (how long the agents were working: from a prompt to the last reply, not the wait for the next prompt; not per model). No network, no token |

`doctor` runs the offline checks (`--remote` adds the network ones). Without a token it adds only
one note, `usage: not connected`, and only when Claude Code is in use here.

**Which Milestone:** the first of `LIBRARIAN_MILESTONE_URL`, `connect --endpoint` (saved in
`~/.local/share/librarian/usage.json`), `[usage] endpoint` in `librarian.toml`, and the built-in
`https://app.groupmilestones.com`.

**Which token:** `LIBRARIAN_USAGE_TOKEN` when set, else the token file. **Host name:** `--name`
from `connect`, else `cloud` in Claude Code cloud (`CLAUDE_CODE_REMOTE=true`), else the hostname.

**Keep repos out** (applied on this machine, never sent):

```toml
[usage]
exclude = ["someone/side-project", "eufekt/*"]   # owner/name globs
```

This covers cloud session health too, except when the config could not be cloned: there is no
`exclude` to read then, so that report names the session's repos.

**Claude Code cloud:** the container is thrown away, so `connect` saves nothing there. Get a key
in Milestone (your team's Settings, Librarian, **Connect**) and save it as a network secret with
`LIBRARIAN_USAGE_TOKEN` set to a placeholder, or as `LIBRARIAN_USAGE_TOKEN` itself
([cloud sessions](#install-anywhere-cloud-sessions-ci-agent-sandboxes); `printf %s "$LIBRARIAN_USAGE_TOKEN" |
librarian usage connect --token-stdin` checks it). The Stop hook comes from `librarian cloud setup`
in the setup script, or `librarian claude-settings --apply --usage-hook`. When the token is missing in a cloud session, `usage status`
and `usage connect` give these steps, worded for the agent to pass on.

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
| `~/.local/share/librarian/state.json` | what this machine installed, with hashes, the `--remote-ttl` cache and the last release check (not committed) |
| `~/.local/share/librarian/background.json`, `background.log` | whether background updates are on, the last run, and their log (not committed) |
| `~/.local/share/librarian/usage-token` | the Milestone usage token (mode 0600 on macOS and Linux; not committed) |
| `~/.local/share/librarian/usage.json` | `connect --endpoint` and `--name` for this machine (not committed) |
| `~/.local/share/librarian/usage-state.json` | what `usage push` sent and Milestone accepted, per session, and the last errors (not committed) |

The same paths are used on Windows, under `%USERPROFILE%`. Environment variables:
- `LIBRARIAN_CONFIG_DIR` and `LIBRARIAN_DATA_DIR` move the two folders.
- `LIBRARIAN_HOME` replaces the home folder for everything, CLI folders included. It is meant for
  tests and sandboxes.
- A variable that is set but empty is an error (exit 1), so a failed `$(mktemp -d)` never falls
  back to your real home folder.
- `LIBRARIAN_USAGE_TOKEN` (a usage token, wins over the token file) and `LIBRARIAN_MILESTONE_URL`
  (another Milestone, e.g. `http://localhost:3000`) are for [usage reporting](#usage-reporting-milestone).
- `LIBRARIAN_NO_UPDATE_CHECK=1` turns off the daily check for a newer release (`self-update`
  still works). `LIBRARIAN_RELEASES_URL` points both at other releases (for tests).

## Developing

See [AGENTS.md](AGENTS.md). In short: `cargo test` and `cargo clippy --all-targets -- -D
warnings`. CI runs both on macOS, Linux and Windows. The `librarian` skill
(`skills/librarian/SKILL.md`) is compiled into the binary: after editing it, `cargo install
--path .` and `librarian sync` to try it.

Releases are automatic: merging to `main` keeps a "release" pull request up to date from the
conventional commit messages (`feat:`, `fix:`); merging that pull request tags the version, and
the release workflow publishes binaries and installers for every OS.
