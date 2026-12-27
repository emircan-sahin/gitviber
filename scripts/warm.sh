#!/bin/bash
# Builds what every worktree starts from: the checks, the tests and the snapshot app of all crates.
# Run it in the main checkout after a merge; `prx wt pool`, `prx wt add` and `prx wt warm` clone its
# target/, so a new worktree builds only our own crates again, not gpui's hundreds of dependencies.
#
#   scripts/warm.sh
set -euo pipefail
cd "$(dirname "$0")/.."

cargo check --workspace --locked --all-targets
cargo nextest run --workspace --locked --tests --no-run
cargo build -p gitviber --features snapshot --locked

# Builds that newer ones replaced. It leaves a target/ alone that cargo is working in.
if command -v prx >/dev/null; then prx wt gc "$PWD"; fi
