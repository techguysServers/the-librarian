# Working on The Librarian

This repo is the source of the `librarian` Rust CLI. `README.md` is the user guide and `SPEC.md`
is the behavior contract.

`skills/librarian/SKILL.md` is a **product file**: the skill built into the binary (`builtin.rs`)
that `librarian sync` installs into users' CLIs to teach their agents the commands. It is not
guidance for working on this repo. Edit it when commands or flags change, and keep it short,
because it is loaded in every session of every user.

## Commands

```bash
cargo build
cargo test                                   # unit tests in src/, end-to-end tests in tests/
cargo clippy --all-targets -- -D warnings    # CI fails on any warning
cargo run -q -- <args>                       # run the CLI, e.g. `cargo run -q -- status --help`
```

CI (`.github/workflows/ci.yml`) runs clippy and the tests on macOS, Linux and Windows.

## Rules

- **Never run the CLI against the real home folder** while developing. Commands like `sync`,
  `init`, `adopt` and `save` write into `~/.claude`, `~/.cursor` and the rest. Use a throwaway
  home: `H=$(mktemp -d "${TMPDIR:-/tmp}/lib.XXXX") && LIBRARIAN_HOME=$H cargo run -q -- init`.
  The `&&` stops the chain if `mktemp` fails (it does in some sandboxes); an empty
  `LIBRARIAN_HOME` is also refused by the CLI. Tests do the same: `tests/cli.rs`
  sets `LIBRARIAN_HOME`, and library tests use `LibrarianPaths::with_home(tempdir)`. Do not rely
  on `$HOME`, which Windows ignores.
- **README, SPEC, the `librarian` skill and `--help` must match the CLI.** A change to a command,
  flag, exit code or output state updates all four in the same change.
- **Cross-platform:**
  - Build paths with `Path::join` and expand `~` with `LibrarianPaths::resolve_user_path`.
    Recognize local paths with `paths::looks_like_local_path`, and canonicalize with
    `paths::canonicalize` (it strips Windows' `\\?\`).
  - Never hash raw bytes yourself: use `hash.rs`, which treats CRLF and LF alike.
  - Code that only works on Unix goes behind `#[cfg(unix)]`, with a fallback for other systems.
- **Safety contract (SPEC "Safety Rules"):**
  - Never overwrite or prune a drifted or unmanaged copy without `--force`.
  - A no-op sync leaves `librarian.lock` byte-identical.
- **Exit codes:**
  - 0 means done.
  - 1 means an error, or a failed check (`status --check`, `doctor`).
  - 2 means a sync finished but skipped something (`main.rs::sync_exit_code`).
- **No prompts.** Commands must run unattended: agents and hooks call them. Git runs with
  `GIT_TERMINAL_PROMPT=0`. Add `--json` to any new command that reports something.
- New behavior gets a test. End-to-end flows go in `tests/cli.rs` and run the real binary.

## Module map (`src/`)

| File | What it does |
|---|---|
| `main.rs` | Command handlers (`cmd_*`), exit codes, `init`/`save` git handling |
| `cli.rs` | clap definitions: every command, flag and its `--help` text |
| `config.rs` | `librarian.toml` (sources, targets) and the starter template |
| `lock.rs`, `state.rs` | `librarian.lock` (pinned commits, hashes) and per-machine `state.json` |
| `paths.rs` | Every folder: config, data, and each CLI's skills/commands/rules folders |
| `git.rs` | Calls to system `git` |
| `discovery.rs` | Finds skills, commands and rules in a source (marketplace or plain layout) |
| `sync.rs` | Plans and applies installs, drift and unmanaged detection, pruning |
| `translate.rs`, `refs.rs`, `rules.rs` | Per-CLI renderings, plugin-reference flattening, rules blocks |
| `hash.rs` | Content hashes (CRLF-normalized) |
| `frontmatter.rs` | Reads YAML frontmatter, with a fallback for invalid YAML |
| `scaffold.rs` | `new` templates, `adopt` |
| `fork.rs` | `new --from`: copying an item, frontmatter rewrite, `forked-from` |
| `status.rs`, `output.rs` | The status matrix and all human-readable printing |
| `doctor.rs` | Health checks and their hints |
| `explain.rs`, `stats.rs`, `inventory.rs`, `readers.rs`, `changes.rs` | `explain`, `stats`, skill measurements, which folders each CLI reads, `diff`/`update` changes |
| `claude_plugins.rs` | Read-only view of Claude Code's native plugins |
| `builtin.rs` | The `librarian` skill embedded in the binary, synced as a source named `librarian` |
