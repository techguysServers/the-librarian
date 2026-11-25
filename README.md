# The Librarian

Rust CLI that keeps AI agent skills (`SKILL.md`), slash commands and rules in sync across
Claude Code, Cursor, Codex and Gemini CLI from one git-backed manifest. It shows versions, drift
and duplicates, checks skills against each CLI's limits, measures their context cost, and tells
you which ones you actually use.

## Install

```bash
cargo install --path .
```

## Quick start

```bash
librarian init

# Team skills from a marketplace repo (skip Claude if Claude Code loads it as a native plugin)
librarian add techguysServers/skills --name techguys \
  --plugin engineering,project-management --targets cursor,codex,gemini

# Your own skill, installed into every CLI
librarian new skill deploy-notes -d "Write deploy notes from the git log. Use when asked for release notes."
$EDITOR ~/.config/librarian/personal/skills/deploy-notes/SKILL.md
librarian sync
```

## Personal skills, commands and rules

Personal content lives in a local source next to the manifest, `~/.config/librarian/personal/`:

```
personal/
  skills/<name>/SKILL.md    # plus any reference files or scripts
  commands/<name>.md        # Claude-style slash command; $ARGUMENTS works everywhere
  rules/<name>.md           # always-on instruction; optional `paths:` to scope it
```

- `librarian new skill|command|rule <name> [-d "..."] [--sync]` scaffolds a valid file (and the
  `personal` source in `librarian.toml` the first time).
- `librarian adopt <names...> [--from <cli>] [--kind skill|command|rule]` takes things you already
  have in one CLI folder (a hand-made Cursor skill, `~/.cursor/rules/*.mdc` rules) into the
  personal source and installs them everywhere else. All names are checked before anything is
  copied. Identical copies become managed; differing ones are left alone unless you pass `--force`.

### Rules and Cursor

Cursor does not load `~/.cursor/rules` globally (its global rules live in Settings > Rules >
User Rules, which no file controls). `librarian doctor` lists rule files there that are not
applied anywhere. To fix them:

```bash
librarian adopt no-em-dash avoid-speculative-overengineering --kind rule --from cursor
librarian rules | pbcopy   # paste into Cursor Settings > Rules > User Rules
```

The rules then reach Claude Code (`~/.claude/rules/`), Codex (`~/.codex/AGENTS.md`) and Gemini
CLI (`~/.gemini/GEMINI.md`). A rule about one project belongs in that project's `.cursor/rules/`
(which Cursor does load), not in your personal rules.
- Local sources are not pinned by git: edit the file, run `librarian sync`, done. Because they sit
  inside `~/.config/librarian`, committing that folder carries them to your other machines.
- Any directory can be a local source: `librarian add ~/code/my-skills --local`.

## Reading skills

```bash
librarian view grilling           # also `/build`, `engineering:linear`, a rule name
librarian view grilling --print   # print the link instead of opening it
```

- Items from a GitHub or GitLab source open on the web at the commit you have installed, where the
  host renders the markdown (private repos need you to be signed in). Nothing is generated.
- An item with no web page (personal skills, hand-made copies, Claude plugin skills) is rendered
  on demand: only that item, plus its own reference files, into
  `~/.local/share/librarian/view/`, which is emptied on every run. The page shows the formatted
  text, its version, source, where it is installed and how often it was used; references to other
  items link to their web pages. `--local` renders a GitHub item this way too (offline).
- To send a source's items somewhere else, set a page template on the source, for example a
  deployed TechGuys skills app:

  ```toml
  [[sources]]
  name = "techguys"
  repo = "https://github.com/techguysServers/skills.git"
  web = "https://<your-deploy>/#/{kinds}/{plugin}/{name}"
  ```

  Placeholders: `{kinds}` (skills, commands, rules), `{kind}`, `{plugin}`, `{name}`, `{commit}`,
  `{path}`.

`librarian explain <name>` also prints the item's link.

## Health and understanding

| Command | What it tells you |
|---|---|
| `librarian status [--all] [--remote]` | Matrix of every skill, command and rule per CLI: `ok`, `outdated`, `drifted`, `missing`, `conflict`, `plugin`/`plugin!`, `dup!`, `manual`. `plugin!` says whether Claude's native plugin is `newer` (run `librarian update`) or `older` (update it in Claude Code) than your lockfile |
| `librarian status --check [--quiet]` | Same, but exits 1 when something needs attention (for hooks and CI) |
| `librarian doctor [--strict]` | Spec violations, oversized skills, references to skills that are not installed or no longer exist, a CLI loading the same skill twice, drift, plugin lag, ignored rule files, context cost |
| `librarian explain <name>` | One item: source, version, size, listing cost, where it is installed, what references it, which commands load it (`flow.yaml`), how often it was used |
| `librarian stats [--days 30]` | Context each CLI pays before you type, usage per skill and command, never-used skills, skills you used that were removed upstream |
| `librarian diff [-p]` | What `update` would bring: added, removed and changed items with the commits that touched them |

