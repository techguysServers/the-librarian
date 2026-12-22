use clap::{Parser, Subcommand};
use std::path::PathBuf;

use crate::config::{ArtifactKind, Target};
use crate::papercut::Outcome;
use crate::usage::ShowBy;

#[derive(Debug, Parser)]
#[command(
    name = "librarian",
    version,
    about = "The Librarian - manage AI agent skills, slash commands and rules across CLIs"
)]
pub struct Cli {
    #[command(subcommand)]
    pub command: Commands,
}

#[derive(Debug, Subcommand)]
pub enum Commands {
    /// Set up ~/.config/librarian: a starter librarian.toml, a git repo for it, and the built-in
    /// `librarian` skill so your agents know the commands. With --remote on a new machine, clone
    /// your existing config repo instead and install everything in it.
    Init {
        /// Overwrite an existing librarian.toml
        #[arg(long)]
        force: bool,
        /// Your private config repo: cloned when ~/.config/librarian is empty, otherwise added as
        /// its `origin` so `librarian save` pushes there
        #[arg(long, value_name = "GIT_URL")]
        remote: Option<String>,
        /// Do not make the config folder a git repo
        #[arg(long)]
        no_git: bool,
        /// Do not keep librarian up to date in the background (see `librarian background`)
        #[arg(long)]
        no_background: bool,
    },

    /// Show skill, command and rule version/drift matrix across CLIs
    Status {
        /// Query git remotes to check for newer upstream commits
        #[arg(long)]
        remote: bool,
        /// Check git remotes only when the cached result is older than DURATION (e.g. `30m`,
        /// `4h`, `1d`); reuses the cached upstream commit when fresh
        #[arg(long, value_name = "DURATION", conflicts_with = "remote")]
        remote_ttl: Option<String>,
        /// Include unmanaged on-disk skills, commands and rules as rows
        #[arg(long)]
        all: bool,
        /// Exit with status 1 when something needs attention (for hooks and CI)
        #[arg(long)]
        check: bool,
        /// With --check: print only the problems (nothing when all is well)
        #[arg(long, short = 'q')]
        quiet: bool,
        /// One short warning on stdout when something needs attention, nothing otherwise; always
        /// exits 0. Meant for a Claude Code SessionStart hook (same command on every OS). Without
        /// --remote or --remote-ttl, checks git sources upstream once a day (off with
        /// LIBRARIAN_NO_UPDATE_CHECK) and tells the agent to run `librarian update` when the team
        /// published or changed skills
        #[arg(long, conflicts_with_all = ["json", "check"])]
        warn: bool,
        /// Output machine-readable JSON
        #[arg(long)]
        json: bool,
    },

    /// Materialize librarian.lock into all configured CLI folders
    ///
    /// Skips the Claude Code copy of a plugin skill or command that Claude Code already loads from
    /// that plugin installed natively (e.g. through your organization), so it loads once; where
    /// the plugin is not installed (Claude Code cloud), the copy is installed.
    ///
    /// When Claude Code is in use and its settings block librarian or were never set up for it,
    /// also prints one `warn:` line pointing at `librarian claude-settings --apply`
    /// (`claude_settings` in --json). Never changes those settings.
    ///
    /// Turns background updates on when that was never decided (see `librarian background`)
    Sync {
        /// Preview changes without writing files
        #[arg(short = 'n', long)]
        dry_run: bool,
        /// Overwrite drifted or unmanaged files and force-prune drifted removals
        #[arg(long)]
        force: bool,
        /// Output machine-readable JSON
        #[arg(long)]
        json: bool,
    },

    /// Sync, then commit your config folder (librarian.toml, librarian.lock, personal/) and push
    /// it when it has a remote. How an agent "saves" a skill it made
    ///
    /// When Claude Code is in use and its settings block librarian or were never set up for it,
    /// also prints one `warn:` line pointing at `librarian claude-settings --apply`
    /// (`claude_settings` in --json). Never changes those settings
    Save {
        /// Commit message (default: lists what changed)
        #[arg(long, short = 'm')]
        message: Option<String>,
        /// Commit only, do not push
        #[arg(long)]
        no_push: bool,
        /// Output machine-readable JSON
        #[arg(long)]
        json: bool,
    },

