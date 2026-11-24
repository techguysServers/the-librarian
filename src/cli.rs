use clap::{Parser, Subcommand};

use crate::config::Target;

#[derive(Debug, Parser)]
#[command(
    name = "librarian",
    version,
    about = "The Librarian - manage AI agent skills and slash commands across CLIs"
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

    /// Show skill and command version/drift matrix across CLIs
    Status {
        /// Query git remotes to check for newer upstream commits
        #[arg(long)]
        remote: bool,
        /// Include unmanaged on-disk skills and commands as rows
        #[arg(long)]
        all: bool,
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

    /// Add a git skill/plugin repository to librarian.toml, lock it, and sync
    Add {
        /// Git URL or GitHub owner/repo shorthand (e.g. techguysServers/skills)
        repo: String,
        /// Custom source name (defaults to repository name)
        #[arg(long)]
        name: Option<String>,
        /// Branch, tag, or commit ref to track
        #[arg(long = "ref")]
        git_ref: Option<String>,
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
        /// Preview without writing CLI files
        #[arg(short = 'n', long)]
        dry_run: bool,
        /// Overwrite conflicting unmanaged files during initial sync
        #[arg(long)]
        force: bool,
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
    },
}
