#!/bin/bash
# This repo's setup in a Claude Code cloud environment, run by `librarian cloud setup`.
# Builds once, so `cargo test` and `cargo clippy` start warm.
set -e
cargo build --locked
