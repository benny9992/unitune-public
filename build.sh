#!/usr/bin/env sh
set -eu
cd "$(dirname "$0")"
cargo fmt --all -- --check
cargo test --workspace --locked
cargo clippy --workspace --all-targets --locked -- -D warnings
cargo build --release --locked
