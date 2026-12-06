# Changelog

## Unreleased — M1 Wayland bootstrap

### Added

- `tridim-wayland`: a real Smithay Wayland host using the pure-Rust backend.
  xdg-shell toplevels and `wl_shm` buffers are mapped into Tridim scene planes;
  RGBA textures are copied into the runtime; keyboard, pointer and touch are
  routed through a real seat. An integration test uses a real
  `wayland-client` xdg-shell/wl_shm client and asserts texture + input events.
- `tridim-nested`: `--output <NAME>` opens fullscreen on a named monitor (Wayland
  has no absolute positioning), keeping the viewport in logical pixels and
  rendering at the window aspect. Validated on the host touchscreen
  (`HDMI-A-1`, 1920x1200 @ 1.25): touch maps to the logical viewport and
  reaches the hosted client; this makes touch and fractional-scaling checks
  reproducible. Adds two nested regression tests.
- `tridim-nested`: validated natively on the host KDE Plasma Wayland session
  (Wayland window via winit/softbuffer, real Konsole client hosted and
  composited, keyboard input via a uinput test helper). Test-only; no session
  logout, compositor restart or host DRM master was used. `scripts/uinput-type.c`
  documents the injector.
- `tridim-cli`: `tridim drm-demo` presents the software renderer directly on a
  DRM/KMS output (dumb buffer, full-rect dirty FB, 1280-wide render upscaled to
  the mode). Validated in the Fedora 45 VM at 4096×2160; it is the first P0/M1
  scan-out slice and deliberately has no input/session management yet.
- `tridim-cli`: `drm-demo --wayland` also starts `WaylandHost`, so a real client
  can be hosted while the scene is scanned out through KMS. Validated in the
  VM with `foot` (scene windows=1, textures=9) and a 213-frame run.
- `tridim-wayland`: two-client regression tests for primary selection and for
  xdg_popup repositioning / popup-of-popup stacking.
- `tridim-cli`: `tridim bench` now reports p95 and a 5-bucket frame-time
  histogram alongside p50/p99/max (TD-017); the p99 gate and exit code 2 are
  unchanged.
- Packaging and Cargo metadata now use the real repository
  `https://github.com/mappingAu/Tridim` and the `Tridim <mappinghq@outlook.com>`
  maintainer identity instead of `example.invalid` placeholders.
- `tridim-wayland`: clipboard and primary selection for 2D clients.
  `wl_data_device_manager` v3 and `zwp_primary_selection_device_manager_v1`
  are advertised, both focus states follow keyboard focus, and Smithay relays
  selection bytes client-to-client. A two-client real-client test copies
  `text/plain;charset=utf-8` end to end; foot 1.28 now starts and receives
  input in the nested VM. Compositor-side storage, data-control/portal
  fallback, MIME allow-listing and 3D API offer bridging remain TD-004 work.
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

### Fixed

- `tridim-wayland`: keyboard input was fed to Smithay as evdev codes instead of
  XKB codes, shifting every key by 8 (typing `abc` decoded as `u'l`, Shift did
  not produce uppercase). Fixed in the host; the real-client test now asserts
  the evdev code carried by `wl_keyboard.key`. Found by VM validation.
- `tridim-nested`/`tridim-compositor`: a fresh session started with the only
  window almost entirely above the viewport (arc/ring layouts sit at 1.55 m,
  the default camera targets the origin). `Runtime::frame_windows_now()` snaps
  the camera to the first window; the nested presenter calls it once. Found and
  verified in the VM (weston-terminal is now framed and readable at startup).
- Nested presenter VM validation (2026-12-05, Fedora 45 + Xvfb): rendering,
  pointer focus, keyboard (letters/Shift/Enter), resize and clean
  `WM_DELETE_WINDOW` exit pass; `foot` still exits until clipboard (TD-004)
  exists; touch remains untested. Recorded in `docs/08-qa.md` §6.1 with
  `contrib/nested-vm-preview.png`.

### Interaction

- Blender-style viewport controls: middle-drag orbit, Shift+middle pan,
  Ctrl+middle dolly, wheel/Shift/Ctrl wheel, Numpad 1/3/7 axis views with
  Ctrl opposites, Home frame-all, Numpad-period/F frame-selected, G/R/S gizmo
  modes, Tab navigate/manipulate, Esc clear, and click-to-select on window
  chrome/background. Mouse navigation works over window content; keyboard
  defaults apply when no app has focus.
- Prisma3D-style touch defaults documented and covered by the existing gesture
  tests: one-finger orbit, two-finger pan, pinch dolly, twist roll, tap select.
  Nested input timestamps now come from a real clock so tap/double-tap/
  long-press timing works instead of every event carrying `time_ms = 0`.

### Documentation and handover

- Added the original project brief (`docs/10-original-brief.md`) and a
  traceability audit (`docs/11-brief-traceability.md`). The audit records the
  intentional Vulkan/GLES (not wgpu) decision, the missing general IPC and
  render-thread/snapshot model, and adds **TD-027** (control IPC) and
  **TD-028** (render thread).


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
constraint adjustment, configure/resize, IME, clipboard hardening/DnD/portal, session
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
