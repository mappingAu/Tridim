#!/usr/bin/env bash
set -euo pipefail
ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
cd "$ROOT"
if [[ -x "$ROOT/.toolchain/cargo/bin/cargo" ]]; then
  export CARGO_HOME="$ROOT/.toolchain/cargo"
  export RUSTUP_HOME="$ROOT/.toolchain/rustup"
  export PATH="$CARGO_HOME/bin:$PATH"
fi
mkdir -p dist
cargo build --release --locked -p tridim-cli
./target/release/tridim --config contrib/tridim.kdl bench \
  --windows 24 --layers 4 --frames 120 --width 960 --height 540 \
  --supersample 1 --p99-gate-ms 50 | tee dist/perf.json
