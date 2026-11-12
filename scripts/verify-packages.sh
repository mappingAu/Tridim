#!/usr/bin/env bash
set -euo pipefail
ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
cd "$ROOT"
shopt -s nullglob
debs=(dist/*.deb); rpms=(dist/*.rpm); arch=(dist/*.pkg.tar.zst)
test ${#debs[@]} -gt 0 && test ${#rpms[@]} -gt 0 && test ${#arch[@]} -gt 0
for f in "${debs[@]}"; do echo "== $f"; ar t "$f"; done
for f in "${rpms[@]}"; do echo "== $f"; rpm -qpl "$f"; done
for f in "${arch[@]}"; do echo "== $f"; tar -tf "$f"; done
(cd dist && sha256sum -c SHA256SUMS)
dist/stage/usr/bin/tridim --config dist/stage/usr/share/tridim/tridim.kdl check-config
echo "== extracted deb smoke"
TMP="$(mktemp -d)"; trap 'rm -rf "$TMP"' EXIT
(cd "$TMP" && ar x "$ROOT/${debs[0]}" && mkdir root && tar --zstd -xf data.tar.zst -C root)
"$TMP/root/usr/bin/tridim" --config "$TMP/root/usr/share/tridim/tridim.kdl" check-config
test -f "$TMP/root/usr/share/man/man1/tridim.1.gz"
test -x "$TMP/root/usr/bin/tridim-nested"
test -f "$TMP/root/usr/share/man/man1/tridim-nested.1.gz"
echo "== extracted arch smoke"
TMP2="$(mktemp -d)"; trap 'rm -rf "$TMP" "$TMP2"' EXIT
tar --zstd -xf "${arch[0]}" -C "$TMP2"
"$TMP2/usr/bin/tridim" --config "$TMP2/usr/share/tridim/tridim.kdl" check-config
"$TMP2/usr/bin/tridim-nested" --help >/dev/null
