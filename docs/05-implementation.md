# 05 — Implementation notes, performance and risks

This document is for implementers and reviewers. It describes how the M0 code is
organised, how the M1 backend plugs in, and which technical risks are real.

## 1. Crate map

| Crate | Responsibility | Key files |
| --- | --- | --- |
| `tridim-core` | math, scene graph, camera, layouts, picking, input/gesture engine, gizmo, snap | `scene.rs`, `camera.rs`, `layout.rs`, `picking.rs`, `input.rs`, `gizmo.rs` |
| `tridim-config` | KDL schema/parser, diagnostics, hot reload, Rhai host | `config.rs`, `script.rs` |
| `tridim-api` | protocol DTOs, framing + SCM_RIGHTS, Rust client | `types.rs`, `codec.rs`, `client.rs` |
| `tridim-compositor` | headless runtime, effects, IPC server, CPU renderer | `runtime.rs`, `ipc.rs`, `render.rs` |
| `tridim-wayland` | real xdg-shell/wl_shm host on Smithay (pure-Rust Wayland backend), SHM→scene texture upload, seat input, static wl_output | `host.rs`, `build.rs` (xkbcommon link shim) |
| `tridim-nested` | experimental winit/softbuffer presenter (`tridim-nested` binary); compile-checked, VM validation TD-025 | `main.rs` |
| `tridim-de` | shell models: arc panel, notifications, launcher, hit tests | `lib.rs` |
| `tridim-cli` | `tridim` binary: run/check/render/snapshot/a11y/bench/init/config-path | `main.rs` |

