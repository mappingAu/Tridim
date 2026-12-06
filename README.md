# Tridim

**A spatial, touch-first 3D window manager for Linux/Wayland.**

Tridim treats the desktop as a 3D scene. Windows are physical planes and
objects, the camera is a first-class navigation tool, and touch, pen, mouse and
keyboard drive the same semantic actions. Existing 2D applications run
unmodified as planes; 3D programs submit layers through a typed Unix-socket
protocol.

> **Status: M0 reference core + M1 Wayland bootstrap; not yet a daily-driver
> session.**
> This repository contains a compiling, tested Rust core: scene graph, orbit
> camera, layouts, touch/gesture recognizer, ray picking, KDL+Rhai configuration,
> the 3D layer protocol and server, a deterministic software renderer, DE models,
> real xdg-shell/SHM client hosting (including `xdg_popup` menus and
> `wl_subsurface` content), an experimental nested presenter, and real
> deb/rpm/Arch packaging. Clipboard and primary selection already relay between
> 2D Wayland clients; the DRM/KMS session, GPU/DMA-BUF import, server-side
> decorations, IME, portal/data-control fallback, DnD and the GTK shell process
> remain specified-but-unimplemented;
> see [`KNOWN_LIMITATIONS.md`](KNOWN_LIMITATIONS.md). Every gap has a milestone
> and an implementation path; there are no silent placeholders.

## Try it

```sh
# Build the Rust workspace (Rust 1.85+; no Wayland/Vulkan headers required).
cargo build --release

# Validate the example configuration.
./target/release/tridim --config contrib/tridim.kdl check-config

# Print the runtime state.
./target/release/tridim --config contrib/tridim.kdl snapshot --demo-windows 4

# Render a headless frame with the deterministic CPU renderer.
./target/release/tridim --config contrib/tridim.kdl render \
  --out tridim.png --width 1280 --height 720 --demo-windows 5

# Run the headless 3D-layer API server and connect the Python client.
./target/release/tridim --config contrib/tridim.kdl run \
  --socket /tmp/tridim.sock --demo-windows 2 --probe-layers &
python3 examples/tridim_layer_client.py /tmp/tridim.sock

# M1 bootstrap: host real xdg-shell/wl_shm clients and snapshot the live scene.
./target/release/tridim --config contrib/tridim.kdl run --wayland \
  --socket /tmp/tridim-api.sock --wayland-socket /tmp/tridim-wayland.sock \
  --demo-windows 0 --snapshot-every 500 --snapshot-out tridim-live.png &
WAYLAND_DISPLAY=/tmp/tridim-wayland.sock foot

# DRM/KMS bring-up (VM/VT only; takes DRM master and blanks the console).
sudo systemctl stop kmsconvt@tty1        # or stop your display manager
sudo ./target/release/tridim --config contrib/tridim.kdl \
    drm-demo --seconds 5 --demo-windows 3
# Or host a real client while scanning out KMS:
#   sudo tridim drm-demo --seconds 20 --demo-windows 0 \
#       --wayland --wayland-socket /tmp/kms-wl.sock
#   sudo env WAYLAND_DISPLAY=/tmp/kms-wl.sock XDG_RUNTIME_DIR=/tmp foot
sudo systemctl start kmsconvt@tty1

# Touch / fractional-scale test on a specific monitor (KDE Wayland):
./target/release/tridim-nested --output HDMI-A-1

# Experimental nested presenter (GUI; run inside a VM/container display or a
# nested desktop session — never as a host DRM session). It starts its own
# Wayland host and hosts apps; do not reuse a socket already owned by
# `tridim run`. Validated under Xvfb and on KDE Plasma Wayland.
./target/release/tridim-nested --demo-windows 1
```

`tridim-nested` is validated under Xvfb in the Fedora VM and natively on KDE
Plasma Wayland (window, real client hosting, keyboard, resize, clean exit).
Touch and 1.25x fractional scaling were validated on the host touchscreen with
`--output HDMI-A-1`; see [docs/08](docs/08-qa.md) §6.3. Do not run it as a host
DRM session or log out the test session.

![Headless reference render](contrib/preview.png)

The image above is produced by the CPU reference renderer from the same scene
graph, camera and layout code used by the tests. It is not a mock-up.

![A real xdg-shell/wl_shm client composited by Tridim](contrib/wayland-preview.png)

The second image is captured by the integration test: a real separate
`wayland-client` process created an xdg_toplevel and painted the gradient; the
Tridim Wayland host copied its SHM buffer into the scene and the CPU renderer
composited it in 3D. This is the M1 protocol bootstrap, not a mock.

![tridim-nested hosting weston-terminal in a Fedora 45 VM](contrib/nested-vm-preview.png)

The third image is `tridim-nested` running under Xvfb in a Fedora 45 VM during
the TD-025 validation pass (2026-12-05): a real weston-terminal client is a 3D
plane in the scene, and the typed commands reached its shell.

## What is implemented

