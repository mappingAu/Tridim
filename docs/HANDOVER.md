# 10 — Handover guide (for the next maintainer)

This document is the first thing to read if you are taking over Tridim. It
records the working environment, how to build and verify, the Git-workflow
conventions, and the traps found during the last documentation audit. It does
not replace the design documents; it tells you where to start and what is
true *right now*.

## 1. What you are inheriting

Tridim is a Rust workspace implementing a spatial, touch-first 3D window
manager. The repository is split into a platform-independent core and two
frontends:

| Crate / path | Role | State |
| --- | --- | --- |
| `crates/tridim-core` | scene graph, camera, layouts, snapping, gizmo, ray picking, touch/mouse/pen gesture engine | complete + tested |
| `crates/tridim-config` | strict KDL parser with line/column diagnostics, atomic hot reload, budgeted Rhai hosts | complete + tested |
| `crates/tridim-api` | 3D layer protocol v1 (framed JSON + SCM_RIGHTS), Rust client | complete + e2e |
| `crates/tridim-compositor` | headless runtime, focus/layer lifecycle, IPC broker, deterministic CPU renderer | complete + tested |
| `crates/tridim-wayland` | real xdg-shell/`wl_shm` host (Smithay, pure-Rust Wayland backend), SHM→scene texture upload, xdg_popup/wl_subsurface compositing, popup grab dismissal, seat input, one static `wl_output` | M1 bootstrap + real-client tests |
| `crates/tridim-nested` | `tridim-nested` winit/softbuffer presenter that runs Tridim inside an existing desktop window | VM-validated under Xvfb (render/input/resize/exit); touch/app matrix pending → **TD-025** |
| `crates/tridim-de` | 3D shell models: arc panel, notification stack, spatial launcher, hit testing | models + tests |
| `crates/tridim-cli` | the `tridim` binary | complete for headless use |