    /// Bring your config folder up to date with its remote, then sync. How skills saved on
    /// another machine or in another session arrive here
    ///
    /// Fetches `origin` and fast-forwards; when this machine also has commits of its own, puts
    /// them on top (rebase); a conflict in librarian.lock alone takes origin's lock, which the sync
    /// then rewrites. Stops without changing anything when local edits are in the way or other
    /// files conflict, and says what to do. In Claude Code cloud, also moves team sources to their
    /// latest commit, as the session start does
    Pull {
        /// Output machine-readable JSON
        #[arg(long)]
        json: bool,
    },

    /// Pull latest upstream commits, update librarian.lock, and sync
    ///
    /// When Claude Code is in use and its settings block librarian or were never set up for it,
    /// also prints one `warn:` line pointing at `librarian claude-settings --apply`
    /// (`claude_settings` in --json). Never changes those settings
    Update {
        /// Specific source name(s) to update (defaults to all sources)
        sources: Vec<String>,
        /// Preview changes without modifying lockfile or CLI folders
        #[arg(short = 'n', long)]
        dry_run: bool,
        /// Overwrite drifted or unmanaged files
        #[arg(long)]
        force: bool,
        /// Output machine-readable JSON
        #[arg(long)]
        json: bool,
    },

    /// Show what `update` would pull in: added, removed and changed items with their commits
    Diff {
        /// Specific source name(s) (defaults to all sources)
        sources: Vec<String>,
        /// Include the full content diff of each changed item
        #[arg(long, short = 'p')]
        patch: bool,
        /// Output machine-readable JSON
        #[arg(long)]
        json: bool,
    },

    /// Add a git skill/plugin repository (or a local directory) to librarian.toml, lock it, and sync
    Add {
        /// Git URL, GitHub owner/repo shorthand (e.g. anthropics/skills), a local path, or
        /// `milestone`: the skills your team's Milestone serves (sign in with `usage connect`)
        repo: String,
        /// Custom source name (defaults to repository name)
        #[arg(long)]
        name: Option<String>,
        /// Branch, tag, or commit ref to track
        #[arg(long = "ref")]
        git_ref: Option<String>,
        /// Treat REPO as a local directory read as-is (no git, no pinning)
        #[arg(long)]
        local: bool,
        /// Plugin name(s) to include from a marketplace repo
        #[arg(long = "plugin", value_delimiter = ',')]
        plugins: Vec<String>,
        /// Skill name(s) to include (defaults to all)
        #[arg(long = "skill", value_delimiter = ',')]
        skills: Vec<String>,
        /// Target CLI(s) to sync to (defaults to [defaults].targets)
        #[arg(long = "targets", value_delimiter = ',')]
        targets: Option<Vec<Target>>,
        /// Do not sync slash commands from this source
        #[arg(long)]
        no_commands: bool,
        /// Do not sync rules from this source
        #[arg(long)]
        no_rules: bool,
        /// Preview without writing CLI files
        #[arg(short = 'n', long)]
        dry_run: bool,
        /// Overwrite conflicting unmanaged files during initial sync
        #[arg(long)]
        force: bool,
        /// Output machine-readable JSON
        #[arg(long)]
        json: bool,
    },

    /// Remove a source from librarian.toml and prune its owned copies
    Remove {
        /// Source name in librarian.toml
        name: String,
        /// Preview removal without changing files
        #[arg(short = 'n', long)]
        dry_run: bool,
        /// Force-remove even if locally edited
        #[arg(long)]
        force: bool,
        /// Output machine-readable JSON
        #[arg(long)]
        json: bool,
    },

    /// Create a personal skill, command or rule from a template, or from a copy of an existing one
    /// (--from), in the `personal` source next to librarian.toml
    New {
        /// What to create
        kind: ArtifactKind,
        /// Name (lowercase letters, digits and hyphens; max 64 characters)
        name: String,
        /// One-line description: what it does and when to use it
        #[arg(long, short = 'd')]
        description: Option<String>,
        /// Start from a copy of an existing skill, command or rule instead of the template:
        /// `<name>`, `<source>:<name>`, `<plugin>:<name>`, or a path to a skill folder or file.
        /// The original stays installed; `doctor` says when it changes after you copied it.
        #[arg(long, value_name = "EXISTING")]
        from: Option<String>,
        /// Local source to create it in (created if missing)
        #[arg(long, default_value = "personal")]
        source: String,
        /// Install it right away (otherwise edit it first, then run `librarian sync`)
        #[arg(long)]
        sync: bool,
        /// Output machine-readable JSON
        #[arg(long)]
        json: bool,
    },

