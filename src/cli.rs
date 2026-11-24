use clap::{Parser, Subcommand};

use crate::config::{ArtifactKind, Target};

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
    /// Create a starter ~/.config/librarian/librarian.toml
    Init {
        /// Overwrite an existing librarian.toml
        #[arg(long)]
        force: bool,
    },

    /// Show skill, command and rule version/drift matrix across CLIs
    Status {
        /// Query git remotes to check for newer upstream commits
        #[arg(long)]
        remote: bool,
        /// Include unmanaged on-disk skills, commands and rules as rows
        #[arg(long)]
        all: bool,
        /// Exit with status 1 when something needs attention (for hooks and CI)
        #[arg(long)]
        check: bool,
        /// With --check: print only the problems (nothing when all is well)
        #[arg(long, short = 'q')]
        quiet: bool,
        /// Output machine-readable JSON
        #[arg(long)]
        json: bool,
    },

    /// Materialize librarian.lock into all configured CLI folders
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

    /// Pull latest upstream commits, update librarian.lock, and sync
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
        /// Git URL, GitHub owner/repo shorthand (e.g. techguysServers/skills), or a local path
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
        /// Web page template for `librarian view`, e.g. "https://<deploy>/#/{kinds}/{plugin}/{name}"
        #[arg(long)]
        web: Option<String>,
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

    /// Create a personal skill, command or rule (in the `personal` source next to librarian.toml)
    New {
        /// What to create
        kind: ArtifactKind,
        /// Name (lowercase letters, digits and hyphens; max 64 characters)
        name: String,
        /// One-line description: what it does and when to use it
        #[arg(long, short = 'd')]
        description: Option<String>,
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

    /// Check skills against the Agent Skills spec and each CLI's limits, find broken references,
    /// duplicates, drift and context cost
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

    /// Read a skill, command or rule without raw markdown: opens its page on GitHub (or the
    /// source's `web` page), or renders just that item locally when it has no web page
    View {
        /// Name, `/command` or `plugin:name`
        name: String,
        /// Use the local page even when the item has a web page
        #[arg(long)]
        local: bool,
        /// Print the link instead of opening a browser
        #[arg(long)]
        print: bool,
        /// Usage window in days shown on a local page
        #[arg(long, default_value_t = 30)]
        days: u32,
    },

    /// Print the rules a CLI should get, for CLIs with no global rules file (Cursor: paste into
    /// Settings > Rules > User Rules)
    Rules {
        /// CLI to render rules for
        #[arg(long, default_value = "cursor")]
        target: Target,
    },
}
