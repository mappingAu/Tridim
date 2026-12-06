#!/usr/bin/env bash
# Real xdg-shell + wl_shm clients: toplevel mapping/input and popup/subsurface
# compositing both map into the Tridim host.
set -euo pipefail
ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
cd "$ROOT"
if [[ -x "$ROOT/.toolchain/cargo/bin/cargo" ]]; then
  export CARGO_HOME="$ROOT/.toolchain/cargo" RUSTUP_HOME="$ROOT/.toolchain/rustup"
  export PATH="$CARGO_HOME/bin:$PATH"
fi
cargo test -p tridim-wayland --test real_client --test popup_subsurface --test clipboard --test primary_selection --test popup_reposition -- --nocapture
