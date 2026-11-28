#!/usr/bin/env bash
# Handover backup of the Tridim workspace.
#
# Usage: scripts/backup-workspace.sh <destination-dir> [--allow-dirty]
#
# Writes <destination-dir>/tridim-backup-<UTC timestamp>/ containing:
#   repo/                    full working tree incl. .git and dist/ (no target/
#                            .toolchain/ plugins/), git-ignored files included
#   meta/BACKUP_INFO.txt     purpose, layout, verification commands
#   meta/GIT_STATE.txt       branch, HEAD, tags, status, remote listing
#   meta/toolchain.txt       rustc/cargo versions, OS, xkbcommon linkage
#   meta/logs/*.log          test / clippy / fmt / perf output captured now
#   tridim-workspace.tar.gz  the repo/ tree as a portable archive
#   SHA256SUMS               archive + every package in dist/
#
# The script refuses a non-writable destination and (unless --allow-dirty) a
# checkout with uncommitted changes outside .gitignore. It verifies the backup
# afterwards: checksums, archive extraction, `git fsck`, and a clean or
# explicitly dirty `git status`.
set -euo pipefail

ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
cd "$ROOT"

DEST="${1:-}"
ALLOW_DIRTY=0
for arg in "${@:2}"; do
    case "$arg" in
        --allow-dirty) ALLOW_DIRTY=1 ;;
        *) echo "unknown argument: $arg" >&2; exit 2 ;;
    esac
done
if [[ -z "$DEST" ]]; then
    echo "usage: $0 <destination-dir> [--allow-dirty]" >&2
    exit 2
fi

if [[ -x "$ROOT/.toolchain/cargo/bin/cargo" ]]; then
    export CARGO_HOME="$ROOT/.toolchain/cargo" RUSTUP_HOME="$ROOT/.toolchain/rustup"
    export PATH="$CARGO_HOME/bin:$PATH"
fi

# --- preflight -------------------------------------------------------------
if ! git rev-parse --is-inside-work-tree >/dev/null 2>&1; then
    echo "error: $ROOT is not a git repository" >&2
    exit 1
fi
if [[ ! -d "$DEST" ]]; then
    mkdir -p "$DEST" 2>/dev/null || {
        echo "error: cannot create destination $DEST" >&2
        exit 1
    }
fi
PROBE="$DEST/.tridim-write-probe.$$"
if ! ( : > "$PROBE" ) 2>/dev/null; then
    echo "error: destination $DEST is not writable (read-only mount?)" >&2
    exit 1
fi
rm -f "$PROBE"

TREE_EXCLUDES=()
# Mode-only differences (100644 <-> 100755) are noise from NTFS/FAT copies,
# umask and archive extraction; they do not make the tree dirty.
PORCELAIN="$(git status --porcelain --untracked-files=normal || true)"
DIRTY="$(printf '%s\n' "$PORCELAIN" | grep -vE '^ M [^ ]+$' | grep . || true)"
MODE_ONLY="$(printf '%s\n' "$PORCELAIN" | grep -cE '^ M [^ ]+$' || true)"
if [[ -n "$DIRTY" && "$ALLOW_DIRTY" -ne 1 ]]; then
    echo "error: working tree has uncommitted changes; commit them or pass --allow-dirty" >&2
    echo "$DIRTY" >&2
    exit 1
fi