| Area | State |
| --- | --- |
| 3D scene graph, anchors, billboards, deterministic draw order | implemented + tests |
| Orbit camera, inertia, framing, fly-to, roll | implemented + property tests |
| Arc-wall/ring/grid/stack/focus-context layouts, snapping | implemented + snapshots |
| Unified mouse/touch/pen events, gesture state machine | implemented + replay tests |
| Screen-space picking, 44 px touch targets, depth policy, cycling | implemented + tests |
| KDL config, diagnostics, atomic hot reload | implemented + tests |
| Rhai rule/curve/gesture/layout hooks with operation budgets | implemented + tests |
| 3D layer protocol, SCM_RIGHTS framing, Rust client, Python client | implemented + e2e test |
| Headless IPC server, focus/touch event routing, session socket | implemented + e2e test |
| Real xdg-shell/wl_shm client hosting, SHM texture upload, seat input | implemented + real Wayland-client test |
| xdg_popup menus/tooltips and wl_subsurface compositing, popup dismissal | implemented + real-client popup/subsurface test |
| Clipboard + primary selection relay, follows keyboard focus | implemented + two-client real-client test; foot validated in VM |
| Experimental nested winit/softbuffer presenter | VM-validated under Xvfb: render, input, resize, clean exit; touch/app matrix pending TD-025 |
| Deterministic software renderer, PNG regression | implemented + baseline |
| DE panel/notification/launcher 3D models and hit tests | implemented + tests |
| deb, rpm, Arch package artifacts | generated by `packaging/build-packages.sh` |

The availability matrix in [`docs/00-overview.md`](docs/00-overview.md) is the
normative list, including everything that is only designed.

## Documentation

Start with the [architecture one-pager](docs/00-overview.md), then:

- [Architecture and platform backends](docs/01-architecture.md)
- [3D layer API specification](docs/02-api-spec.md)
- [Input, touch gestures, picking and depth ambiguity](docs/03-input-touch.md)
  - Mouse: MMB orbit, Shift+MMB pan, Ctrl+MMB dolly, wheel zoom, left click selects.
  - Keyboard (when no app is focused): Numpad 1/3/7 views, Home frame all,
    `.`/F frame selected, G/R/S gizmo, Tab mode, Esc clear.
  - Touch: one-finger orbit, two-finger pan/pinch, twist roll — Prisma3D-style.
- [Configuration and Rhai scripting](docs/04-config-scripting.md)
- [Implementation notes, performance and risks](docs/05-implementation.md)
- [Desktop-environment suite](docs/06-de-suite.md)
- [Milestones M0–M3](docs/07-milestones.md)
- [Testing, QA and manual checklists](docs/08-qa.md)
- [Packaging](docs/09-packaging.md)
- [Original brief](docs/10-original-brief.md) and [brief traceability](docs/11-brief-traceability.md)
- [Known limitations and issue map](KNOWN_LIMITATIONS.md)
- [Handover for the next maintainer](docs/HANDOVER.md) — environment, git
  workflow, known traps found during the documentation audit, and a backup

Documentation conventions: `docs/00`–`docs/09` describe the **target** design
and mark what the reference code implements (availability matrix in
`docs/00-overview.md`); `KNOWN_LIMITATIONS.md` is the authoritative gap list;
`CHANGELOG.md` records what actually shipped. When a document and the code
disagree, the code and `KNOWN_LIMITATIONS.md` win — and the document is a bug
to fix in the same change.

## Repository map

```text
crates/tridim-core         math, scene graph, camera, layouts, picking, input
crates/tridim-config       KDL schema, diagnostics, hot reload, Rhai host
crates/tridim-api          3D layer protocol, fd passing, Rust client
crates/tridim-compositor   headless runtime, IPC server, software renderer
crates/tridim-wayland      xdg-shell/wl_shm host, SHM texture upload, seat input
crates/tridim-nested       experimental winit/softbuffer presenter
crates/tridim-de           3D shell models (panel, notifications, launcher)
crates/tridim-cli          `tridim` binary: run/render/check/bench/init
contrib/                   example config, shaders, scripts, preview
examples/                  Python layer client
packaging/                 deb/rpm/Arch recipes and builder
docs/                      architecture, API, touch, QA, packaging, handover
scripts/backup-workspace.sh  verified handover backup (git + archive + logs)
```

## Test

```sh
cargo test --workspace
cargo clippy --workspace --all-targets -- -D warnings
cargo fmt --all -- --check
scripts/perf-gate.sh
packaging/build-packages.sh
```

All automated tests run headlessly, including real xdg-shell clients that
connect to Tridim over a Unix socket; one creates a toplevel, an xdg_popup and
a wl_subsurface and asserts their scene geometry, rendered pixels and popup
dismissal. **Do not start Tridim on the physical machine under test.** Use a
VM, a container, or the headless target; the test plan in
[`docs/08-qa.md`](docs/08-qa.md) targets a two-screen VM whose lower screen is
the touch device.

## License

MIT OR Apache-2.0.