Every command takes `--json`. Usage comes from local logs only (Claude Code transcripts in
`~/.claude/projects`, Codex sessions in `~/.codex/sessions`); Cursor and Gemini CLI keep no
comparable logs. Nothing is sent anywhere.

### Limits `doctor` checks, and where they come from

| Check | Limit | Source |
|---|---|---|
| `name` | 1-64 chars, lowercase letters, digits, single hyphens, equal to the folder name | [Agent Skills spec](https://agentskills.io/specification) |
| `description` | required, at most 1,024 chars | [Agent Skills spec](https://agentskills.io/specification) |
| `description` + `when_to_use` | Claude Code cuts each entry at 1,536 chars in its skill listing | [Claude Code skills](https://code.claude.com/docs/en/skills) |
| Skill listing | Claude Code reserves 1% of the context window by default; beyond it, descriptions of the least-used skills are dropped | [Claude Code skills](https://code.claude.com/docs/en/skills) |
| `SKILL.md` length | keep the body under 500 lines; move details to files read on demand | [Anthropic skill authoring best practices](https://platform.claude.com/docs/en/agents-and-tools/agent-skills/best-practices) |

Token figures are estimates (about 4 characters per token). The listing (name + description) is
paid in every session of every CLI; a `SKILL.md` body only when the skill triggers; reference
files only when read.

### Warn at session start (Claude Code)

Add to `~/.claude/settings.json` so each session starts with a one-line warning when something is
drifted, missing or behind:

```json
{
  "hooks": {
    "SessionStart": [
      { "hooks": [{ "type": "command", "command": "librarian status --check --quiet 2>&1 || true" }] }
    ]
  }
}
```

This repo is also a skill source: `librarian add /path/to/the-librarian --name librarian` installs
`skills/librarian`, which teaches agents to answer "which skills do I have / why isn't this one
loading / what does it cost" with the commands above.

## Where things are installed

All installs are real copies, never symlinks.

| Target | Skills | Commands | Rules |
|---|---|---|---|
| `claude` | `~/.claude/skills/<name>/` | `~/.claude/commands/<name>.md` | `~/.claude/rules/<name>.md` |
| `cursor` | `~/.cursor/skills/<name>/` | `~/.cursor/skills/<name>/SKILL.md` (`disable-model-invocation: true`) | none: `librarian rules` prints them for Settings > Rules > User Rules |
| `codex` | `~/.agents/skills/<name>/` (shared with `agents`) | `~/.codex/prompts/<name>.md` (deprecated by Codex) | managed block in `~/.codex/AGENTS.md` |
| `gemini` | `~/.gemini/skills/<name>/` | `~/.gemini/commands/<name>.toml` | managed block in `~/.gemini/GEMINI.md` |
| `agents` | `~/.agents/skills/<name>/` | none | none |

Codex reads personal skills from `~/.agents/skills` ([docs](https://developers.openai.com/codex/skills)),
so the `codex` and `agents` targets share one copy there. Installs made by earlier versions in
`~/.codex/skills` are moved on the next `sync`; skills you put there yourself are left alone
(`doctor` lists them, `librarian adopt <names...> --from codex` takes them over). Gemini CLI also
reads `~/.agents/skills` and prefers it over `~/.gemini/skills` when both have a skill, so the
two identical copies cost nothing. Codex has deprecated custom prompts in favor of skills
([docs](https://developers.openai.com/codex/custom-prompts)); commands are still written to
`~/.codex/prompts` for versions that load them.

Managed blocks sit between `<!-- librarian:begin -->` and `<!-- librarian:end -->`; text outside
them is never touched. Plugin references (`engineering:linear`, `/engineering:review`) are
flattened in prose markdown because installed copies have no plugin namespace; files under a
`templates/` folder are copied byte for byte.

## Multi-computer setup

Commit `~/.config/librarian/` (manifest, lockfile, personal source) to a private git repo. On any
other computer:

```bash
git clone <your-librarian-config-repo> ~/.config/librarian
librarian sync
```

A sync that changes nothing leaves `librarian.lock` byte-identical, so machines don't produce
spurious diffs.

## Files

- `~/.config/librarian/librarian.toml`: sources and target CLIs.
- `~/.config/librarian/librarian.lock`: pinned commits, versions and content hashes.
- `~/.config/librarian/personal/`: your own skills, commands and rules.
- `~/.local/share/librarian/sources/`: cached git clones (not committed).
- `~/.local/share/librarian/state.json`: what this machine installed, with hashes (not committed).
