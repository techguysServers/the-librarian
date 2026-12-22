---
name: librarian
description: Create, copy, test and save the user's own AI skills, slash commands and rules, and inspect what is installed across Claude Code, Cursor, Codex and Gemini CLI, with the `librarian` CLI. Use when the user wants to make or change a skill, command or rule, copy a team skill to customize it, save or back up their skills, asks which skills they have, why one is not loading, what changed upstream, what skills cost in context, or wants a mistake or correction to stay fixed (papercuts).
metadata:
  version: 1.15.0 # x-release-please-version
---

# The Librarian

`librarian` installs skills (`SKILL.md` folders), slash commands and rules into every CLI from one
manifest, `~/.config/librarian/librarian.toml`. That folder is a git repo; the user's own content
lives in `~/.config/librarian/personal/`. Commands never prompt; add `--json` when you need to
reason over the result.

## Make a skill (the loop)

1. **Create** one of:
   - from scratch: `librarian new skill <name> -d "<what it does and when to use it>" --sync`
   - from an existing skill: `librarian new skill <new-name> --from <existing> --sync`, where
     `<existing>` is `<name>`, `<source>:<name>`, `<plugin>:<name>` or a path to a skill folder.
     Use this when the user wants "the team's X, but different". The original stays installed.
   - also `command` and `rule` instead of `skill`.
2. **Edit** the file `new` printed (under `~/.config/librarian/personal/`). Never edit installed
   copies in `~/.claude`, `~/.cursor`, `~/.agents`, `~/.codex` or `~/.gemini`.
3. **Install** the edit everywhere: `librarian sync`. Claude Code picks it up without a restart.
4. **Check**: `librarian doctor`. Fix every finding about this skill before saving.
5. **Save**: `librarian save -m "<what changed>"`. It syncs, commits the config repo and pushes it
   when it has a remote. Saving is what makes the skill survive and reach the user's other
   machines; do it when the user is happy with the skill. If the push is refused because origin
   moved on, run `librarian pull`, then `librarian save` again.

Writing the skill:
- Name: lowercase letters, digits and single hyphens, at most 64 characters, same as the folder.
  It must not clash with a skill from another source (`new` refuses; pick another name).
- Description: what it does and when to use it, under 1024 characters. Every CLI reads it in
  every session to decide when to load the skill, so make it specific and short.
- Keep `SKILL.md` under 500 lines. Put details in files next to it (`references/x.md`) and say in
  `SKILL.md` when to read them.

To delete a personal skill: delete its folder under `personal/skills/`, then `librarian sync`.

## Answer questions

| The user asks | Run |
|---|---|
| A skill saved on another machine or in another session is missing here | `librarian pull` (fetches the config repo, then syncs; `sync` alone never fetches it) |
| A skill the team published is missing here | `librarian update` (in Claude Code cloud, `librarian pull`) |
| What do I have, is anything out of date or edited? | `librarian status` (`--all` adds unmanaged items, `--remote` or `--remote-ttl 4h` checks upstream) |
| Is my setup healthy? Why does a skill not load? | `librarian doctor` |
| What is this skill, where is its file, who uses it? | `librarian explain <name>` (also `/command`, `plugin:name`); read the `Source` file it prints |
| How much context do skills cost, which are unused? | `librarian stats --days 30` |
| What became of our corrections, which skills could go? | `librarian report` (markdown to post) |
| What would an update change? | `librarian diff` (`-p` for the full text diff) |
| Edit or open a PR to a team/git skill repo | `librarian worktree add <source\|item> <branch> --json` (then `worktree list` / `worktree remove`) |
| How many tokens did Claude Code use, how long did the agents work? | `librarian usage show --since 7d --by day\|repo\|env\|model` (local, nothing sent) |
| Which skills does the whole team use? | Milestone's AI usage page (needs usage reporting); `librarian stats` covers this machine only |
| Is usage reporting to Milestone working? | `librarian usage status` |
| Is librarian up to date, does it update itself? | `librarian background status` (a job at login and every 30 minutes updates librarian and the skills; `background run` does it now) |
| Set up a Claude Code cloud environment | setup script: the installer line, then `"$HOME/.cargo/bin/librarian" cloud setup --remote <config repo https URL>` (no `--remote`: only the skills Milestone serves, no GitHub token); a repo's own packages go in its `scripts/cloud-setup.sh`, which that command runs (`librarian cloud repos` runs it again); with `--remote`, the user adds `LIBRARIAN_GITHUB_TOKEN` |

