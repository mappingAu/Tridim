#!/usr/bin/env bash
# Wait until a backup destination is writable (it may be an NTFS drive that
# udisks mounted read-only, or not mounted yet), then run the verified handover
# backup into it.
#
# Usage: scripts/backup-retry.sh <destination-dir> [--interval SECONDS] [--timeout SECONDS]
#
# Default: destination /run/media/mapping/B3636275AF49E5F0/bkups,
# interval 10 s, timeout 3600 s (1 h). Exits 124 on timeout.
# On an NTFS volume that udisks mounted read-only, run this once from a normal
# terminal (no sandbox) after mounting; see docs/HANDOVER.md §7.
set -euo pipefail

ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
DEST="${1:-/run/media/mapping/B3636275AF49E5F0/bkups}"
shift || true
INTERVAL=10
TIMEOUT=3600
while [[ $# -gt 0 ]]; do
    case "$1" in
        --interval) INTERVAL="$2"; shift 2 ;;
        --timeout) TIMEOUT="$2"; shift 2 ;;
        *) echo "unknown argument: $1" >&2; exit 2 ;;
    esac
done

probe() {
    local f="$DEST/.tridim-write-probe.$$"
    if ( : > "$f" ) 2>/dev/null; then
        rm -f "$f"
        return 0
    fi
    return 1
}

if probe; then
    echo "destination writable: $DEST"
else
    echo "waiting for a writable destination: $DEST (every ${INTERVAL}s, timeout ${TIMEOUT}s)"
    START=$(date +%s)
    while ! probe; do
        NOW=$(date +%s)
        if (( NOW - START >= TIMEOUT )); then
            echo "timeout: $DEST is still not writable (read-only mount or not mounted)" >&2
            echo "hint: run 'udisksctl mount -b /dev/sdb2' from a normal terminal and check 'mount | grep sdb2' for 'ro,'" >&2
            exit 124
        fi
        sleep "$INTERVAL"
    done
    echo "destination became writable after $(( $(date +%s) - START ))s"
fi

# Only start the backup once a writable destination proved it can store files.
exec "$ROOT/scripts/backup-workspace.sh" "$DEST"