The dependency direction is acyclic: core ← config/api/de ← compositor ← {wayland, cli};
wayland and compositor share the scene through `Arc<Mutex<Runtime>>`, and
nested depends on wayland, compositor and config. The core never links Wayland,
Vulkan or a socket; that is what makes the headless tests fast and portable.
Only `tridim-wayland` links `libxkbcommon` (through Smithay's seat keymap);
the other crates stay free of native Wayland/GPU headers.

## 2. Scene graph

`SceneGraph` is a `BTreeMap<NodeId, Node>` plus a root vector and monotonic
ids/order. Each node stores a local `Transform`, an anchor, a billboard mode,
content metadata, visibility/opacity, `z_priority`, and parent/children links.
Structural mutation is only through `add`, `attach`, `detach`, `remove_subtree`;
`attach` rejects cycles by walking ancestors. `validate()` independently checks:

- all parent/child links are bidirectional,
- no duplicate children/roots,
- no cycles (three-colour DFS),
- transforms are finite, quaternions non-degenerate, scale invertible,
- anchors in `[0,1]²`, opacity in `[0,1]`,
- no orphan nodes.

Local matrix: `T(position) · R · S · T(-pivot)`, where pivot is
`((anchor.x-0.5)·w, (0.5-anchor.y)·h, 0)`. World matrices are computed on demand
with a per-call cache. Billboard nesting is intentionally restricted: a
billboard node's world orientation replaces its own rotation and keeps its world
pivot; descendants inherit it. Billboard nodes should be root-level (or in
unrotated groups); the API/documentation state this. This avoids a fully
general billboard tree that would make picking and animation ambiguous.

Depth ordering is far-to-near by view-axis depth with `z_priority` and insertion
order as deterministic ties. The renderer can use a depth buffer, but the order
is still needed for transparent blending and for reproducible software output.

## 3. Camera

`Camera` is an orbit pose: target, yaw, pitch, distance, roll, fov/near/far,
bounds. Position is `target + spherical(yaw,pitch,distance)`. View is
`look_at_rh` with roll applied around the eye; projection is right-handed GL
depth (`[-1,1]`), with a caller-provided depth convention for raw rays. Pitch
clamps to ±89°, distance to configured bounds, target to a world AABB, roll to
±180°.

`CameraController` adds inertia (angular, pan, dolly, roll velocities with
exponential damping), cancellable fly-to (shortest-angle yaw, log-distance
interpolation), framing from an AABB (limiting FOV), focus, overview and reset.
All animation state is a `CameraPose`; matrices are never interpolated. User
input cancels the fly-to immediately.

Bugs avoided by design:

- shortest-angle wrap at ±π (`CameraPose::lerp`),
- normalize quaternions at every pose set,
- clamp after every external mutation,
- never divide by zero viewport/aspect,
- ensure ray unprojection uses the same depth range as the projection.

Property tests cover random orbit/dolly and frame fit; a fit test projects all
AABB corners inside NDC.

## 4. Layouts and snapping

Layouts are pure functions `(items) -> [Placement]`. Built-ins:

- grid: row-major, per-row centering, per-item aspect width;
- arc wall: angle 0 is in front (world −Z); fit scale from chord length;
- ring: evenly spaced full circle, chord fit;
- stack: focused first, offset/tilt/depth fan;
- focus-context: focused front-center, context cards on an arc behind,
  scale falloff;
- free: compositor-specific offset fan.

All placements are deterministic and snapshot-tested with `insta`. Pinned
windows and client-authored 3D layers bypass automatic reflow; this is the
single most important layout invariant for user trust.

Snapping independently checks x/y/z, alignment to other windows
(centres/edges/adjacency) then grid; alignment wins over grid. It emits guides
for drawn axes. The solver is deliberately not a physics engine; windows are
planes, not rigid bodies.

## 5. Input/gesture engine

`InputEngine` owns pointer state, one touch sequence, a tap memory, and the
interaction mode. It is a pure state machine over `InputEvent`; it emits
semantic `Action`s. The compositor supplies `Target`s from picking, so the engine
has no scene dependency.

Important implementation details:

- **Ownership at Down.** This is the fix for half-delivered multi-touch and
  “gesture stole my touch” bugs. It is enforced by a single `Owner` enum and
  tests for app/touch sequences.
- **Claim thresholds.** A drag begins after 8 px (single) / 14 px (multi) or a
  4% pinch / 3.4° twist, then emits a begin action; subsequent events emit
  deltas. The claim frame itself emits begin-only to avoid a jump. Tests that
  assert “one move produces camera delta” use a second move.
- **Long press** fires once via `Tick` and cancels tap/orbit; it does not emit a
  drag begin, so no orphan drag ends.
- **Double tap** uses 300 ms / 30 px and only within the same target area.
- **Edge** is decided at contact-down from the configured physical width; an
  edge sequence never orbits.
- **Palm** contacts >25 mm are dropped before ownership.
- **Tool conflict:** pens are routed through the pointer path; `TouchContact.pen`
  is dropped to avoid duplicate events.
- **App passes** emit `TouchPass` immediately and never get WM actions.
- **Reset on mode change / cancel** emits drag ends for the active sequence.

The compositor (`runtime.rs`) turns actions into camera changes, drag sessions,
gizmo math, focus changes and `Effect`s. A drag uses a fixed camera-facing plane
through the initial grab point, so camera inertia cannot pull the window away
from the finger. Snapping is applied per move; undo snapshots the pre-drag
transform and pushes only if the transform changed.

## 6. Picking and depth policy

Picking is analytic: inverse world transform + plane/OBB test, front-face
culling for surfaces, touch inflation in screen space, sorted near-to-far. Touch
ambiguity uses priority then focus-preservation then nearest, plus repeated-tap
cycling for WM-owned targets. Billboard matrices are recomputed with the current
camera at pick time, so no stale-orientation bugs. The detailed algorithm is in
[the touch spec](03-input-touch.md#4-3d-picking-algorithm).

The reference runtime uses bounding boxes for 3D layers and the full rectangle
for 2D surfaces. Alpha masks/per-mesh picking are TD-022.

## 7. Rendering (M0 and production)

M0 `render.rs` is a deterministic CPU rasteriser:

- transforms surfaces/layer OBBs to clip space, rejects triangles crossing the
  near plane (no clipping),
- perspective-correct UV and depth interpolation, z-buffer,
- procedural window texture (title bar/content lines/checker) so perspective
  and mapping are visible,
- supersampling (default 2×2), deterministic hash-based starfield/skyline,
- shell panel quads and a depth-tested gizmo overlay,
- PNG encode/decode and a mean/fraction diff for regression tests.

It is not the production renderer. It exists to prove the scene/camera/picking
contract and to run visual CI without a GPU.

Production renderer plan:

- resource graph with transient images, per-output swapchains, timeline
  semaphores, upload ring for small meshes, persistent mesh buffers,
- pipeline cache keyed by material/geometry/format; PBR: base color, metallic,
  roughness, emissive, optional texture; unlit fast path,
- 2D surfaces sampled with sRGB-correct filtering, rounded corners and shadows
  as a screen-space pass; avoid sampling across the 3D depth buffer,
- skybox as a cube or full-screen shader; wallpaper 2D as a billboard behind
  the scene,
- MSAA 4x + optional FXAA when VRR/high refresh demands; UI text rendered at
  native scale,
- occlusion culling with a coarse depth pyramid; do not cull 2D planes by
  opaque occlusion unless alpha is known,
- HDR: linear FP16 target, scRGB/PQ output, tone map per output, dither to 10
  bit; color management via wp-color-management (M3).

## 8. DMA-BUF / texture direct path (M1/M2)

1. Advertise formats via `zwp_linux_dmabuf_v1`; keep a supported modifier table
   per GPU/output.
2. On `wl_surface.commit`, validate `(fourcc, modifier, planes, strides,
   offsets, size)`; reject unsupported combinations with a protocol error.
3. Import:
   - Vulkan: `VkImage` with `VK_EXTERNAL_MEMORY_HANDLE_TYPE_DMA_BUF_BIT_EXT`,
     one `VkDeviceMemory` per plane (or disjoint), bind/sample; use
     `VK_EXT_image_drm_format_modifier` for modifiers.
   - GLES: `EGLImage` from `EGL_LINUX_DMA_BUF_EXT`, then glEGLImageTargetTexture2DOES;
     extension checks and fallback upload.
4. Sync: use dma-fence fds as `VkSemaphore`/`EGLSync` where available; otherwise
   wait for implicit fence before sampling. Never CPU-map the buffer.
5. Lifetime: cache by client buffer; destroy GPU image after the last submitted
   frame's fence and after `wl_buffer` release; drop all on client disconnect.
6. Failure: copy to a linear staging texture (slow path), telemetry counter,
   and a user-visible OSD only if it repeats.

The socket API `submit_frame` uses the same import path; its fds are owned by
the receiver and must be closed on replacement/destroy. The headless runtime
counts fds and drops them deterministically; QA checks for leaks.

## 9. IME in 3D — concrete algorithm

When a focused 2D surface requests text input:

1. Receive `set_cursor_rectangle(x,y,w,h)` in surface logical coordinates.
2. Map the caret's bottom-center to the surface's local plane, then world and
   screen using the current camera. Map a second point one pixel up to get a
   screen-space caret direction.
3. Place the candidate popup surface:
   - plane through the caret, normal = camera forward (screen-aligned),
   - offset below the caret by 8 px + popup height, clamp to output safe area,
   - if there is no room below, flip above; if still no room, place at screen
     center bottom,
   - scale such that 1 logical px ≈ 1 physical px; billboard the popup.
4. Send `zwp_input_method_v2` preedit/commit to the focused text input; the IME
   popup is a normal compositor-owned shell surface, not client content.
5. On focus loss, camera cut/fast motion, or window destruction, hide the popup
   and send `done`/cancel. Recompute the anchor at 60 Hz max while the camera
   moves; never let the popup lag more than one frame behind the caret.
6. Touch selection in the popup follows the same gesture engine; taps on
   candidates are consumed by the shell target, not passed to the app.

For 3D clients: `TextInputEvent.caret_uv` lets the client place its own pre-edit
decorations; the compositor still owns the IME popup position. If a client
provides no caret, fall back to the layer anchor plus a small offset.

## 9.5 Wayland host and nested presenter (M1 bootstrap)

`crates/tridim-wayland` uses Smithay with `default-features = false` and
`wayland_frontend` only, so the pure-Rust Wayland backend is used. The event
loop is a simple 8 ms poll of the display/listener fds (a calloop source is the
next step). Each xdg toplevel gets a `WindowSurface` record; on commit the
attached `wl_buffer` is copied from wl_shm with `with_buffer_contents`, the
previous buffer is released on replacement, and the RGBA texture is installed in
the runtime. One static 1920×1080 wl_output is advertised. Frame callbacks are
sent at ~60 Hz. Seat focus is forced through a
None→Some cycle so clients that bind their keyboard/pointer after mapping still
receive enter. Keyboard keymaps use Smithay/xkbcommon; on minimal systems the
build script locates `libxkbcommon.so.0` when the development symlink is absent.

`crates/tridim-nested` implements a winit/softbuffer presenter: it starts the
Wayland host, renders the runtime at 1280×720, scales to the window, and maps
pointer/touch/keyboard events either to a 2D client (via surface-local
coordinates) or to the WM (via runtime picking). It is intentionally marked
VM-validated as of 2026-12-05: it ran under Xvfb in a Fedora 45 VM, hosted a
real weston-terminal client, routed pointer and keyboard input, survived a
resize and exited cleanly on `WM_DELETE_WINDOW`. Touch, IME and the full
real-app matrix still need the VM checklist (TD-025/TD-019); foot currently
needs clipboard support (TD-004). Popup and subsurface compositing are covered
headlessly by `crates/tridim-wayland/tests/popup_subsurface.rs`.

## 10. Performance budgets and observability

Budget targets (1080p, 60 Hz, integrated GPU, M1+):

| Stage | Budget |
| --- | --- |
| Input event → scene action | ≤ 1.0 ms p99 |
| Touch contact → visual feedback | ≤ 16 ms p99 (one frame), target ≤ 25 ms end-to-end |
| 2D surface upload/import | ≤ 0.5 ms per buffer, no CPU copy |
| 3D layer draw | ≤ 1.5 ms per layer at 1080p (budgeted by area) |
| Composite + post | ≤ 4 ms |
| Frame CPU time | ≤ 8 ms p99 at 60 Hz, ≤ 5.5 ms at 120 Hz |
| API round trip (local) | ≤ 0.5 ms p99 |
| Config reload | ≤ 50 ms for 1k nodes; off the render thread |

Metrics: frame time histogram per output, GPU wait/present times, damage area,
number of imported buffers/fds, API messages/s, gesture-to-action latency, touch
input timestamp → first frame containing visual change, missed frames and
reason, script duration/aborts. Use a lock-free ring buffer readable via
`tridim debug metrics` (TD-017). The M0 bench command prints p50/p99/max and is
the CI gate for the CPU path.

Latency measurement: inject a timestamped `TouchContact`, force a known color
change in the first frame (HUD dot), capture via a virtual output/PipeWire, and
compute the timestamp difference; the VM test harness can do this without a
physical display (M1/M3).

## 11. Testing hooks

- `--probe-layers`: after `create_layer`, synthesize one centre tap and route
  focus/touch events. This exercises socket, picking, input ownership, effects
  and framing without a physical input device. Hidden and test-only.
- Headless IPC server binds a caller-provided socket; `HeadlessServer` exposes
  its runtime for assertions.
- `Runtime::touch_down/move/up`, `pointer_*`, `pick_at`, `snapshot`,
  `accessibility_tree` are public for integration tests.
- The pixel baseline is regenerated with `UPDATE_BASELINE=1 cargo test` and
  compared with mean/fraction tolerances.
- The perf gate automatically fails if p99 > configured ms.

## 12. Risks and mitigations

| Risk | Likelihood | Impact | Mitigation |
| --- | --- | --- | --- |
| Smithay protocol gaps / regressions | medium | high | pin versions, protocol conformance tests, wlroots fallback analysis, upstream patches |
| GPU driver bugs with dmabuf modifiers | high | high | format/modifier allow-list per GPU, import failure fallback, telemetry, test matrix |
| Input latency from multi-thread queues | medium | high | single-writer command queue, timestamp propagation, frame pacing, latency harness |
| 3D disorientation / lost windows | high | medium | overview, reset, focus fly-to, clamping, window list/search (M2), HUD |
| Script misbehavior | medium | medium | operation/memory budgets, deadline cancellation, worker isolation M3 |
| Touch gestures conflict with apps | high | medium | sequence ownership, edge-only WM gestures, per-app policy M2, tests with real toolkits |
| IME popup placement on oblique billboards | medium | medium | analytic caret mapping, screen-aligned popup, clamping, fcitx/ibus tests |
| HDR/color correctness | medium | medium | linear FP16, explicit transfer functions, color-management protocol, golden images |
| Session restore races | medium | high | journal versioning, grace window, idempotent layer restore, tests |
| Security of layer clients | low | high | peer creds, caps, quotas, no client shaders/bytes, fuzz parsers |
| Scope creep (becoming a DE/modeler) | high | medium | non-goals, milestone gates, shell as client |

## 13. Reference implementation caveats

- The CPU renderer skips near-plane clipping; a window crossing the camera is
  dropped rather than clipped. This is acceptable for tests and stated in the
  code; the GPU backend clips.
- The runtime does not yet consume Rhai hooks for rules/gestures/layouts;
  API gesture observation for app-owned 3D touch streams is implemented, but
  WM-level forwarding remains TD-014. The gaps are TD-013/TD-014.
- The Wayland host has no DRM/output, dmabuf, decoration, activation or IME
  path yet (TD-001/TD-002/TD-026); popups and subsurfaces are composited as
  scene children. It is still a protocol bootstrap,
  not a complete session.
- The IPC server is single-threaded per client with a writer thread; it is not
  yet integrated with a compositor event loop. The boundary (runtime + effects)
  is designed for that move.
- Texture/format tables and GPU import are not faked. The API accepts fds and
  enforces ownership/counts; it does not claim to display them.
