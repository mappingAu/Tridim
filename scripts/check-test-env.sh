#!/usr/bin/env bash
# Guard for session-level tests. Headless unit tests are safe anywhere.
set -euo pipefail
if [[ "${TRIDIM_ALLOW_BARE_METAL:-0}" == "1" ]]; then
  echo "override: allowing bare-metal session test (explicit user consent)" >&2
  exit 0
fi
if command -v systemd-detect-virt >/dev/null 2>&1; then
  kind="$(systemd-detect-virt --container 2>/dev/null || true)"
  if [[ "$kind" == "none" || -z "$kind" ]]; then
    echo "refusing session test: not inside a container" >&2
    echo "use a VM/container; headless tests are unaffected" >&2
    exit 1
  fi
fi
echo "virtualized/container environment detected"
