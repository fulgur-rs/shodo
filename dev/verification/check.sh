#!/usr/bin/env bash
# Run from the repository root. Leave generated sources and CBMC output outside it.
set -euo pipefail
export TMPDIR="$HOME/tmp"
mkdir -p "$TMPDIR"
work=$(mktemp -d -p "$TMPDIR")
trap 'rm -rf -- "$work"' EXIT
cargo run --locked --quiet --manifest-path dev/verification/Cargo.toml -- harness > "$work/ruby.rs"
cd "$work"
RUSTFLAGS="--edition=2024 -Aunexpected_cfgs" kani ruby.rs --output-format terse