Report findings in plain words and quote the hint `doctor` gives.

Sandbox "Operation not permitted", a file tool refusing to write under `~/.config/librarian`, or a `warn: Claude Code is not set up for librarian`: ask the user to run `librarian claude-settings --apply`; do not retry outside the sandbox or through the shell. Do not pipe `sync`, `update`, `save`, `new`, `adopt`; use `--json`.

A session-start line saying background updates are failing: run `librarian background run`, fix what the failed step says (ask before touching the user's uncommitted edits), and tell the user in one line. Never run `librarian background off` unless the user asks.

A session-start line saying a source has new or changed skills upstream: run `librarian update` without asking (it never overwrites a copy the user edited), then tell the user in one line what changed, e.g. "Updated team skills: new demo-video."

A line saying a newer librarian is available (a `warn:` line, or at session start): run `librarian self-update` without asking (it also syncs), then tell the user in one line, e.g. "Updated librarian 1.4.0 to 1.5.0." In Claude Code cloud, tell the user to rebuild the environment instead (one set up with `librarian cloud setup` updates itself at session start).

In Claude Code cloud only the user sets tokens: never create, store or inject one yourself (no secrets, dummy values or script lines). Pass on the hint `librarian usage status` gives, in two lines. A `librarian.lock` that `sync` changed is normal, not a problem to report. For skills loaded twice, quote `doctor`'s hint; change a source's `targets` only when the user asks.

## Make a correction stick (papercuts)

When the user corrects you on something that will happen again, or a tool or doc costs you retries:

1. `librarian papercut add "<what is broken>" --target <skill|tool|repo> --happened "<error>"`. It
   counts a repeat by itself. Never include secrets or customer data.
2. When you fix it, close it with the first of these that is true:
   - a test, lint rule or CI step can catch it: add it, then `papercut close <id> --as check --link <PR or file>`
   - it is a fact no check can hold: write one line in the repo's instructions or the skill, then
     `--as rule --why "<why not a check>"`
   - neither is worth it: `--as drop --why "<reason>"`

## Ask first

Do not run these without the user's go-ahead; they change files in every CLI folder or publish:
`librarian update` (unless a session-start line says the team changed skills), `librarian sync --force`, `librarian remove`, `librarian save` when the user
has not asked to save, `librarian usage connect` / `disconnect` (turn token reporting to Milestone
on or off). `usage connect --json` prints a link and code first: show them to the user, who
approves in the browser.

## Exit codes

`0` done. `1` error, or `status --check` / `doctor` found a problem. `2` a sync finished but left an
edited or unmanaged copy alone: run `librarian doctor`, which gives the command to keep the edit
as a new skill (`librarian new skill <name>-custom --from <installed path>`) or to discard it.

## Other sources and Cursor

- Add a repo or one skill from it: `librarian add <owner/repo|url|path> [--skill a,b] [--plugin p] [--targets claude,cursor]`.
- The team's skills from Milestone, with no GitHub token: `librarian usage connect`, then
  `librarian add milestone`.
- Existing hand-made copies in one CLI: `librarian adopt <names...> [--from cursor]` takes them
  into `personal/` and installs them everywhere. Cursor `.mdc` rules: `--kind rule`.
- Cursor has no global rules file: `librarian rules` prints the rules to paste into Cursor
  Settings > Rules > User Rules. A rule about one project belongs in that project's
  `.cursor/rules/`, not in personal rules.