    /// Take an existing unmanaged skill, command or rule from a CLI folder into your personal
    /// source, then sync it to every target
    Adopt {
        /// Name(s) of the skills, commands or rules on disk
        #[arg(required = true, num_args = 1..)]
        names: Vec<String>,
        /// CLI folder to copy it from (needed when copies differ)
        #[arg(long)]
        from: Option<Target>,
        /// Kind to look for (defaults to the first match: skill, command, rule)
        #[arg(long)]
        kind: Option<ArtifactKind>,
        /// Local source to adopt into (created if missing)
        #[arg(long, default_value = "personal")]
        source: String,
        /// Preview without writing anything
        #[arg(short = 'n', long)]
        dry_run: bool,
        /// Overwrite differing unmanaged copies in other CLI folders with the adopted one
        #[arg(long)]
        force: bool,
        /// Output machine-readable JSON
        #[arg(long)]
        json: bool,
    },

    /// Check librarian.toml for unknown keys and skills against the Agent Skills spec and each
    /// CLI's limits, find broken references, duplicates, drift and context cost
    Doctor {
        /// Also query git remotes for upstream updates
        #[arg(long)]
        remote: bool,
        /// Exit with status 1 on warnings too (default: only on errors)
        #[arg(long)]
        strict: bool,
        /// Output machine-readable JSON
        #[arg(long)]
        json: bool,
    },

    /// Explain one skill, command or rule: where it is installed, what it references, what loads
    /// it, how big it is and how often it is used
    Explain {
        /// Name, `/command`, or `plugin:name`
        name: String,
        /// Usage window in days
        #[arg(long, default_value_t = 30)]
        days: u32,
        /// Output machine-readable JSON
        #[arg(long)]
        json: bool,
    },

    /// Context cost per CLI and how often each skill and command is actually used
    Stats {
        /// Usage window in days
        #[arg(long, default_value_t = 30)]
        days: u32,
        /// Output machine-readable JSON
        #[arg(long)]
        json: bool,
    },

    /// Corrections, and what each one became: log a problem an agent or tool caused, then close
    /// it as a check, a rule or a drop. One markdown file each in ~/papercuts
    Papercut {
        #[command(subcommand)]
        action: PapercutAction,
    },

    /// A markdown summary to post in an issue or a project update: papercuts logged, open and what
    /// the closed ones became, and skills this machine has not used. Changes nothing, no network
    Report {
        /// Window for papercuts (e.g. `7d`, `24h`)
        #[arg(long, value_name = "DURATION", default_value = "7d")]
        since: String,
        /// List skills with no use in this many days
        #[arg(long, value_name = "DAYS", default_value_t = 60)]
        unused_days: u32,
        /// Output machine-readable JSON
        #[arg(long)]
        json: bool,
    },

    /// Print the rules a CLI should get, for CLIs with no global rules file (Cursor: paste into
    /// Settings > Rules > User Rules)
    Rules {
        /// CLI to render rules for
        #[arg(long, default_value = "cursor")]
        target: Target,
    },

    /// Show, or with --apply add, the Claude Code settings librarian needs in
    /// ~/.claude/settings.json: the SessionStart hook (`librarian status --warn`), running
    /// librarian outside the Bash sandbox, write access to its data folder, the config folder as
    /// an additional directory (so file tools can edit personal skills), and permission rules
    /// (everyday commands allowed; add, remove, init, --force and --apply ask first), and when a
    /// usage token is found the Stop hook `librarian usage hook`. Only adds entries, never
    /// changes or removes any; backs the file up first
    ClaudeSettings {
        /// Write the missing entries (without it, nothing is written)
        #[arg(long)]
        apply: bool,
        /// Want the usage-reporting Stop hook even without a usage token: for a Claude Code cloud
        /// setup script, which cannot read LIBRARIAN_USAGE_TOKEN. The hook does nothing in a
        /// session without a token
        #[arg(long)]
        usage_hook: bool,
        /// Output machine-readable JSON
        #[arg(long)]
        json: bool,
    },

