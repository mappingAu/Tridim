#!/usr/bin/env bash
# Headless socket smoke: start the real server, connect the Python client,
# verify handshake/create/touch/focus events, and clean up.
set -euo pipefail
ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
cd "$ROOT"
if [[ -x "$ROOT/.toolchain/cargo/bin/cargo" ]]; then
  export CARGO_HOME="$ROOT/.toolchain/cargo" RUSTUP_HOME="$ROOT/.toolchain/rustup"
  export PATH="$CARGO_HOME/bin:$PATH"
fi
cargo build --release --locked -p tridim-cli >/dev/null
SOCK="$ROOT/target/tridim-smoke.sock"
LOG="$ROOT/target/tridim-smoke-server.log"
rm -f "$SOCK" "$LOG"
./target/release/tridim --config contrib/tridim.kdl run \
  --socket "$SOCK" --demo-windows 2 --demo-layer --probe-layers --duration 15 \
  > "$LOG" 2>&1 &
SPID=$!
cleanup() { kill "$SPID" 2>/dev/null || true; wait "$SPID" 2>/dev/null || true; rm -f "$SOCK"; }
trap cleanup EXIT
for _ in $(seq 1 50); do
  [[ -S "$SOCK" ]] && break
  sleep 0.1
done
[[ -S "$SOCK" ]] || { echo "server did not create $SOCK"; cat "$LOG"; exit 1; }
OUT="$(TRIDIM_DEMO_SECONDS=2 timeout 8 python3 examples/tridim_layer_client.py "$SOCK")"
printf '%s\n' "$OUT"
grep -q 'welcome:' <<<"$OUT"
grep -q 'created:' <<<"$OUT"
grep -q "'type': 'touch'" <<<"$OUT"
grep -q "focus" <<<"$OUT"
echo "headless API smoke: ok"
