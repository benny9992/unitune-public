#!/bin/bash
# Builds the dash on the Pi itself, from a copy of the unitune repository.
# Only needed without the ready-made card image. Run as your normal user
# from the repository folder:
#   bash crates/dash/pi/build-on-pi.sh
# It installs build tools with apt and Rust with rustup, then builds
# target/release/unitune-dash. The first build takes a while on a Pi 4.
set -euo pipefail
cd "$(dirname "$0")/../../.."

sudo apt-get update
sudo apt-get install -y --no-install-recommends \
    build-essential pkg-config curl ca-certificates git

if ! command -v cargo >/dev/null; then
    curl --proto '=https' --tlsv1.2 -sSf https://sh.rustup.rs | sh -s -- -y --profile minimal
    # shellcheck disable=SC1091
    . "$HOME/.cargo/env"
fi

# rust-toolchain.toml picks the same Rust version as the PC build.
cargo build --release -p unitune-dash
echo
echo "Built: $(pwd)/target/release/unitune-dash"
echo "Install: sudo bash crates/dash/pi/install-on-pi.sh target/release/unitune-dash"
