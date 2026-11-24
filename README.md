# The Librarian

Rust CLI for managing global AI agent skills (`SKILL.md`) and workflow slash commands across CLIs (`claude`, `cursor`, `codex`, `gemini`, `agents`) with version, drift, and duplicate visibility.

## Install

```bash
cargo install --path .
```

## Quick Start

```bash
librarian init

# Add TechGuys skills for Cursor, Codex, and Gemini (skip Claude if Claude manages it via native plugin)
librarian add techguysServers/skills \
  --name techguys \
  --plugin engineering,project-management \
  --targets cursor,codex,gemini

# Inspect version & drift matrix across all CLIs (including Claude's native plugin cache)
librarian status
librarian status --remote
librarian status --all --json

# Pull latest upstream commits, update librarian.lock, and sync
librarian update

# Deterministic sync from librarian.lock (safe: never overwrites drifted/unmanaged files without --force)
librarian sync
librarian sync --dry-run
```

## Multi-Computer Setup

Commit `~/.config/librarian/librarian.toml` and `~/.config/librarian/librarian.lock` in a private git repo. On any new computer:

```bash
git clone <your-librarian-config-repo> ~/.config/librarian
librarian sync
```

## Files

- `~/.config/librarian/librarian.toml` - Declarative sources and target CLIs.
- `~/.config/librarian/librarian.lock` - Pinned commit SHAs, semvers, and source hashes.
- `~/.local/share/librarian/sources/` - Cached git clones (not committed).
- `~/.local/share/librarian/state.json` - Per-machine installed-file ownership hashes (not committed).