    /// Create, list or remove writable git worktrees for editing a configured git source
    Worktree {
        #[command(subcommand)]
        action: WorktreeAction,
    },

    /// Update librarian to the latest release: download that release's installer, run it into
    /// this binary's folder, check the new version, then run `librarian sync` with it (when a
    /// librarian.toml exists) so the built-in `librarian` skill matches. No prompts. `status`,
    /// `sync`, `update`, `save` and `doctor` print one `warn:` line when a newer release is out
    /// (checked at most once a day), and `status --warn` tells the agent at session start
    SelfUpdate {
        /// Only check: print the installed and the latest version, change nothing
        #[arg(long)]
        check: bool,
        /// Do not run `librarian sync` after updating
        #[arg(long)]
        no_sync: bool,
        /// Output machine-readable JSON
        #[arg(long)]
        json: bool,
    },

    /// Librarian in the background: a short job at login and every 30 minutes (launchd on macOS, a
    /// systemd user timer on Linux, the Claude Code hooks elsewhere) that updates librarian, pulls
    /// your config, installs the latest skills, puts missing hooks back and sends usage. `init`,
    /// `sync` and the SessionStart hook turn it on once; after `off` it stays off
    Background {
        #[command(subcommand)]
        action: BackgroundAction,
    },

    /// Claude Code cloud environments: `setup` goes in the environment's setup script, `session`
    /// is the SessionStart hook it adds. Both live in the binary, so a new release changes them
    /// without editing any setup script
    Cloud {
        #[command(subcommand)]
        action: CloudAction,
    },

    /// Report Claude Code token usage to Milestone: connect this machine, push, check, or show
    /// local totals. Sends counts, active time, the names of the skills and commands used, and session
    /// metadata only (never prompts, replies, file paths or tool data). Reporting is on exactly when a usage token is found
    Usage {
        #[command(subcommand)]
        action: UsageAction,
    },
}

#[derive(Debug, Subcommand)]
pub enum BackgroundAction {
    /// Turn it on, or install it again, and start a run
    On {
        /// Output machine-readable JSON
        #[arg(long)]
        json: bool,
    },
    /// Turn it off and remove the service. It stays off until `background on`
    Off {
        /// Output machine-readable JSON
        #[arg(long)]
        json: bool,
    },
    /// Whether it is on, what starts it, and how the last run went
    Status {
        /// Exit with status 1 when it is off, not installed or failing for over a day
        #[arg(long)]
        check: bool,
        /// Output machine-readable JSON
        #[arg(long)]
        json: bool,
    },
    /// Do one run now: what the service starts. Exits 1 when a step failed
    Run {
        /// Output machine-readable JSON
        #[arg(long)]
        json: bool,
    },
}

#[derive(Debug, Subcommand)]
pub enum UsageAction {
    /// Get a token (from stdin, else a device code approved in the browser) that reports usage and
    /// reads the team's skills (`librarian add milestone`), check it, save it,
    /// add the Stop hook to ~/.claude/settings.json and send the last 30 days. Never reads the
    /// keyboard: the device code is printed on stderr (and with --json as a JSON line on stdout)
    /// and polled until approved, denied or expired. In Claude Code cloud
    /// (CLAUDE_CODE_REMOTE=true) nothing is saved: set LIBRARIAN_USAGE_TOKEN in the environment
    /// instead
    Connect {
        /// Read the token from stdin instead of using a device code
        #[arg(long)]
        token_stdin: bool,
        /// Milestone URL to use on this machine (saved in usage.json; LIBRARIAN_MILESTONE_URL
        /// still wins)
        #[arg(long, value_name = "URL")]
        endpoint: Option<String>,
        /// Name this machine reports as (default: the hostname, `cloud` in Claude Code cloud)
        #[arg(long, value_name = "LABEL")]
        name: Option<String>,
        /// Do not send the last 30 days after connecting
        #[arg(long)]
        no_backfill: bool,
        /// Output machine-readable JSON (one JSON line per event)
        #[arg(long)]
        json: bool,
    },