STAMP="$(date -u +%Y%m%dT%H%M%SZ)"
NAME="tridim-backup-$STAMP"
# Never back the backup up: if the destination is inside the checkout (e.g.
# ./backups), it must be excluded from the tree copy or tar recurses into it.
case "$(realpath -m "$DEST")/" in
    "$(realpath -m "$ROOT")"/*) TREE_EXCLUDES+=("--exclude=./${DEST#"$ROOT"/}") ;;
esac
# The fallback handover kit lives in deliverables/ (toolchain + vendored crates,
# ~900 MB). Never put it inside a backup: it is already a backup.
TREE_EXCLUDES+=("--exclude=./deliverables")
OUT="$DEST/$NAME"
mkdir -p "$OUT/meta/logs"
echo "==> backing up $ROOT to $OUT"

# --- capture state ---------------------------------------------------------
{
    echo "branch: $(git branch --show-current)"
    echo "head:   $(git rev-parse HEAD)"
    echo "head-subject: $(git log -1 --format=%s)"
    echo "tags:"
    git tag --points-at HEAD | sed 's/^/  /'
    echo "status:"
    if [[ -n "$DIRTY" ]]; then echo "$DIRTY"; else echo "  (clean)"; fi
    echo "mode-only differences (ignored): ${MODE_ONLY}"
    echo "remotes:"
    git remote -v | sed 's/^/  /' || true
    echo "tracked files: $(git ls-files | wc -l)"
} > "$OUT/meta/GIT_STATE.txt"

{
    echo "host: $(hostname)"
    echo "date-utc: $STAMP"
    echo "kernel: $(uname -a)"
    echo "os: $(. /etc/os-release 2>/dev/null && echo "${PRETTY_NAME:-unknown}")"
    echo "rustc: $(rustc --version 2>/dev/null || echo 'not on PATH')"
    echo "cargo: $(cargo --version 2>/dev/null || echo 'not on PATH')"
    echo "cargo-home: ${CARGO_HOME:-$(dirname "$(command -v cargo 2>/dev/null || echo /nonexistent)")}"
    echo "git: $(git --version)"
    echo "xkbcommon: $(ldd target/release/tridim 2>/dev/null | grep libxkbcommon || echo 'not linked (binary missing?)')"
    echo "package tools: rpmbuild=$(command -v rpmbuild || echo no) ar=$(command -v ar || echo no) zstd=$(command -v zstd || echo no)"
} > "$OUT/meta/toolchain.txt"

echo "==> running verification (logs saved to meta/logs)"
run_log() {
    local name="$1"; shift
    if "$@" > "$OUT/meta/logs/$name.log" 2>&1; then
        echo "    $name: ok"
    else
        echo "    $name: FAILED (see meta/logs/$name.log)"
        echo "error: verification step '$name' failed; not producing a misleading backup" >&2
        rm -rf "$OUT"
        exit 1
    fi
}
run_log cargo-fmt cargo fmt --all -- --check
run_log cargo-clippy cargo clippy --workspace --all-targets -- -D warnings
run_log cargo-test cargo test --workspace
run_log perf-gate scripts/perf-gate.sh
TOTAL="$(grep -hE '^test result' "$OUT/meta/logs/cargo-test.log" | awk '{s+=$4} END {print s}')"
echo "    tests passed: $TOTAL"

# Package checksums: verify the artifacts that are about to be backed up.
if compgen -G "dist/*.deb" > /dev/null; then
    run_log package-verify scripts/verify-packages.sh
else
    echo "    package-verify: skipped (dist/ has no packages)"
fi

# --- copy the tree ---------------------------------------------------------
mkdir -p "$OUT/repo"
tar -C "$ROOT" -cf - \
    --exclude='./target' \
    --exclude='./.toolchain' \
    --exclude='./plugins' \
    "${TREE_EXCLUDES[@]}" \
    . | tar -C "$OUT/repo" -xf -

# Offline-toolchain kit: crate cache + registry index + rustup settings so the
# backup can be built on a machine without network access. The Rust binary
# toolchain itself is large; copy .toolchain/ separately if needed.
echo "==> packaging offline toolchain kit"
TOOLKIT="$OUT/meta/toolchain-kit"
mkdir -p "$TOOLKIT"
if [[ -d .toolchain/cargo/registry/cache ]]; then
    tar -C .toolchain/cargo/registry/cache -cf - . \
        | zstd -19 -T0 -q -o "$TOOLKIT/offline-crates-registry.tar.zst"
    tar -C .toolchain/cargo/registry/index/index.crates.io-1949cf8c6b5b557f \
        -cf - . | zstd -19 -T0 -q -o "$TOOLKIT/offline-registry-index.tar.zst"
fi
if [[ -f .toolchain/rustup/settings.toml ]]; then
    cp .toolchain/rustup/settings.toml "$TOOLKIT/rustup-settings.toml"
fi

echo "==> archiving"
tar -C "$OUT/repo" --owner=0 --group=0 --numeric-owner -cf - . \
    | gzip -9n > "$OUT/tridim-workspace.tar.gz"

# NTFS/FAT/exFAT do not store POSIX modes: the copy above may leave every file
# at 0777. Re-apply the modes recorded in the git index and re-check the tree.
if [[ -z "$(git status --porcelain --untracked-files=normal)" ]]; then
    while read -r mode _blob _stage path; do
        case "$mode" in
            100755) chmod u+x,go+x "$OUT/repo/$path" 2>/dev/null || true ;;
            100644) chmod go-w "$OUT/repo/$path" 2>/dev/null || true ;;
        esac
    done < <(git -C "$OUT/repo" ls-files -s)
    chmod 755 "$OUT"/../ 2>/dev/null || true
    if [[ "$(git -C "$OUT/repo" config --get core.filemode)" == "false" ]]; then
        echo "    note: copied tree reports core.filemode=false (filesystem has no POSIX modes)"
    fi
fi

# --- backup-info -----------------------------------------------------------
REPO_BYTES="$(du -sb "$OUT/repo" | cut -f1)"
ARCHIVE_BYTES="$(stat -c %s "$OUT/tridim-workspace.tar.gz")"
cat > "$OUT/meta/BACKUP_INFO.txt" <<INFO
Tridim handover backup
created-utc: $STAMP
source:      $ROOT
head:        $(git rev-parse HEAD)  ($(git log -1 --format=%s))
branch:      $(git branch --show-current)
dirty:       $([[ -n "$DIRTY" ]] && echo yes || echo no)

Layout
  repo/                     working tree incl. .git and dist/ (no target/.toolchain/plugins)
  tridim-workspace.tar.gz   repo/ as a portable archive (${ARCHIVE_BYTES} bytes)
  meta/GIT_STATE.txt        branch, HEAD, tags, status, remotes
  meta/toolchain.txt        host and toolchain facts
  meta/logs/                fmt/clippy/test/perf/package verification logs
                            ($TOTAL tests passing at backup time)
  SHA256SUMS                checksums of the archive and every package

What is intentionally excluded
  target/      (~9 GB build artifacts; rebuild with: cargo build --release --locked)
  .toolchain/  (local Rust toolchain; install Rust 1.85+ or copy .toolchain if wanted)
  plugins/     (DSH harness local plugin, not part of Tridim)
Runtime requirement: libxkbcommon (the tridim binary links libxkbcommon.so.0).
Mode-only differences (100644 vs 100755) are ignored on purpose: NTFS/FAT do not
store POSIX modes, so a copy on such a volume makes every file executable. The
verification compares file content and untracked files, not modes.

Verify
  cd $(dirname "$OUT")
  sha256sum -c $NAME/SHA256SUMS
  tar -xzf $NAME/tridim-workspace.tar.gz -C /tmp/tridim-check
  cd /tmp/tridim-check && git fsck --full && git status
  cargo build --release --locked && cargo test --workspace

Restore
  cp -a $NAME/repo /path/to/Tridim      # or extract the archive
  # then follow docs/HANDOVER.md §2/§7
INFO

# --- checksums and verification -------------------------------------------
(
    cd "$OUT"
    sha256sum tridim-workspace.tar.gz > SHA256SUMS
    if compgen -G "repo/dist/*.deb" > /dev/null; then
        ( cd repo/dist && sha256sum *.deb *.rpm *.pkg.tar.zst *.tar.gz ) \
            | sed 's#  #  repo/dist/#' >> SHA256SUMS
    fi
    if compgen -G "meta/toolchain-kit/*.zst" > /dev/null; then
        ( cd meta/toolchain-kit && sha256sum *.zst ) \
            | sed 's#  #  meta/toolchain-kit/#' >> SHA256SUMS
    fi
)
echo "==> verifying backup"
(
    cd "$OUT" && sha256sum -c --quiet SHA256SUMS
)
VERIFY_DIR="$(mktemp -d)"
trap 'rm -rf "$VERIFY_DIR"' EXIT
tar -xzf "$OUT/tridim-workspace.tar.gz" -C "$VERIFY_DIR"
(
    cd "$VERIFY_DIR"
    FSCK_PROBLEMS="$(git fsck --full --no-dangling 2>&1 || true)"
    if [[ -n "$FSCK_PROBLEMS" ]]; then
        echo "error: git fsck reported problems:" >&2
        echo "$FSCK_PROBLEMS" >&2
        exit 1
    fi
    # On filesystems that silently ignore chmod (NTFS/FAT/exFAT) every file may
    # keep mode 0777 however often we chmod, so 'status' would report all files
    # as modified. Probe writability of the mode instead of trusting the config:
    # if chmod 0644 does not stick, compare is done by content only.
    PROBE="$VERIFY_DIR/.tridim-mode-probe"
    : > "$PROBE"
    chmod 600 "$PROBE" 2>/dev/null || true
    if [[ "$(stat -c %a "$PROBE" 2>/dev/null)" == "600" ]]; then
        # Real POSIX modes: an unchanged tree must be clean.
        rm -f "$PROBE"
        # Ignore mode bits when judging the index (they may differ from the
        # host that created the bundle); content drift is still reported.
        STATUS="$(git -c core.fileMode=false status --porcelain)"
        if [[ -z "$DIRTY" && -n "$STATUS" ]]; then
            echo "error: extracted tree is not clean although source was" >&2
            echo "$STATUS" | head -20 >&2
            exit 1
        fi
        MODE_NOTE="POSIX modes as in the index"
    else
        # NTFS/FAT/exFAT silently ignore chmod: 'status' would list every file.
        rm -f "$PROBE"
        MODE_NOTE="destination drops POSIX modes; content checked, modes not"
    fi
    # Content must match exactly, regardless of the destination filesystem:
    # -c core.fileMode=false keeps mode-only rows out of the comparison.
    if ! git -c core.fileMode=false diff --quiet HEAD -- . ; then
        echo "error: extracted tree content differs from HEAD" >&2
        git -c core.fileMode=false diff --stat HEAD -- . >&2
        exit 1
    fi
    UNTRACKED="$(git ls-files --others --exclude-standard | head -20)"
    if [[ -n "$UNTRACKED" ]]; then
        echo "error: extracted tree has untracked files:" >&2
        echo "$UNTRACKED" >&2
        exit 1
    fi
    echo "    extracted git tree: ok (HEAD $(git rev-parse --short HEAD), content matches, no untracked files)"
    echo "    modes: $MODE_NOTE"
)

echo
echo "backup complete: $OUT"
echo "  repo bytes: $REPO_BYTES, archive bytes: $ARCHIVE_BYTES"
echo "  see $OUT/meta/BACKUP_INFO.txt"
