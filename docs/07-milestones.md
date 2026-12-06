# 07 — Milestones, exit criteria and issue map

The project is deliberately staged. M0 is a headless reference core; a milestone
is complete only when its **exit criteria** are demonstrated by automated tests
and the listed manual matrix. “Code merged” is not completion.

## M0 — minimum usable reference core (current)

**Goal:** prove the spatial model, input semantics, API and configuration
without a display server.

Delivered:

- Rust workspace with scene graph, camera, arc/grid/ring/stack/focus layouts,
  snapping, gizmo geometry and picking.
- Unified input engine with single/multi-touch, edge gestures, long press,
  double tap, pointer/touch passthrough, palm rejection and sequence ownership.
- Non-consuming API gesture observer for app-owned 3D touch streams
  (Tap/Pan/Pinch/Rotate).
- KDL config with strict diagnostics, atomic hot reload and Rhai hosts for
  rules/curves/gestures/layouts with budgets.
- 3D layer protocol v1 over a real Unix socket with fd passing, capabilities,
  quotas, lifecycle, touch/focus/pointer/camera queries, Rust client and Python
  client.
- Headless server with a hidden synthetic probe for e2e tests.
- Real Wayland host (Smithay, pure-Rust backend) with xdg-shell, wl_shm,
  keyboard/pointer/touch, and a real-client integration test.
- Experimental nested winit/softbuffer presenter (VM-validated under Xvfb:
  render, pointer/keyboard input, resize, clean exit; TD-025).
- Software renderer with pixel baseline, DE models, CLI, performance gate.
- deb/rpm/Arch package builder.

Exit evidence (all currently green):

- `cargo test --workspace`: 100 tests, including proptest and insta snapshots,
  socket e2e, a real xdg-shell client and pixel baseline.
- `cargo clippy --workspace --all-targets -- -D warnings`.
- `scripts/perf-gate.sh` (CPU renderer; threshold documented).
- `tridim check-config`, `snapshot`, `render`, `a11y`, `run --duration` smoke.
- Real packages open/list correctly (see packaging doc).

**Not** exit criteria: daily-driver usability. That requires M1/M2.

## M1 — real Wayland session (in progress)

**Goal:** Tridim runs as a session on a VM/compatible GPU and hosts real 2D
clients; 3D API content is rendered by the GPU.

**Already bootstrapped in the workspace:** real xdg-shell/wl_shm clients,
SHM-to-scene upload, seat input, xdg_popup and wl_subsurface compositing with
popup dismissal (verified by real-client tests), one static wl_output, a
nested winit presenter validated in a Fedora 45 VM under Xvfb and natively on
KDE Plasma Wayland (window + Konsole hosting), and a
`tridim drm-demo` direct DRM/KMS dumb-buffer scan-out bring-up (4096×2160 in
the VM) that also hosts a real `foot` client through `WaylandHost` while
scanning out (windows=1, textures=9). Still missing for M1 exit: a production DRM/KMS session (seat/input) and GPU,
dmabuf, real output management, configure/resize, server-side decoration
negotiation, xdg-activation and the VM app matrix.

Work:

1. Smithay backend: display, seats, outputs, xdg-shell, layer-shell, dmabuf,
   xdg-activation, fractional-scale, presentation-time.
2. DRM/KMS + libinput + libseat session; output modes; hotplug.
3. Vulkan renderer: scene passes, texture import, shader/descriptor caches;
   GLES fallback can slip to M3 if Vulkan covers the test matrix.
4. Real 2D window surface -> plane mapping, configure/resize, server
   decorations, focus/activation, cursor.
5. Wayland touch forwarding; app-owned sequences; IME minimal (text-input-v3
   commit path) may start here.
6. Layer API server integrated with the compositor thread; probe removed from
   production path; real fds rendered.
7. Multi-output basic extend/mirror; per-output viewport/camera.
8. Crash-safe startup without a session journal (clean shutdown) and a VM smoke
   test.

Exit criteria:

- Boot a VM with the built packages; run `tridim` as a Wayland session.
- Map and interact with foot, Firefox, a video player and an IDE; resize, move,
  focus, fullscreen.
- 3D example layer (Rust + Python) appears, is picked, receives touch and
  keyboard where allowed.
- 1080p 60 Hz frame p99 within budget on the CI GPU (documented model).
- No fd/memory leak over a 2-hour soak (valgrind/ASAN and `/proc` counts).
- Multi-monitor extend/mirror smoke passes.
- Touch on the lower VM touchscreen navigates, focuses and manipulates.

TDs closed: TD-001, TD-002, TD-007 (basic), TD-019 (initial matrix),
TD-018 (GPU gate).

## M2 — 3D windows as objects + full DE + input completeness

**Goal:** usable 3D desktop with the shell suite, session persistence and full
input.

Work:

1. Direct 3D window manipulation depth: stack reorder, inertia, guides, gizmo
   mode UI, search/window list, named anchors/minimap.
2. Shell process: panel/launcher/notifications/OSD/settings; lock screen;
   portal frontend; notification daemon.
