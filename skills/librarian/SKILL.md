---
name: librarian
description: Inspect and manage the user's AI skills, slash commands and rules across Claude Code, Cursor, Codex and Gemini CLI with the `librarian` CLI. Use when the user asks which skills they have, why a skill is not loading, what changed upstream, how much context skills cost, which skills they actually use, or wants to create, adopt or share a personal skill, command or rule.
metadata:
  version: 1.1.0
---

# The Librarian

`librarian` keeps skills (`SKILL.md` folders), slash commands and rules in sync across CLIs from
one manifest (`~/.config/librarian/librarian.toml`) and lockfile. Prefer its `--json` output when
you need to reason over results.

## Answer questions

| The user asks | Run |
|---|---|
| What do I have, is anything out of date or edited? | `librarian status` (`--all` adds unmanaged items, `--remote` checks upstream) |
| Is my setup healthy? Why does a skill not load? | `librarian doctor` |
| What is this skill, who loads it, is it used? | `librarian explain <name>` (also `/command`, `plugin:name`) |
| How much context do skills cost, which are unused? | `librarian stats --days 30` |
| What would an update change? | `librarian diff` (`-p` for the full text diff) |
| Show me / let me read a skill | `librarian view <name> --print` gives a link: its GitHub page, or a formatted local page for items with none |

Report findings in plain words and quote the hint `doctor` gives. Do not run `update` or
`sync --force` without the user's go-ahead: they change files in every CLI folder.

## Create or adopt personal content

- New: `librarian new skill <name> -d "<what it does and when to use it>"` (also `command`,
  `rule`). It writes into `~/.config/librarian/personal/`; edit the file there, then
  `librarian sync` installs it into every CLI.
- Existing copies in one CLI: `librarian adopt <names...> [--from cursor]` moves them into the
  personal source and installs them everywhere. Cursor `.mdc` rules: `--kind rule`. A rule about
  a single project belongs in that project's `.cursor/rules/`, not in personal rules.
- Names: lowercase letters, digits and hyphens, at most 64 characters, same as the folder.
- Descriptions: what it does and when to use it, under 1024 characters. They are loaded in every
  session, so keep them short. Keep `SKILL.md` under 500 lines; put details in files next to it
  and say when to read them.

## Rules for editing

- Never edit an installed copy (`~/.cursor/skills/...`, `~/.codex/AGENTS.md` block, ...). Edit the
  source, then `librarian sync`. Edited copies show as `drifted` and sync will not overwrite them.
- Cursor has no global rules file: `librarian rules` prints the rules to paste into Cursor
  Settings > Rules > User Rules.