**Do not treat this as a daily-driver session yet.** The critical open items
(DRM/KMS, GPU + DMA-BUF, server-side decorations, IME, clipboard/DnD, shell
process, session/lock) are listed with severity, current behaviour and completion path
in [`../KNOWN_LIMITATIONS.md`](../KNOWN_LIMITATIONS.md) as **TD-001…TD-028**.
Every partial capability in the availability matrix in
[`00-overview.md`](00-overview.md#complete-availability-matrix) maps to one TD.

Claim discipline used in the docs: “implemented” means code + automated test
exists; “compile-checked” means it builds but was not run; “designed” means only
prose exists. Do not upgrade a claim without evidence in CI or a recorded
manual run.

## 2. Environment used for the last full verification

| Item | Value |
| --- | --- |
| Host OS | Fedora Linux 45 (container-sandboxed workspace) |
| Kernel | `7.3.6-300.fc45.x86_64`, x86_64, 4 vCPU, 8 GiB RAM |
| Rust | 1.99.1 stable, installed locally in `.toolchain/` (git-ignored) via rustup |
| Native libraries | `libxkbcommon.so.0`, `libEGL`, Mesa Vulkan ICDs, `rpmbuild`, `ar`, `zstd`, `tar`, `python3`, `qemu-kvm`/`virsh` available |
| Missing | Rust was not system-installed; no Wayland/Vulkan/libdrm `-devel` headers; **no display server** (no Wayland compositor, no Xvfb) |
| Forbidden | Running Tridim on the physical machine under test — use a VM or container |
| VM available (2026-12-05) | VirtualBox 7.2.22 VM `Fedora Minimal with GuestAddon` (Fedora 45, 4 vCPU, 3 GiB, VMSVGA, Guest Additions 7.2.22). SSH: `127.0.0.1:2222` (NAT forward) as `fedora` with `~/.ssh/tridim_vm_key`; Xvfb + weston-terminal were used for TD-025. The VM has an empty password for `fedora` on the console. The host KDE Plasma Wayland session may be used **only** for nested `tridim-nested` testing; never log out, restart the compositor or take DRM master on the host. Host input tests use `scripts/uinput-type.c` and `scripts/uinput-touch.c` (need `/dev/uinput` write access); `tridim-nested --output HDMI-A-1` pins the window to the 1920x1200@1.25 touchscreen. `kdotool` needs dbus-1 development headers that are not installed. |

Rust lives in `.toolchain/` because the home directory was read-only. Any of
these commands reproduce the verification:

```sh
export CARGO_HOME=$PWD/.toolchain/cargo RUSTUP_HOME=$PWD/.toolchain/rustup
export PATH=$CARGO_HOME/bin:$PATH

cargo test --workspace                     # 100 tests, all passing at handover
cargo clippy --workspace --all-targets -- -D warnings
cargo fmt --all -- --check
scripts/perf-gate.sh                       # CPU renderer gate, p99 < 50 ms
scripts/headless-api-smoke.sh              # real Unix-socket API + Python client
scripts/wayland-client-smoke.sh            # real xdg-shell/wl_shm client e2e
packaging/build-packages.sh                # deb + rpm + Arch + source tarball
scripts/verify-packages.sh                 # unpack and smoke-test all packages
```

On a machine with network access, `podman run ... fedora:45` with
`libxkbcommon-devel` also works; see [QA §5](08-qa.md#5-vmcontainer-requirement).
If you install Rust system-wide, delete `.toolchain/` and drop the exports.

## 3. Git workflow

- `main` is the only long-lived branch; feature work happens on short-lived
  branches (`feat/drm-output`, `fix/popups`, …) and is merged back.
- Commit in small, verified steps. Before committing run `cargo fmt`,
  `clippy -D warnings`, and `cargo test --workspace`; package-affecting changes
  also run `packaging/build-packages.sh`.
- Keep documentation changes in the **same commit** as the code they describe.
  If you close a TD, update `KNOWN_LIMITATIONS.md`, the availability matrix in
  `docs/00-overview.md`, and `CHANGELOG.md` together.
- Tags follow `v<version>-<state>`; `v0.1.0-m1bootstrap` marks the import
  snapshot at the start of Git history.
- Commit identity is repository-local (`user.name`/`user.email` in
  `.git/config`); set your own before committing.
- **Never delete or force-push history** that a backup or another machine may
  rely on.

## 4. Known traps (found during the documentation audit)

These are real pitfalls verified in this environment; they cost time if you
meet them unaware.

1. **Linking `libxkbcommon` without `-devel`.** Only `libxkbcommon.so.0` is
   installed here. `crates/tridim-wayland/build.rs` searches common library
   directories and, if only the versioned `.so.0` exists, creates a linkable
   symlink in `OUT_DIR` and adds it to the link search path. On Fedora install
   `libxkbcommon-devel` instead.
2. **`XDG_RUNTIME_DIR` must be writable for the Wayland host test.** Smithay
   writes the XKB keymap into a tempfile under `XDG_RUNTIME_DIR` (unless the
   client supports sealed memfds). In a sandbox where `/run/user/<uid>` is
   read-only, the keymap write fails and keyboard input is silently never
   registered. The integration test points `XDG_RUNTIME_DIR` at its temp dir;
   do the same in your harness.
3. **The real-client test must roundtrip before focusing.** A client that binds
   its keyboard/pointer after mapping needs a display roundtrip (and a focus
   cycle, which `WaylandHost::focus_node` forces) before `key`/`enter` events
   are delivered.
4. **Wayland key codes are evdev codes, not XKB codes.** Forwarding evdev 30
   (`KEY_A`) arrives at the client as 22 in a v1 `wl_keyboard` — the test
   asserts the observed value; do not “fix” it by adding 8.
5. **The nested presenter and `tridim run --wayland` cannot share a socket.**
   Both bind a Wayland socket; the second fails with “already in use”. The
   nested presenter starts its own host.
6. **`target/` grows to ~9 GB.** Build artifacts are git-ignored and must not
   go into backups unless you deliberately want them (and have the space).
7. **Performance numbers vary with host load.** The CPU gate is 50 ms p99; the
   same workload measured 17.6 ms and, on a busier host, ~33 ms. Archive the
   JSON per run ([QA §4](08-qa.md#4-stress-and-performance-gates)).
8. **The packages are headless.** There is deliberately no
   `wayland-sessions/*.desktop` entry until DRM/KMS lands (TD-001); the sample
   systemd unit only starts the API server.
9. **Source tarball is complete for `cargo build --locked`** (it contains all
   `crates/*/Cargo.toml`); it is not a `makepkg` layout — the `PKGBUILD` uses
   the Git tag as its VCS source.
10. **System has no `cargo`/`rustc` on `PATH`** — always use the `.toolchain`
    exports above (or install Rust).
11. **Popup/subsurface commits can precede the parent's mapping.** The host
    parks a child surface's buffer until the parent node has a texture, then
    maps it on the parent's next commit (`refresh_children`). If you add a new
    child role, keep that path: creating the scene node eagerly panics with a
    missing parent.
12. **Keyboard codes are evdev, not XKB, at the backend boundary.** Pass
    `evdev + 8` to Smithay's `KeyboardHandle::input`; feeding evdev directly
    shifts every key by one row (a→u) and breaks Shift. `wl_keyboard.key`
    carries the evdev code, so the real-client test expects 30 for KEY_A.
13. **A fresh session needs `frame_windows_now()`.** Arc/ring layouts put
    windows at eye height (1.55 m) while the default camera targets the origin;
    without the initial snap, the first window is above the viewport. The
    nested presenter calls it once; a future DRM frontend must do the same.
14. **Data-device focus must follow keyboard focus.** `wl_data_device.set_selection`
    is denied for clients without keyboard focus, and the focused client only
    receives offers after `set_data_device_focus` (and `set_primary_focus`).
    Both are called from `SeatHandler::focus_changed`; wiring only the global
    gives clients that connect but never see/publish selections.
15. **Popups are dismissed on focus changes, not only explicit grabs.** The
    nested presenter sends `FocusNode` when the picked node changes; the host
    sends `popup_done` and removes the plane for every popup not containing the
    new target. Escape and background clicks/touches (no picked node) use
    `WaylandHost::dismiss_popups` explicitly. Test all three paths before
    changing the input routing.

## 5. Documentation map and conventions

| Document | Read when |
| --- | --- |
| [`../README.md`](../README.md) | first contact, build/run quickstart |
| [`00-overview.md`](00-overview.md) | architecture one-pager + availability matrix (normative status) |
| [`01-architecture.md`](01-architecture.md) | platform backends, session/lock/power, security model |
| [`02-api-spec.md`](02-api-spec.md) | 3D layer protocol (normative for protocol 1.0) |
| [`03-input-touch.md`](03-input-touch.md) | gesture table, sequence ownership, picking/depth policy, IME placement |
| [`04-config-scripting.md`](04-config-scripting.md) | KDL schema, hot reload, Rhai hooks, worked examples |
| [`05-implementation.md`](05-implementation.md) | crate map, algorithms, DMA-BUF/IME notes, risks |
| [`06-de-suite.md`](06-de-suite.md) | shell components, 3D presentation, touch behaviour |
| [`07-milestones.md`](07-milestones.md) | M0–M3 exit criteria and TD→milestone map |
| [`08-qa.md`](08-qa.md) | test pyramid, perf gates, VM rule, manual checklists, release checklist |
| [`09-packaging.md`](09-packaging.md) | package contents, build/verify, signing gaps |
| [`10-original-brief.md`](10-original-brief.md) | the original project brief (source, advisory) |
| [`11-brief-traceability.md`](11-brief-traceability.md) | brief → design/TD mapping, wgpu deviation, new TD-027/028 |
| [`../KNOWN_LIMITATIONS.md`](../KNOWN_LIMITATIONS.md) | every gap, severity, workaround, completion path |

Normative code: `tridim-api` for the protocol, `tridim-config` for the schema,
`tridim-core` for geometry/input invariants. The design docs are allowed to
describe future behaviour, but must mark it — use the matrix statuses
(✅/◐/○) and the TD list rather than prose promises.

## 6. Recommended next steps

Ordered by what unblocks the most (see [milestones](07-milestones.md)):

1. **TD-025 (remaining)** — the nested presenter runs in the Fedora 45 VM under
   Xvfb: render, pointer/keyboard, resize and clean exit pass; `weston-terminal`
   and `foot` both work. Remaining: touch input, nested popup/menu UI, and the
   Firefox/IDE app matrix.
2. **TD-004 (hardening)** — clipboard and primary selection now relay between
   2D Wayland clients and follow keyboard focus (two-client test). Remaining:
   data-control + portal fallback for sandboxed apps, MIME allow-list, and
   bridging the 3D API `clipboard` offers to a data source.
3. **TD-001 / TD-002** — DRM/KMS + Vulkan + DMA-BUF; the Smithay host and the
   runtime boundary are already in place.
4. **TD-026 (decorations)** — popups and subsurfaces are composited and tested;
   only server-side decoration negotiation/rendering is left.
   Without it, non-CSD clients run undecorated (no title bar), which limits the
   VM app matrix.
5. Then IME (TD-003), DnD (TD-005), shell (TD-012), session restore (TD-008)
   and lock/power (TD-010).

When starting a TD, open a branch, keep the TD row updated, and add its
acceptance test to `docs/08-qa.md` in the same change.

## 7. Backups

Handover backups are produced by `scripts/backup-workspace.sh <directory>`,
which writes a `tridim-backup-<UTC timestamp>/` directory plus a versioned
`.tar.gz` archive and `SHA256SUMS`. Contents:

| Path | Contents |
| --- | --- |
| `repo/` | full Git working tree including `.git` (history, tags); excludes `target/`, `.toolchain/`, `plugins/` |
| `repo/dist/` | prebuilt deb/rpm/Arch packages, source tarball, checksums, manifest (also in the archive) |
| `meta/` | `BACKUP_INFO.txt` (why, how to verify), `GIT_STATE.txt` (branch/commit/tag/status), test/perf logs captured before backup, toolchain description, and `toolchain-kit/` (crate cache, registry index and rustup settings for offline builds) |
| `tridim-workspace.tar.gz` | the `repo/` tree including `dist/`, for portability |
| `meta/toolchain-kit/offline-crates-registry.tar.zst` | all 223 `.crate` files of the current `Cargo.lock` (26 MiB) |
| `meta/toolchain-kit/offline-registry-index.tar.zst` | cargo registry index so `--offline` resolves versions |
| `SHA256SUMS` | checksums of the archive, the toolchain kit and all package files |

The script verifies the backup after writing (extracts the archive, runs
`git fsck`/`git status` in the extracted copy, compares checksums) and prints
the final location. Destination must be writable; the script refuses to run if
the checkout has uncommitted changes outside `.gitignore` unless `--allow-dirty`
is given (then it still records the dirty state).

Record each handover backup location here (fallback kit below was written from
the evaluation session; copy it to the NTFS drive once it mounts read-write):

| Date (UTC) | Destination | Contents / notes |
| --- | --- | --- |
| 2026-11-28 | `/run/media/mapping/B3636275AF49E5F0/bkups/` (`/dev/sdb2`, NTFS) | **Written and verified.** Earlier attempts failed because the agent ran in a read-only `bwrap` sandbox; after the policy changed to full access the drive mounted `rw` and the backup ran in place: the newest `tridim-backup-*/` directory on the drive (git HEAD `cf969e1`, tag `v0.1.0-handover`) plus `deliverables/` (toolchain + vendor kit). Verified from the drive itself: `sha256sum -c` on bundle and kit, `git fsck`, zero content differences, zero untracked files. |
| 2026-11-28 | `deliverables/` of the workspace (`/home/mapping/Tridim/deliverables/`) | Complete fallback handover kit, verified end-to-end: `tridim-backup-20261128T041025Z/` (bundle, git HEAD `557523b`, tag `v0.1.0-handover`), `toolchain/` (Rust 1.99.1 + rustup settings), `vendor/` (296 crates + config, cold `cargo build --offline` verified), `HANDOVER.md`, `tridim.kdl`, `tridim.PKGBUILD`, `backup-run.log`. |

### Copying a bundle onto NTFS / FAT: file modes

Those filesystems do not store POSIX modes. A `cp -a` / extraction creates every
file as `0777`, so a restored tree reports all 78 tracked files as
“modified” with **zero content changes** (`git diff --stat` shows `0
insertions(+), 0 deletions(-)`). This is cosmetic, not corruption, but it hides
real edits. Two safe fixes:

```sh
# 1. tell git to ignore mode changes on this checkout
git config core.filemode false

# 2. or re-apply the modes recorded in the index
git ls-files -s | while read -r mode _blob _stage path; do
    case "$mode" in
        100755) chmod +x "$path" ;;
        100644) chmod go-w "$path" ;;
    esac
done
git update-index --refresh
```

`scripts/backup-workspace.sh` already handles this: it ignores mode-only
differences when deciding whether a tree is dirty, re-applies the index modes to
the copy so scripts stay executable, and verifies the extracted archive by
**content** (plus “no untracked files”) rather than by mode. Publish NTFS copies
with `core.filemode=false` from the start:

```sh
git clone file:///mnt/backup/tridim-backup-*/repo tridim && cd tridim
git config core.filemode false
```

### Restoring

```sh
tar -xzf tridim-workspace.tar.gz -C /some/where
cd /some/where/tridim
git fsck --full && git status            # history intact, tree = committed state
cargo build --release --locked           # needs Rust 1.85+ and libxkbcommon
```

If only `repo/` was copied (without the archive), `cd repo` and run the same
Git verification; build outputs are in `dist/`.

### Cold-machine recovery (verified 2026-11-28)

For a machine with **no network and no Rust toolchain**, everything needed is in
this backup bundle or its fallback kit:

| File | Purpose |
| --- | --- |
| `meta/toolchain-kit/offline-crates-registry.tar.zst` | 223 crates of `Cargo.lock`, for `cargo --offline` with the registry cache |
| `meta/toolchain-kit/offline-registry-index.tar.zst` | cargo registry index used for version resolution |
| `meta/toolchain-kit/rustup-settings.toml` | rustup toolchain selection |
| `toolchain/` (fallback kit only) | portable rustc/cargo 1.99.1 (`rust-toolchain-*.tar.zst`), with `README.txt` and checksums |
| `vendor/` (fallback kit only) | `cargo vendor` output (296 crates) plus `cargo-config.toml` |

Verified on 2026-11-28 in a clean environment (`env -i`): extracted the bundle,
copied `vendor/` into the extracted tree as `vendor/`, placed
`cargo-config.toml` at `.cargo/config.toml`, and ran

```sh
env -i HOME=$HOME PATH=<toolchain>/cargo/bin:/usr/bin:/bin \
  CARGO_HOME=<empty dir> RUSTUP_HOME=<toolchain>/rustup \
  cargo build --release --locked --offline -p tridim-cli
```

which produced `target/release/tridim` in 1m17s. The `cargo` shim needs
`rustc` on `PATH` (or `RUSTC=<rustup>/toolchains/stable-x86_64-unknown-linux-gnu/bin/rustc`);
a bare `cargo` binary without the toolchain on `PATH` fails with
`could not execute process rustc -vV`.

### Offline rebuild (no network)

The machine taking over had no package-manager network access. The backup
therefore carries a toolchain kit that was verified end-to-end: the bundle was
extracted into an empty directory and `cargo build --release --locked --offline`
plus `cargo test --offline --workspace` produced the `tridim` binary and all
**87 tests passing** (the suite size at that revision) from the kit alone.

```sh
# 1. a Rust toolchain (1.85+). Either install rustup normally, or copy the
#    previous maintainer's .toolchain/ directory (excluded from the backup; 875 MiB):
#    cp -a /path/to/old/.toolchain  ~/tridim-toolchain
export RUSTUP_HOME=$HOME/tridim-toolchain/rustup
export PATH=$HOME/tridim-toolchain/cargo/bin:$PATH

# 2. a cargo home seeded from the kit
KIT=/path/to/tridim-backup-*/meta/toolchain-kit
export CARGO_HOME=$HOME/tridim-cargo-home
mkdir -p "$CARGO_HOME/registry/cache" "$CARGO_HOME/registry/index"
tar --zstd -xf "$KIT/offline-crates-registry.tar.zst" -C "$CARGO_HOME/registry/cache"
tar --zstd -xf "$KIT/offline-registry-index.tar.zst" -C "$CARGO_HOME/registry/index/index.crates.io-1949cf8c6b5b557f"

# 3. build and test the restored tree
cd repo && cargo build --release --locked --offline && cargo test --offline --workspace
```

`rustup-settings.toml` is the previous toolchain selection (stable-x86_64,
minimal profile); copy it to `$RUSTUP_HOME/settings.toml` if you reuse the old
toolchain directory. With network access this kit is unnecessary:
`cargo build --release --locked` fetches the exact versions in `Cargo.lock`.