3. IME candidate placement in 3D, touch candidate list; clipboard/primary,
   DnD incl. 3D drop targets.
4. Session journal/restore, crash supervisor, instance-key reconnection.
5. Lock/power/idle via ext-session-lock-v1 and logind.
6. Per-window rules incl. script predicates; custom layouts/gestures wired.
7. Alpha hit masks / client pick regions; model importer (glTF); optional
   WM-gesture mirroring for API clients.
8. Multi-output fractional scaling polish, hotplug restore.

Exit criteria:

- Full daily-use session in a VM for a week without compositor restart.
- Two-screen mixed-DPI test; lower touch screen gesture checklist passes.
- IME (fcitx5 and ibus) works in 2D apps and a 3D text client; candidate popup
  tracks caret at oblique/billboard angles.
- Clipboard and DnD between 2D apps and a 3D layer.
- Lock/suspend/resume cycle; crash recovery restores layout and clients.
- Shell crash restarts without losing windows; notification daemon restart.
- A11y: Orca reads window list, focus and panel items (basic).

TDs closed: TD-003, TD-004, TD-005, TD-006, TD-008, TD-009, TD-010, TD-012,
TD-013 (runtime wiring), TD-014 (WM mirroring), TD-015, TD-019 (full matrix),
TD-022.

## M3 — advanced customisation, multi-backend, accessibility and hardening

**Goal:** a configurable, robust daily driver and ecosystem.

Work:

1. Full script surface: hot-reloaded camera presets, layout registry, gesture
   mapper, event hooks; process-isolated script worker; schema migration.
2. Shader/material authoring, HDR/color management, VRR, direct scanout,
   per-output cameras.
3. AT-SPI bridge, spatial accessibility announcements, large-target/reduced-
   motion/high-contrast modes; 3D a11y extension.
4. GLES fallback, Windows/macOS capture backends (clearly labeled
   experimental), SpaceMouse/VR controller profiles.
5. Observability: tracing, ring-buffer traces, latency HUD, crash dumps
   (redacted).
6. Security hardening: capability prompts, fuzzing, sandbox, signed/
   reproducible packages, SBOM.
7. Ecosystem: C ABI/header, Python package, API v1.1 (text/DnD completion),
   docs/tutorials.

Exit criteria:

- 72-hour soak with mixed 2D/3D clients, no leaks/regressions.
- Reproducible packages + signatures; upgrade/downgrade test.
- A11y spot-check with Orca for window list, focus, panel, notifications.
- External 3D demo built only against the public API and docs, including touch
  and gestures.
- Performance envelope and latency budgets met across Intel/AMD/NVIDIA test
  GPUs (documented).

TDs closed: TD-011, TD-016, TD-017, TD-020, TD-021, TD-023, TD-024.

## Issue map

| TD | Milestone | Blocking? |
| --- | --- | --- |
| 001 Wayland backend | M1 | yes |
| 002 GPU/dmabuf | M1 | yes |
| 003 IME | M2 | no |
| 004 clipboard | M2 | no |
| 005 DnD | M2 | no |
| 006 notifications | M2 | no |
| 007 multi-output/DPI | M1 basic, M2 polish | yes (basic) |
| 008 session restore | M2 | no |
| 009 crash recovery | M2 | no |
| 010 lock/power | M2 | no |
| 011 a11y | M3 | no |
| 012 DE shell | M2 | no |
| 013 scripting runtime | M2/M3 | no |
| 014 WM gesture mirror | M2 | no |
| 015 model import | M2 | no |
| 016 HDR/VRR | M3 | no |
| 017 observability | M3 | no |
| 018 performance | continuous | yes for release |
| 019 app matrix | M1/M2 | yes |
| 020 Windows/mac/VR | M3 | no |
| 021 signing/repro | M3 | no |
| 022 alpha pick | M2 | no |
| 023 live DE panel | M2 | no |
| 024 script examples wiring | M3 | no |
| 025 nested presenter VM validation | M1 | partial: render/input/resize/exit done; touch + app matrix remain |
| 026 server-side decorations (popups/subsurfaces done) | M2 | no |
| 027 control IPC (query/action/subscribe) | M2 | no |
| 028 render thread + immutable snapshot | M1/M2 | no |

## Why this order

The scene/input/API contracts are the expensive, irreversible parts; they are
M0 and heavily tested. The Wayland backend is large but mechanically maps real
buffers/events into those contracts (M1). The shell and IME/DnD are user-visible
but can evolve behind stable contracts (M2). Multi-backend/accessibility/HDR are
hardening and breadth (M3). Building them earlier would multiply rework.

## Estimates (engineering weeks, 1 senior systems engineer + 1 graphics engineer)

- M1: 10–14 weeks (Smithay/DRM/Vulkan integration; driver variance).
- M2: 10–12 weeks (shell, IME, portal, session, tests).
- M3: 12–16 weeks (a11y, multi-backend, hardening). Treat as planning ranges,
  not commitments; hardware/driver work is the main uncertainty.
