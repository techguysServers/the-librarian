# Usage reporting: Claude token use in Milestone

Status: **approved 2026-12-09** (grilling session). Two repos:
- the librarian: `techguysServers/the-librarian`, public, branch `feat/usage-reporting` → `main`
- Milestone: `techguysServers/milestone`, private, branch `feat/agent-usage` → `dev`

This file is the contract between them. A change to the protocol changes this file first.

## Goal

Record in Milestone how many tokens Claude Code spends, by **who**, **which environment** (Claude
Code CLI, T3 Code, Claude Desktop, Claude Code cloud) and **which repo / Milestone project**. This
first version records the data and shows it plainly. Visibility, profitability and client billing
are built on it later. Codex comes later as a second reader.

Two things were added in librarian 1.11, without a new protocol version: the **skills and commands
used** per session (which ones earn their place across a team, not only on one machine), and
**session health** (how each Claude Code cloud session started, so a broken environment shows
without opening a session in it). The release after it adds **active time**: how long the agents were
working, on a machine or in the cloud.

Never sent: prompts, replies, file paths, tool inputs or outputs. Skill and command names are sent,
personal ones included; what was typed after a command is not.

## Decisions

| Area | Decision |
|---|---|
| Who | Every developer who connects their librarian, from all their environments. Team admins see everyone's usage, members their own. |
| Source | Claude Code transcripts, read by a Stop hook. T3 Code runs user hooks (checked). Subagents count toward their parent session. |
| Granularity | One bucket per session × UTC hour × model × agent (`main` / `subagent`), plus per session × UTC hour activity (turns, active time, first and last time). Milestone groups hours into days and weeks in the team's time zone. |
| Projects | Matched by repository (`projects.github_repos`), when read. No Linear matching. Branch is recorded as is. |
| Privacy | Everything is sent by default; sessions with no project show as "unassigned". `[usage] exclude` keeps repos out, applied on the machine. |
| Repo | the-librarian stays public. Milestone is built in: `https://app.groupmilestones.com`, overridable for development. |
| On/off | Reporting is on when the machine has a token, off after `disconnect`. |
| Tokens | `connect --token-stdin`, or a device code approved in the browser. Approval through the Milestone MCP connector comes later. The device code asks for scope `librarian` (usage, plus the team's skills); a pasted token may have only `usage`. They last 365 days. |
| Hook | Stop hook `librarian usage hook`, added only when a token is present, and the reason is always printed. It never slows a turn or fails. |
| Skills | Names and counts per session × UTC hour, from the Skill tool calls and typed `/name` lines of the transcripts. |
| Session health | `librarian cloud session` reports each start (update, sync, GitHub token set or not). Only there: a laptop has a person looking at it. |
| Health | `librarian usage status [--check]`; `doctor` (offline checks + info hint when not connected); `doctor --remote` (network checks); Milestone's Connected machines page. |
| Milestone v1 | Ingestion, Connected machines, one filterable AI usage table with CSV export, "Connect librarian" in the Connect agent menu. No charts, no cost yet. |
| Other | Backfill 30 days on connect. Data kept forever. Machine name = hostname (`cloud` in Claude Code cloud), `--name` overrides. Payload carries `"v": 1`. |

## Facts this relies on (checked on a Mac, Claude Code 2.1.340)

- Transcripts: `~/.claude/projects/<dir>/<session>.jsonl`, and subagents in
  `~/.claude/projects/<dir>/<session>/subagents/agent-*.jsonl`. Subagent lines carry the
  **parent's** `sessionId` and `"isSidechain": true`.
- Each line has `sessionId`, `cwd`, `gitBranch`, `entrypoint`, `version`, `timestamp`, `type`.
  Assistant lines have `requestId`, `message.id`, `message.model` and `message.usage`:
  `input_tokens`, `output_tokens`, `cache_read_input_tokens`, `cache_creation_input_tokens`,
  `cache_creation.ephemeral_5m_input_tokens`, `cache_creation.ephemeral_1h_input_tokens`,
  `server_tool_use.web_search_requests`.
- One API request is written as several lines with the same `requestId`. Keep **one usage per
  `requestId`** (the last line seen; fall back to `message.id` when `requestId` is missing).
- A resumed or forked session starts with a copy of the history it came from, under its own
  `sessionId`, each copied line marked `forkedFrom`. Skip those lines (usage and turns): the
  original session still has them (on one Mac, 13% of `requestId`s were copies).
- `entrypoint` values seen: `cli`, `t3-code`, `claude-desktop`. Claude Code cloud: to be recorded in
  the cloud test (expect `remote`; `CLAUDE_CODE_REMOTE=true` is set there).
- If `cache_creation` is missing, count `cache_creation_input_tokens` as `cache_write_5m`.
- Milestone tokens look like `mlst_…`, belong to one user and one team, and act as their owner (RLS
  applies). `projects.github_repos` holds `owner/name` strings.

## Protocol v1

A breaking change bumps `v`. An optional field or a new route does not: a client must work against a
Milestone that does not know it yet, and Milestone against a client that does not send it. Because
an older Milestone ignores a new field and still accepts the push, **Milestone ships first**.

Base URL: `https://app.groupmilestones.com` unless overridden (see Librarian → Endpoint).
Authenticated requests send `Authorization: Bearer <token>`. All bodies are JSON. Every response
body is JSON; errors are `{"error": "<human message>"}` plus the fields listed.

### `GET /api/agent-usage/me`

200:
```json
{
  "v": 1,
  "user": { "id": "uuid", "name": "Nichita", "email": "…" },
  "team": { "org_slug": "milestone", "team_slug": "core", "name": "techguys" },
  "token": { "id": "uuid", "name": "librarian on nichitas-mbp", "scope": "usage", "expires_at": "2027-12-09T…Z" }
}
```
401 when the token is missing, unknown, revoked or expired.

### `POST /api/agent-usage`

Request:
```json
{
  "v": 1,
  "client": { "name": "librarian", "version": "1.4.0" },
  "host": "nichitas-mbp",
  "remote": false,
  "sessions": [
    {
      "tool": "claude-code",
      "session_id": "773d8a2c-3e1e-4878-a7b5-8d02de3ad271",
      "entrypoint": "t3-code",
      "tool_version": "2.1.340",
      "repo": "techguysservers/the-librarian",
      "folder": "the-librarian",
      "branch": "main",
      "started_at": "2026-12-09T20:01:12Z",
      "last_at": "2026-12-09T21:40:03Z",
      "usage": [
        {
          "hour": "2026-12-09T21:00:00Z",
          "model": "claude-opus-5-5",
          "agent": "main",
          "requests": 42,
          "input": 1830,
          "output": 25410,
          "cache_write_5m": 0,
          "cache_write_1h": 51200,
          "cache_read": 3120000,
          "web_searches": 0,
          "first_at": "2026-12-09T21:00:04Z",
          "last_at": "2026-12-09T21:40:03Z"
        }
      ],
      "activity": [
        { "hour": "2026-12-09T21:00:00Z", "turns": 6, "active_seconds": 1490, "first_at": "2026-12-09T21:00:01Z", "last_at": "2026-12-09T21:40:03Z" }
      ],
      "skills": [
        { "hour": "2026-12-09T21:00:00Z", "kind": "skill", "name": "engineering:ui", "uses": 2, "last_at": "2026-12-09T21:31:10Z" }
      ]
    }
  ]
}
```

Field rules:
- `v` must be `1`. `host` 1–100 chars. `remote` boolean. `sessions` 1–200 items.
- `tool`: `claude-code` (more later). `session_id` 1–200 chars.
- `entrypoint`, `tool_version`, `repo`, `folder`, `branch`: string or null. `repo` is `owner/name`,
  lowercase. `folder` is the last path segment of the session's `cwd`, never the full path.
- `hour`: an ISO-8601 UTC timestamp on the hour. `model` 1–100 chars. `agent`: `main` or `subagent`.
- Counts: non-negative integers. `first_at` ≤ `last_at`, both within `hour`.
- `turns`: user prompts typed in the main session that hour (not tool results, not meta lines,
  not subagent lines).
- `active_seconds` (optional, 0–3600): seconds the agent was working that hour, see Active time.
- `usage` and `activity` may be empty arrays.
- `skills` (optional, librarian 1.11): uses per hour × `kind` (`skill` or `command`) × `name` (1–200
  chars, as Claude Code names it, plugin prefix included). `uses` ≥ 1, `last_at` within `hour`, no
  two rows with the same hour, kind and name. The librarian leaves the field out when a session used
  none.
- Each push carries the session's **full running totals** for every bucket it has, not deltas.

Server behavior:
- Upsert the session by (user, tool, session_id): overwrite its descriptive fields only when the
  incoming `last_at` ≥ stored `last_at`.
- Upsert each usage bucket by (session, hour, model, agent) and each activity row by (session, hour):
  overwrite only when the incoming `last_at` ≥ stored `last_at`. Sending the same data twice changes
  nothing; an older total arriving late never replaces a newer one.
- `skills` rows follow the same rule, by (session, hour, kind, name). A session sent without the
  field leaves its stored rows alone.
- An activity row sent without `active_seconds` (an older librarian) keeps the stored value.
- The whole request is one transaction.

200:
```json
{ "v": 1, "accepted_sessions": 1, "unmatched_repos": ["owner/other"] }
```
`unmatched_repos`: repos in this request that no project of the token's team lists in
`github_repos` (case-insensitive).

Errors: 400 bad JSON; 401 bad token; 413 more than 200 sessions or body over 5 MB; 422 a field fails
the rules above (`error` names the field); 426 `v` is not supported:
`{"error": "This version of librarian is too old for Milestone. Update it: run the install command again.", "min_version": 1}`.

### `POST /api/agent-usage/health`

How one cloud session started (librarian 1.11). Sent by `librarian cloud session`.

```json
{
  "v": 1,
  "client": { "name": "librarian", "version": "1.11.0" },
  "host": "cloud",
  "remote": true,
  "session_id": "773d8a2c-3e1e-4878-a7b5-8d02de3ad271",
  "reported_at": "2026-12-21T20:01:12Z",
  "repos": ["acme/shop"],
  "update": { "status": "updated", "from": "1.10.0", "error": null },
  "sync": { "status": "ok", "error": null },
  "github_token": true
}
```

- `client.version`: the version running once the update step is over.
- `repos`: at most 50, `owner/name` in lowercase: the session folder's own repo, else those of the
  folders in it. They stand for the environment, which has no name a session can read. Repos in
  `[usage] exclude` are left out, and a session with only such repos reports nothing.
- `update.status`: `current`, `updated` (`from`: the version before), `failed` or `off`
  (`LIBRARIAN_NO_UPDATE_CHECK`). `sync.status`: `ok`, `skipped` (an edited copy was left alone) or
  `failed`.
- `error`: null or at most 500 chars, one line, credentials removed and the home folder as `~`.
- `github_token`: whether the variable is set. Never its value.

One row per (user, session_id): a later report (a resumed or compacted session) replaces the
earlier one. 200: `{ "v": 1 }`. Errors as for the push (400, 401, 413, 422, 426).

### The team's skills

For a `repo = "milestone"` source (SPEC.md, Sources). Only a `librarian` token opens these; a
`usage` one gets 403.
- `GET /api/librarian/skills`: `{ "v": 1, "version": "<40-char commit id>" }`.
- `GET /api/librarian/skills/bundle`: a git bundle whose `main` is that commit, which has no parent.

### Device code

`POST /api/agent-usage/device` (no auth), body
`{"v": 1, "name": "librarian on nichitas-mbp", "scope": "librarian"}` (`scope`: `usage`, the default, or `librarian`):
```json
{
  "device_code": "<43-char base64url secret>",
  "user_code": "ABCD-EFGH",
  "verification_uri": "https://app.groupmilestones.com/connect",
  "verification_uri_complete": "https://app.groupmilestones.com/connect?code=ABCD-EFGH",
  "interval": 5,
  "expires_in": 600
}
```
`user_code`: 8 letters from `BCDFGHJKLMNPQRSTVWXZ`, shown as `XXXX-XXXX`, case-insensitive on input.

`POST /api/agent-usage/device/token` (no auth), body `{"device_code": "…"}`, 200 with one of:
- `{"status": "pending"}`
- `{"status": "slow_down"}` when polled faster than `interval`
- `{"status": "denied"}`
- `{"status": "expired"}`: past `expires_in`, unknown, or already used
- `{"status": "approved", "token": "mlst_…"}`: returned **once**; later calls get `expired`

`/connect` (Milestone page, signed in): shows the code from `?code=` or a field to type it, the
`name`, and Approve / Deny. Approve creates a token of the asked scope for the signed-in user in their
active team (a team picker if they have several), named after `name`, expiring in 365 days.

## Librarian side

### Endpoint

First match wins:
1. `LIBRARIAN_MILESTONE_URL` env var (development: `http://localhost:3000`)
2. `endpoint` in the machine file `<data dir>/usage.json`, written by `connect --endpoint <url>`
3. `[usage] endpoint` in `librarian.toml`
4. built in: `https://app.groupmilestones.com`

### Token and machine

- Token: `LIBRARIAN_USAGE_TOKEN` env var if set, else `<data dir>/usage-token` (0600 on Unix).
- Machine file `<data dir>/usage.json`: `{ "endpoint"?: "…", "name"?: "…" }`.
- Host name: `--name` saved by `connect`, else `cloud` when `CLAUDE_CODE_REMOTE=true`, else the
  hostname.
- Reporting is on exactly when a token is found.

### `librarian.toml`

```toml
[usage]                                   # optional, the whole section
exclude = ["someone/side-project", "eufekt/*"]   # repo globs (owner/name), never sent
endpoint = "https://staging.example"      # rarely: a team that points at staging
```

### Commands

| Command | What it does |
|---|---|
| `librarian usage connect [--token-stdin] [--endpoint <url>] [--name <label>] [--no-backfill] [--json]` | Gets a token (stdin, else device code), checks it with `/me`, saves it (in the cloud: prints how to set `LIBRARIAN_USAGE_TOKEN` instead, and saves nothing), adds the Stop hook, backfills 30 days. |
| `librarian usage disconnect [--json]` | Deletes the token file and the machine file, removes the `librarian usage hook` Stop hook entry. |
| `librarian usage push [--since <dur>] [--session <id>] [--dry-run] [--json]` | Sends every session whose totals changed since its last accepted push. `--dry-run` prints the payload. Exit 1 when sending fails. |
| `librarian usage hook` | Stop hook only, installed as `librarian usage hook \|\| true` (a Stop hook that exits 2 keeps Claude going, and an older `librarian` exits 2 on an unknown subcommand). Reads the hook JSON on stdin, starts a detached `usage push --since 7d` (the whole backlog: interrupted turns fire no Stop), exits 0 at once, prints nothing. Exits 0 even on bad input or no token. |
| `librarian usage status [--check] [--json]` | Health checks (below), with network. `--check` exits 1 on a failure. |
| `librarian usage show [--since <dur>] [--by day\|repo\|env\|model\|session] [--json]` | Local totals from transcripts, no network, no token needed. Default `--since 7d --by day`. |

Device-code `connect` prints, on stderr: `Open <verification_uri_complete> to approve this machine
(code ABCD-EFGH). Waiting…`, polls every `interval` seconds until approved, denied or expired, and
never reads the keyboard. With `--json` the code and URL are also printed as one JSON line on stdout
before waiting, so an agent can show them.

In the cloud (`CLAUDE_CODE_REMOTE=true`), `connect` does not save a token file: the container is
thrown away. With `--token-stdin` it checks the token and prints: set `LIBRARIAN_USAGE_TOKEN` in this
environment's settings, then run `librarian claude-settings --apply` from the setup script.

### Pushing

- Files: `~/.claude/projects/**/*.jsonl` including `subagents/`, modified since the last scan, and
  never older than `--since` (hook: 7 days; `connect` backfill: 30 days; `push` default: 7 days).
- Per file: parse lines, skip bad ones. Group by the line's `sessionId`. Dedupe usage by `requestId`
  (last line wins). Bucket by UTC hour of the line's `timestamp`, `message.model`, and agent
  (`subagent` when the file is under `subagents/` or the line has `isSidechain: true`).
- Session fields: `entrypoint`, `version` and `gitBranch` from the latest line that has them;
  `started_at` / `last_at` from the earliest / latest timestamps; `folder` from `cwd`'s last segment.
- Repo: `git -C <cwd> remote get-url origin`, normalized to lowercase `owner/name` (HTTPS, SSH,
  `.git`; reuse `config::normalize_repo_url` where it fits). Cached per `cwd` within one run. Null
  when `cwd` is gone or has no `origin`. Sessions whose repo matches `[usage] exclude` are dropped.
- Model `<synthetic>` and zero-token lines are skipped.
- A session is sent when the hash of its payload differs from the last accepted one. Batches of at
  most 200 sessions. 10 s timeout per request.
- State: `<data dir>/usage-state.json` (last scan time; per session: last accepted hash and time,
  last error; last `unmatched_repos`; last successful push time). Written atomically. Separate from
  `state.json`.
- Skills: one use per Skill tool call, and per typed `<command-name>` line. A typed name that is
  neither a skill nor a command known here is a built-in (`/clear`) and is left out.
- `usage-state.json` has a `format`, raised when a push gains or corrects something Milestone
  should also get for sessions it already accepted. The first full push (`--since` 7 days or more,
  no `--session`) after such a release reads the last 30 days again and sends
  every session, also those whose hash did not change: Milestone keeps active time only from a
  librarian that measures it right, so it needs them from this one. It is repeated until it goes
  through.

### Active time

How long the agent was working in a session: from a prompt to its last reply, model and tool calls
included, never the wait for the next prompt. **It may be short, never long**: when a gap could be
work or a wait, it does not count. Read from the timestamps of the transcripts:

- The gap between two lines counts when the agent had work left after the first one (a prompt to
  answer, a tool running, or a reply still being written, meaning lines with the same `requestId`)
  and the second one is the agent's. After a reply that ends the turn, an interruption or a local
  command's output, nothing counts until the next prompt.
- A turn can also end on a tool's result, with no reply after it. Claude Code marks some of those
  results (`mcpMeta._meta["claude/endTurn"]`). Marked or not, the gap between a tool's result and a
  prompt never counts.
- The gap between a tool call and a prompt counts only when the tool's result comes after the
  prompt. Otherwise the session had died during the call.
- Waiting for the person is not work: the time until the answer to `AskUserQuestion` or
  `ExitPlanMode` is left out, and so is the time before the result of a tool a person was asked to
  allow (`permissionDecision.source` starts with `user`), the tool's own time included.
- A gap over 10 minutes 30 seconds does not count at all: a command runs in the foreground for 10
  minutes at most, and a longer silence can be a laptop put to sleep.
- What the transcript does not show still counts, up to that limit: an approval asked outside Claude
  Code (by an MCP server or a connector) looks like a tool that runs.
- Subagents working beside the main agent count once: this is the time a session was busy, not the
  sum of its agents. Two sessions at the same time count twice.
- Split per UTC hour, in whole seconds. `usage show` rounds to the minute.

`remote` says whether that time was in Claude Code cloud.

### Session health

`librarian cloud session` sends its report after the sync, before it prints its lines: only with a
usage token, and only when run as a hook (the hook JSON on stdin gives `session_id` and `cwd`; it
waits for it 1 s at most). 5 s timeout, no retry. Whatever happens is a line in `cloud-session.log`,
never a failed session. When the config could not be cloned there is no `[usage] exclude` to read, so
the repos are sent; when it is there but invalid, the report goes without repos. An environment
without `LIBRARIAN_USAGE_TOKEN` cannot report: it is missing from the list, not shown as broken.

### Claude Code settings

- `claude-settings [--apply]` wants `hooks.Stop` → `librarian usage hook` **only when a token is
  found**. It always prints one line about it:
  - `Stop hook (usage reporting): wanted, a usage token is set (LIBRARIAN_USAGE_TOKEN)` / `(…/usage-token)`
  - `Stop hook (usage reporting): not wanted, no usage token (librarian usage connect)`
  - `--json`: a `usage_hook` object `{ "wanted": bool, "reason": "…" }`.
- A Stop hook whose command contains `librarian usage hook` counts as present.
- `connect` adds it the same way (same backup and atomic write). `disconnect` removes exactly that
  entry and nothing else.

### Health checks

`usage status` (all) and `doctor` (offline ones; `doctor --remote` adds the network ones). When no
token is found, `doctor` adds one Info line `usage: not connected (librarian usage connect)` only if
Claude Code is in use (`~/.claude` exists), and runs no other usage check.

| Check | Network | Result |
|---|---|---|
| `usage.endpoint` | yes | Fail: unreachable. OK: shows the URL and where it came from. |
| `usage.token` | no / yes | Fail: missing. Network: Fail when rejected (401); Warn when it expires within 14 days. |
| `usage.identity` | yes | OK: user, team, token name, scope. |
| `usage.version` | yes | Fail: the server answered 426; shows its message. |
| `usage.hook` | no | Fail: token present and no Stop hook. Hint: `librarian claude-settings --apply`. |
| `usage.backlog` | no | Warn: sessions changed more than 1 hour ago and not accepted yet, with the last error. Hint: `librarian usage push`. |
| `usage.repos` | no | Warn: repos in the last push's `unmatched_repos`. Hint: add the repo to the project in Milestone. |
| `usage.environment` | no | OK: host name, entrypoint of the latest session, cloud or not. |

### Code layout

- `src/usage/mod.rs`: aggregation into sessions and buckets, repo lookup, exclude, payload, hashing
- `src/usage/claude.rs`: Claude transcript reader
- `src/usage/active.rs`: active time from the transcripts' timestamps
- `src/usage/health.rs`: session health report
- `src/usage/milestone.rs`: HTTP client (`/me`, push, health, device code, skills); the only file that knows URLs
- `src/usage/state.rs`: `usage-state.json`, token and machine files
- Command handlers in `main.rs`, flags in `cli.rs`, checks in `doctor.rs`, hook in
  `claude_settings.rs`. HTTP: `ureq` with rustls (must build for the musl targets in
  `dist-workspace.toml`).

### Rules kept

No prompts (device code waits but never reads the keyboard). `--json` on every reporting command.
Exit codes as above. README, SPEC.md, the `librarian` skill and `--help` updated in the same change.
Tests never contact the real Milestone: they use a fake HTTP server on `127.0.0.1` and
`LIBRARIAN_MILESTONE_URL`.

## Milestone side

### Tokens

- `api_tokens.scope text not null default 'full' check (scope in ('full','usage','librarian'))`.
- `withApiToken`: a `usage` token gets 403 `{"error": "This token can only report usage"}` on every
  route except `/api/agent-usage`, `/api/agent-usage/health` and `/api/agent-usage/me`. `full` tokens work on those too.
- Settings → API tokens shows each token's scope.

### Tables

- `agent_sessions`: team_id, user_id, token_id (set null on delete), tool, session_id, host, remote,
  entrypoint, client_version, tool_version, repo, folder, branch, started_at, last_at, received_at;
  unique (user_id, tool, session_id).
- `agent_usage`: agent_session_id (cascade), team_id, user_id, hour, model, agent (`main`/`subagent`),
  requests, input_tokens, output_tokens, cache_write_5m_tokens, cache_write_1h_tokens,
  cache_read_tokens (bigint), web_searches, first_at, last_at; unique (agent_session_id, hour, model, agent).
- `agent_activity`: agent_session_id (cascade), team_id, user_id, hour, turns, active_seconds (null when never
  reported), first_at, last_at;
  unique (agent_session_id, hour).
- `agent_skill_uses`: agent_session_id (cascade), team_id, user_id, hour, kind, name, uses, last_at;
  unique (agent_session_id, hour, kind, name).
- `agent_session_health`: one row per (user_id, session_id), with the fields of the health report.
- `agent_device_codes`: device_code_hash (unique), user_code (unique while pending), name, status
  (`pending`/`approved`/`denied`/`consumed`), approved_by, team_id, token_id, plaintext token held
  only between approval and the first successful poll (then cleared), last_polled_at, expires_at,
  created_at.
- Project match on read: a view or query joining `agent_sessions.repo` to the team's
  `projects.github_repos` (lowercased).
- RLS: users read their own rows; team admins read their team's. Writes go through the API route as
  the token's owner (insert/update own rows in a team they belong to). Device codes are touched only
  by the server with the admin client.

### Screens

- **AI usage** (`/[orgSlug]/[teamSlug]/ai-usage`): a table of rows per day (team time zone), person,
  project (or the repo, or "unassigned"), environment, model, with requests, the token kinds, total
  tokens, turns, active time and cost at API prices. Filters: period, person (admins), project, environment. CSV export of the
  filtered rows. Members see only themselves.
- **Skills used** (on the AI usage page): uses, sessions, people and last use per skill or command.
- **Cloud session health** (settings): the latest report per person and set of repos, those with a
  problem first.
- **Connected machines** (settings): per user and host: environments seen, librarian version, token
  name, last report; flagged when silent for 7 days. Admins see the team's.
- **`/connect`**: device-code approval page.
- **Connect agent menu**: a "Connect librarian" entry showing `librarian usage connect`.

## Tests

Librarian: dedup by `requestId`; subagent lines counted under the parent, as `subagent`; hour
buckets; turns; active time (idle, long silence, permission, dead turn, overlap, hour split); repo normalization (HTTPS, SSH, `.git`, none, missing `cwd`); exclude; only changed
sessions sent; a failed push is retried next time; `--dry-run` sends nothing; `hook` exits 0 on bad
stdin, no token, unreachable server; `connect` via `--token-stdin` and a fake device-code flow; token
file 0600; env beats file; endpoint precedence; `claude-settings` adds the Stop hook only with a token
and says why either way; `disconnect` removes only its entry; skills sent, and caught up once; health
sent by `cloud session`, and a refusal that changes nothing for the session; every `usage status` check; `doctor`
adds only the Info line without a token; 426 surfaces the server's message.

Milestone: scope enforcement (usage token 403 elsewhere, full token accepted), validation (422s, 413,
426), the upsert rule (same data twice, older data late), project matching, device code (pending,
slow_down, approve once, deny, expire, single use), RLS (member sees self, admin sees team).

Manual, after both merge: one real session each in the CLI, T3 Code, Claude Desktop and Claude Code
cloud; compare `librarian usage show --by day` with the same days in Milestone (show counts only hours inside `--since`; Milestone holds every hour of each session pushed); record the cloud `entrypoint`; confirm the
cloud setup script sees `LIBRARIAN_USAGE_TOKEN` (else the Stop hook is added always).

## Later

Approval through the Milestone MCP connector (`approve_librarian_connection`); per-project cards;
Codex reader.