    /// Delete the token file and the machine file and remove the `librarian usage hook` Stop
    /// hook (only that entry). Reporting stays on while LIBRARIAN_USAGE_TOKEN is set
    Disconnect {
        /// Output machine-readable JSON
        #[arg(long)]
        json: bool,
    },

    /// Send every session whose totals changed since Milestone last accepted it. Exits 1 when
    /// sending fails
    Push {
        /// Only sessions with transcripts modified within DURATION (e.g. `1d`, `12h`)
        #[arg(long, value_name = "DURATION", default_value = "7d")]
        since: String,
        /// Only this session (whatever its age)
        #[arg(long, value_name = "ID")]
        session: Option<String>,
        /// Print the payload instead of sending it (no token needed)
        #[arg(short = 'n', long)]
        dry_run: bool,
        /// Output machine-readable JSON
        #[arg(long)]
        json: bool,
    },

    /// Stop hook only: reads the hook JSON on stdin, starts `librarian usage push --session <id>`
    /// in the background and exits 0 at once, printing nothing. Always exits 0
    Hook,

    /// Health of usage reporting: endpoint, token, identity, version, Stop hook, unsent
    /// sessions, unmatched repos, environment. Contacts Milestone
    Status {
        /// Exit with status 1 when a check fails
        #[arg(long)]
        check: bool,
        /// Output machine-readable JSON
        #[arg(long)]
        json: bool,
    },

    /// Local totals from Claude Code transcripts: tokens, turns and active time (how long the
    /// agents were working). No network, no token needed.
    /// Sessions excluded by `[usage] exclude` are left out
    Show {
        /// Window (e.g. `7d`, `24h`): only the hours inside it are counted, even for sessions that
        /// started earlier (Milestone stores whole sessions)
        #[arg(long, value_name = "DURATION", default_value = "7d")]
        since: String,
        /// Group rows by day (local time), repo, environment (entrypoint), model or session
        #[arg(long, value_enum, default_value = "day")]
        by: ShowBy,
        /// Output machine-readable JSON
        #[arg(long)]
        json: bool,
    },
}

#[derive(Debug, Subcommand)]
pub enum PapercutAction {
    /// Log a problem. When the same title is already on file, count one more sighting instead
    /// (and open it again if it was closed). Home paths become `~` and credentials in URLs are
    /// removed; leave any other secret out yourself
    Add {
        /// One line: what is broken
        title: String,
        /// skill, tool, doc, repo or environment
        #[arg(long)]
        kind: Option<String>,
        /// The skill, tool or repo at fault
        #[arg(long)]
        target: Option<String>,
        /// Who can fix it: `owner/repo`, `third-party:<tool>`, `local-setup` or `personal`
        #[arg(long)]
        owner: Option<String>,
        /// The step and the exact command
        #[arg(long)]
        tried: Option<String>,
        /// What should have happened, and why
        #[arg(long)]
        expected: Option<String>,
        /// The exact error or output, only the lines that matter
        #[arg(long)]
        happened: Option<String>,
        /// What got you past it
        #[arg(long)]
        workaround: Option<String>,
        /// What the owner should change
        #[arg(long)]
        suggested_fix: Option<String>,
        /// Output machine-readable JSON
        #[arg(long)]
        json: bool,
    },

    /// Open papercuts, most often seen first
    List {
        /// Closed ones too
        #[arg(long)]
        all: bool,
        /// Output machine-readable JSON
        #[arg(long)]
        json: bool,
    },

    /// Count one more sighting. A closed papercut is opened again
    Seen {
        /// Id shown by `papercut list`, or the file name
        id: String,
        /// What differed this time
        #[arg(long)]
        note: Option<String>,
        /// Output machine-readable JSON
        #[arg(long)]
        json: bool,
    },

    /// Close a papercut by saying what it became. Prefer a check, then a rule, then a drop
    Close {
        /// Id shown by `papercut list`, or the file name
        id: String,
        /// What it became
        #[arg(long = "as", value_enum, value_name = "OUTCOME")]
        outcome: Outcome,
        /// PR, commit or file with the check or rule (required for `check`)
        #[arg(long)]
        link: Option<String>,
        /// Why it cannot be a check (`rule`), or is not worth one (`drop`). Required for both
        #[arg(long)]
        why: Option<String>,
        /// Output machine-readable JSON
        #[arg(long)]
        json: bool,
    },
}

