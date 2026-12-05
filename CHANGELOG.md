# Changelog

## Unreleased — M1 Wayland bootstrap

### Added

- `tridim-wayland`: a real Smithay Wayland host using the pure-Rust backend.
  xdg-shell toplevels and `wl_shm` buffers are mapped into Tridim scene planes;
  RGBA textures are copied into the runtime; keyboard, pointer and touch are
  routed through a real seat. An integration test uses a real
  `wayland-client` xdg-shell/wl_shm client and asserts texture + input events.
- `tridim-wayland`: xdg_popup and wl_subsurface compositing. Child surfaces
  become positioned scene children of their parent window plane (correct
  offsets, depth and scale), receive pointer/keyboard input through the same
  seat, and popups are dismissed with `popup_done` when the user clicks outside
  (including empty space, via `WaylandHost::dismiss_popups`) or presses Escape.
  Subsurfaces follow parent reflows/resizes. Covered by a
  real `wayland-client` popup/subsurface integration test that asserts scene
  geometry, rendered pixels and dismissal.
- `tridim-compositor`: `Runtime::add_child_surface`/`place_child_surface` for
  transient popup/subsurface planes in metres derived from the parent scale.
- `tridim-nested`: an experimental winit/softbuffer presenter that runs Tridim
  inside an existing desktop window and hosts real clients. Compile-checked;
  VM validation is TD-025.
- One static 1920×1080 wl_output global, so clients see a display.
- `tridim run --wayland`, `--snapshot-every`, `--snapshot-out` for real-client
  demos and live PNG snapshots; `contrib/wayland-preview.png` is a real client
  captured by the integration test.
- Scroll and non-left pointer button forwarding in the nested presenter.
- Runtime surface-texture registry and software texture sampling, with a
  reflow only on aspect changes (not every client frame).
- Packages now include `tridim-nested`, xkbcommon dependency, and a build shim
  for systems with only `libxkbcommon.so.0`.

### Documentation and handover

- New `docs/HANDOVER.md`: environment facts, build/verify commands, Git
  conventions, ten known traps found during the documentation audit, and
  backup/restore instructions. Shipped inside the packages.
- `scripts/backup-workspace.sh`: verifies the checkout, runs
  fmt/clippy/tests/perf/packages, then writes a self-checking handover backup
  (Git tree + archive + logs + checksums).
- Fixed a broken documentation anchor (`03-input-touch.md#depth-ambiguity`),
  completed the crate map with `tridim-wayland`/`tridim-nested`, corrected the
  container build command (`libxkbcommon-devel`) and the `PKGBUILD` source
  (complete tree via VCS), and cleaned up the Python example's usage text and
  output noise.
- `.gitignore` now also covers Python/Rust analyzer caches.

### Known gaps

DRM/KMS, output management, dmabuf/GPU, server-side decorations, popup positioner
constraint adjustment, configure/resize, IME, clipboard/DnD/portal, session
restore, lock/power and AT-SPI remain open;
see `KNOWN_LIMITATIONS.md`.

## 0.1.0 — 2026-11-12 (M0 reference core)

Initial public design-and-reference implementation.

### Added

- `tridim-core`: validated 3D scene graph with anchors/billboards and
  deterministic depth order; orbit camera with inertia/fly-to/framing; layouts
  (free, grid, arc-wall, ring, stack, focus-context); snapping; Blender-style
  gizmo geometry; screen-space picking with 44 px touch targets and depth
  ambiguity/cycle policy; unified pointer/touch/pen input and gesture state
  machine with sequence ownership.
- `tridim-config`: strict KDL schema, line/column diagnostics, atomic hot
  reload/rollback, Rhai hosts for window predicates, curves, gesture maps and
  custom layouts with operation budgets.
- `tridim-api`: protocol 1.0 types, 4-byte-framed JSON transport with
  `SCM_RIGHTS` fd passing, session socket permissions, handshake/capabilities/
  quotas, synchronous Rust client, Python example.
- `tridim-compositor`: headless runtime, focus/layer lifecycle, direct
  manipulation/undo, IPC server with synthetic probe, deterministic CPU
  renderer with PNG regression, a11y tree snapshot.
- `tridim-de`: arc panel, spatial launcher and notification stack models with
  eye-facing billboards and touch hit tests.
- `tridim-cli`: run/check-config/snapshot/render/a11y/bench/init/config-path.
- Packaging: real deb, rpm and Arch `.pkg.tar.zst` artifacts, man page,
  sample config/scripts/shader, CI and QA documentation.

### Known gaps

No Wayland/Smithay frontend, GPU/DMA-BUF import, IME/portal/clipboard/DnD
bridge, live DE shell, session restore, lock/power or AT-SPI bridge. See
`KNOWN_LIMITATIONS.md` for the full TD-001…TD-024 list and milestones.