#[derive(Debug, Subcommand)]
pub enum WorktreeAction {
    /// Create a writable git worktree on a new (or existing) branch from a git source
    Add {
        /// Source name, or a skill/command/rule name (`<name>`, `/command`, `<source>:<name>`, `<plugin>:<name>`)
        target: String,
        /// Branch name to create or check out (e.g. `papercut/fix-review`)
        branch: String,
        /// Base git ref to branch from (defaults to the source's tracked upstream branch)
        #[arg(long)]
        base: Option<String>,
        /// Custom directory for the worktree (defaults to ~/.local/share/librarian/worktrees/<source>/<branch>)
        #[arg(long, value_name = "DIR")]
        path: Option<String>,
        /// Output machine-readable JSON
        #[arg(long)]
        json: bool,
    },

    /// List active worktrees created from configured git sources
    List {
        /// Specific source name (defaults to all git sources)
        source: Option<String>,
        /// Output machine-readable JSON
        #[arg(long)]
        json: bool,
    },

    /// Remove a worktree created from a git source
    Remove {
        /// Worktree path, branch name, or `<source>:<branch>`
        target: String,
        /// Force removal even with uncommitted changes
        #[arg(long)]
        force: bool,
        /// Output machine-readable JSON
        #[arg(long)]
        json: bool,
    },
}

#[derive(Debug, Subcommand)]
pub enum CloudAction {
    /// For the environment's setup script, which runs once per build without the environment's
    /// variables: link librarian into --link-dir so hooks find it, make `librarian cloud session`
    /// the first SessionStart hook (replacing an older `librarian-bootstrap` hook), and apply
    /// `claude-settings --apply --usage-hook`. Then run each repo's scripts/cloud-setup.sh as
    /// `librarian cloud repos` does; one that fails is a warning, and the session tries it again
    Setup {
        /// The config repo each session clones. Without it, sessions get the team skills Milestone
        /// serves, and need no GitHub token
        #[arg(long, value_name = "URL")]
        remote: Option<String>,
        /// The environment variable with a GitHub token that can read the config repo and the
        /// sources (read only when git asks, never stored)
        #[arg(long, value_name = "NAME", default_value = crate::cloud::DEFAULT_TOKEN_ENV)]
        token_env: String,
        /// Where to link the binary
        #[arg(long, value_name = "DIR", default_value = crate::cloud::DEFAULT_LINK_DIR)]
        link_dir: PathBuf,
        /// Output machine-readable JSON
        #[arg(long)]
        json: bool,
    },

    /// The SessionStart hook `cloud setup` adds. Updates librarian to the latest release (unless
    /// LIBRARIAN_NO_UPDATE_CHECK is set), gives the token in --token-env to the config repo and
    /// each https://github.com source (a git credential helper per exact repo), clones the
    /// config (or, when it is already there, pulls it as `librarian pull` does; without --remote,
    /// writes one with the skills Milestone serves), runs `librarian
    /// update` (team sources at their latest commit), reports how it went to Milestone when there
    /// is a usage token, then prints `librarian status --warn`.
    /// Always exits 0 and prints `librarian: skills synced` plus a line telling the agent to run
    /// `librarian pull` for skills saved or published later, or
    /// `librarian: setup failed (...)`. Repos whose scripts/cloud-setup.sh or lockfiles changed
    /// since it last succeeded get `librarian cloud repos` in the background. Details go to cloud-session.log in the data folder
    Session {
        /// The config repo to clone. Without it, the config is one `milestone` source
        #[arg(long, value_name = "URL")]
        remote: Option<String>,
        /// The environment variable with the GitHub token
        #[arg(long, value_name = "NAME", default_value = crate::cloud::DEFAULT_TOKEN_ENV)]
        token_env: String,
    },

    /// Run scripts/cloud-setup.sh (a repo's own packages) in the current repo, or in each repo
    /// directly in the current folder, all at the same time. Skips a repo whose script and
    /// lockfiles are unchanged since it last succeeded. Exits 1 when a script fails
    Repos {
        /// Output machine-readable JSON
        #[arg(long)]
        json: bool,
    },
}
