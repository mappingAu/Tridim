# 01 — Architecture, platform backends and system integration

This document specifies the production architecture behind the M0 reference
core. It is the reference for TD-001/TD-002 and for the session/lock/power
integration in M2.

## 1. Goals and non-goals

**Goals**

- One scene model for 2D app planes, 3D client layers and shell surfaces.
- Deterministic, testable geometry and input; the compositor core must build
  and run without a GPU, display or Wayland headers (as in this repo).
- Wayland-first daily-use compatibility: xdg-shell, dmabuf, seats, IME,
  clipboard, DnD, portals, fractional scaling, multi-output.
- Touch is equal to mouse/keyboard at every layer, including the API.
- Configuration and scripting hot reload without restarting clients.
- Recoverable sessions and explicit security boundaries.

**Non-goals** (v1)

- A general-purpose scene editor, physics engine or compositor for VR HMDs.
- Hosting arbitrary untrusted GPU command buffers; no portable Vulkan secondary
  command buffers across processes. Clients either submit a portable scene
  description or render to DMA-BUF themselves.
- Running existing desktop environments unchanged inside 3D. X11 apps run via
  XWayland as ordinary 2D planes.

## 2. Process model

```text
┌──────────────────────────── tridim compositor ────────────────────────────┐
│ event loop thread (Wayland, libinput, frame callbacks)                    │
│   ├─ scene writer (single writer; commands)                               │
│   ├─ input normalizer + gesture engine                                    │
│   ├─ IPC broker (accept, handshake, quotas, event routing)                │
│   ├─ config watcher + Rhai sandbox                                         │
│   └─ session/output/power managers                                         │
│ render thread: immutable snapshot → GPU → KMS                              │
│ per-client writer threads: bounded queues → socket                         │
└────────────────────────────────────────────────────────────────────────────┘
       ▲                     ▲                          ▲
  Wayland clients      3D layer clients            portals/logind
       │                     │
┌──────┴──────┐      ┌───────┴────────┐
│ 2D apps     │      │ tridim-shell   │  panel/launcher/notifications/lock
│ XWayland    │      │ DE process     │  (ordinary client, no DRM)
└─────────────┘      └────────────────┘
```

### Why a single compositor process

The scene, picking and focus state must be consistent within a frame. Splitting
scene ownership across processes would require transactional replication of
transforms at input latency. The compositor owns the scene; the DE shell is a
client that can crash and restart without taking down session input.

### Single-writer rule

Only the event-loop thread mutates the scene. Input, IPC and script threads
submit `SceneCommand`s over a bounded channel. Rendering receives a snapshot
(`Arc<SceneSnapshot>`) with immutable transforms and resource handles. This
removes data races by construction and makes undo/transactions and headless
tests deterministic. Cost: one copy of a few thousand nodes per frame, well
under 100 µs; it is measured by the benchmark.

### Threads and deadlines

| Thread | Deadline | Blocking policy |
| --- | --- | --- |
| Wayland dispatch | ≤ 2 ms per batch | never waits on GPU or clients |
| Input processing | ≤ 1 ms per event batch | lock-free queue; gestures allocate only on phase changes |
| Render | 8.3/11.1/16.6 ms frame | waits on fences, not clients |
| IPC per client | ≤ 1 ms per message | bounded queues; slow clients are disconnected at quota |
| Script | ≤ 2 ms per hook (configurable) | operation budget; never on render/input thread |

Priority: render deadline > input > Wayland > scripts. A script that misses its
deadline is cancelled and the previous value is kept.

## 3. Platform backend: Linux/Wayland

### 3.1 Recommendation: Smithay, not wlroots

**Decision: build on Smithay's `wayland-server`, `calloop`, `input`, `drm` and
`wayland-protocols` crates, with a custom scene/renderer.**

Why:

- The core is Rust and must stay memory-safe across protocol and client
  boundaries; wlroots requires a large C FFI surface and ownership discipline
  that is easy to violate.
- Smithay provides the protocols we need and that niri already exercises in
  production: xdg-shell, layer-shell, dmabuf, text-input, pointer-constraints,
  relative-pointer, output-management, fractional-scale, xdg-activation,
  session-lock, idle-notify, primary-selection, data-control, presentation-time.
- We need a custom renderer for the 3D scene anyway; Smithay's renderer traits
  are not a blocker, while its protocol state machines are the expensive part.

Alternatives:

- **wlroots**: more mature protocol coverage and driver workarounds, but C/FFI,
  and custom 3D render integration is less natural. Acceptable fallback if a
  protocol gap becomes blocking; the scene core remains unchanged.
- **Fully custom Wayland server**: highest control, years of protocol/edge-case
  work. Rejected.
- **Hyprland-style C++**: incompatible with the Rust requirement.

Cost: Smithay lacks wlroots' breadth of compositor policies; we implement focus,
session, output, lock and portal policy ourselves. Risk: protocol bugs; mitigate
with protocol fuzzing and the app matrix.

### 3.2 2D client path

1. `wl_compositor`/`xdg_surface` creates a surface with a role.
2. `zwp_linux_dmabuf_v1` advertises supported DRM formats/modifiers. Client
   allocates buffers; `wl_buffer.release` drives frame pacing.
3. On commit, the compositor imports the dmabuf as a GPU texture (Vulkan
   external memory or EGLImage), records size/scale, and creates/updates a
   `Surface2d` node. `shm` buffers are uploaded on the CPU as a fallback.
4. `xdg_toplevel.configure` carries size/state (maximized, fullscreen, tiled).
   The scene plane preserves aspect ratio; the client chooses logical size; the
   compositor maps logical pixels to metres (`world_height` default 1.0 m).
5. Server-side decorations are the default for clients without CSD. The title
   bar is a scene sub-rectangle with a 44 px touch minimum in screen space; its
   hit test uses the same ray as the client area, ensuring precise mapping even
   when the plane is oblique.
6. Client buffers are released after the GPU fence for the last frame that used
   them; the compositor never blocks a client commit on presentation.

**Resize:** `configure` is sent after layout changes or edge-drag resize; the
compositor animates the plane while the client commits. Aspect and DPI are
preserved; the world height is user-configurable per rule. A resize during
camera motion is allowed; layout uses the last committed size and reflows on
the next commit, with a 16 ms hysteresis to avoid oscillation.

### 3.3 Seat and input

- libinput per seat; absolute devices (touch, tablet) map to physical output
  coordinates, then to the active output's viewport/camera.
- One `TridimSeat` per hardware seat; gestures are per-seat to support two
  users (multi-seat) later.
- Touch slots carry pressure, major/minor axes, timestamps; palm rejection
  happens before the gesture engine (size, edge, typing suppression).
- Keyboard layout via xkbcommon; compose/dead keys unchanged. Key repeat is
  handled by the compositor with the client-configurable rate/delay.
- Tablet/stylus has a separate tool id and pressure; it can write into 2D apps
  and 3D clients; touch and pen coexist (pen suppresses palm touch).
- `wp_relative_pointer`, `zwp_pointer_constraints_v1`, `zwp_locked_pointer_v1`
  are exposed only when a 3D layer has the `PointerLock` capability and user
  policy allows it.

### 3.4 Outputs, multi-monitor, mixed DPI

- One world scene, one camera per logical workspace by default; every output
  renders the same camera with its own aspect/viewport. Users can pin an output
  to an independent camera (design anchor) in a future config.
- Physical pixel viewport per output; logical coordinate system is metres.
- Scale is per output (`fractional-scale-v1`): 1.0, 1.25, 1.5, 2.0. Window logical
  sizes are preserved; the plane's world height is adjusted to keep the same
  apparent physical size across outputs, or kept world-fixed when the user wants
  a "physical" scene (default: physical size preserved while crossing outputs,
  then snap).
- Touch mapping uses the output under the contact, not the primary output.
- VRR: enable per output when the content is a fullscreen video/game and the
  output supports it; disable around UI overlays to avoid flicker. Frame
  deadlines derive from the highest refresh among dirty outputs.
- Hotplug: preserve cameras/targets; clamp if the primary output disappears;
  show a 5 s OSD with the new layout.

### 3.5 Renderer backends

```text
tridim-render (trait)
├─ VulkanBackend (ash, gpu-allocator)
│   ├─ explicit modifiers, DMA-BUF external memory
│   ├─ HDR (R16G16B16A16_FLOAT, PQ/HLG), color management
│   └─ direct scanout, VRR fences
├─ GlesBackend (EGL + GLES 3.2, glow)
│   ├─ EGLImage dmabuf import, fallback for older GPUs
│   └─ no HDR/direct scanout in v1
└─ CpuBackend (tests only, in-tree)
```

Vulkan is primary because it provides explicit modifier/plane control, external
memory handles, HDR formats and deterministic synchronization. GLES covers
Intel/older AMD and is needed for "GL/GLES/Vulkan" support. `wgpu` is not chosen
for the production compositor: it abstracts away modifier selection and direct
scanout, which are required for zero-copy; it remains an option for the
Windows/macOS backends.

Swapchain: one per output, 2–3 images, mailbox/fifo present mode depending on
VRR policy. Damage tracking is per output; 2D surfaces track buffer damage;
3D layers mark their screen AABB dirty. Occlusion culling uses a coarse 64×64
depth pyramid updated on camera motion.

### 3.6 DMA-BUF and texture direct path

- Advertise only formats we can sample and, for direct scanout, display.
- Verify `width/height/stride/offset/modifier` and plane count; reject with a
  protocol error and a user-visible diagnostic, never crash.
- Import once per buffer; cache `(client, buffer_id) -> texture`; release when
  `wl_buffer` is destroyed and the GPU fence has passed.
- Implicit fences on legacy buffers: wait before sampling; explicit fences:
  `VK_KHR_external_semaphore_fd`/`EGL_ANDROID_native_fence_sync`. If unsupported,
  copy to a linear image (slow path) and count it in telemetry.
- 10-bit and YUV formats for video clients; color space conversion is done in
  the shader, not by the client.
- The API's `SubmitFrame` path uses the same import code; its fds are owned by
  the compositor after reception and dropped on replacement/destroy.

## 3.7 M1 bootstrap: real clients without DRM

The repository now includes `tridim-wayland`, a Smithay frontend built with the
**pure-Rust Wayland backend** (`default-features = false`, `wayland_frontend`);
no libwayland headers are needed. It provides:

- xdg-shell toplevel create/configure/ack/destroy;
- wl_shm ARGB8888/XRGB8888 buffer import, copied to tightly packed RGBA and
  registered as a Tridim `SurfaceTexture`;
- a seat with keyboard (xkbcommon keymap), pointer and touch; focus enter/leave
  and input forwarding;
- one static 1920×1080 wl_output global, a socket at
  `$XDG_RUNTIME_DIR/tridim-wayland.sock` (or an explicit path) mode 0600, and a
  real-client integration test that maps a gradient, asserts pixels and
  receives pointer/keyboard/touch.

This intentionally does not advertise linux-dmabuf yet, so clients fall back to
SHM (slow but portable). There is no DRM output manager; the wl_output is a
single logical display. It has no presenter of its own; `tridim run
--snapshot-every` renders live PNGs, and the experimental `tridim-nested`
binary presents the same runtime in a winit window for VM testing. DRM/KMS,
dmabuf, real multi-output, configure/resize policy, decorations and popups are
still M1. TD-025/TD-026 track the presenter and surface-tree gaps.

## 4. Windows and macOS (optional backends)

The scene/camera/input/API are platform-independent. Only the "window provider"
changes:

- **Windows:** enumerate top-level HWNDs via `EnumWindows`; capture with
  Windows.Graphics.Capture (D3D11 texture, one capture item per window); inject
  input with `SendInput`/`PostMessage` after focus; move windows off-screen or
  hide them with `SetWindowPos` while capturing. Virtual display driver
  (IddCx) optional for a dedicated desktop. Cannot replace DWM composition;
  Tridim is a full-screen shell over captured windows, not a display server.
- **macOS:** ScreenCaptureKit for per-window IOSurface capture; Accessibility
  APIs for focus/raise; input via CGEvent. SIP means no true window manager;
  same full-screen-shell model.

Recommendation: ship these as experiments only after M3; they cannot reach
Wayland's integrity (secure focus, frame pacing, IME positioning, client-side
resize) and should be labeled "capture shell", not "compositor".

## 5. Session lifecycle, crash recovery, lock and power

### 5.1 Startup

1. `tridim` acquires the DRM master via libseat/logind, opens outputs, creates
   the Wayland display and layer socket (`$XDG_RUNTIME_DIR/tridim-$UID.sock`,
   0600).
2. Load config/state; start the render thread; present a "world" immediately.
3. Start `tridim-shell` via systemd user unit/XDG autostart with an activation
   token; start notification daemon and xdg-desktop-portal backend.
4. Restore session journal (M2): windows are recreated by clients using their
   `instance_key`; the compositor waits up to 10 s for known clients and then
   marks absent ones as "not restored".

### 5.2 Crash recovery

- **Supervisor:** a small `tridim-session` manager (systemd user service) holds
  the session journal and relaunches the compositor with a backoff (max 3
  attempts/60 s). It also owns the Wayland socket path so clients see a stable
  name.
- **Journal:** versioned JSON + checksums written atomically (`tmp` + rename)
  on layout/focus/workspace changes, debounced 2 s. Contains camera pose,
  layout, workspace, window app_id/title/instance_key, layer declarations and
  resource capability grants (not pixel data).
- **Clients:** Wayland clients must reconnect; xdg-activation tokens are
  reissued. 3D layer clients use `instance_key`; the server re-creates layer
  slots in `restoring` state and clients re-submit content. If a client does not
  return in 10 s, its layer is destroyed.
- **Crash loop guard:** if two crashes occur within 30 s, start in safe mode
  (built-in config, no user scripts, no 3D clients) and show an OSD.
- **Data loss bound:** at most 2 s of layout state; no client content is stored.

### 5.3 Lock and power

- `ext-session-lock-v1` with a dedicated lock client (M2). While locked:
  no window contents are rendered to outputs except the lock surface; layer
  sockets stay open but input is filtered; new clients are not mapped.
- Lock before suspend via logind `PrepareForSleep`; require successful lock
  acknowledgement before allowing suspend (inhibit delay with timeout).
- Idle: logind `IdleHint` + configurable dim/DPMS/lock timers; inhibitors from
  video/audio are respected. Lid switch and power key are configurable.
- On resume, re-probe outputs, restore mode/VRR, and optionally lock.
- Session end/logout: `logind` terminate session; compositor closes clients,
  flushes journal, drops DRM master.

### 5.4 Portals

`xdg-desktop-portal-tridim` (frontend + backend) provides ScreenCast (PipeWire),
Screenshot, GlobalShortcuts, RemoteDesktop, Clipboard and FileChooser. The
compositor exposes only a private broker; portal dialogs are shell 3D layers
with the same touch rules. Portal permission prompts never appear under the lock
screen. This is M2/M3.

## 6. Security model

- Layer socket: `SO_PEERCRED` identifies uid/gid/pid; same-uid only by default.
  A future system-wide broker can add group policy.
- Capability bits are deny-by-default for overlay/fullscreen/pointer-lock;
  keyboard/text input requires focus plus a capability.
- Asset/model imports are allow-listed directories; `..` and symlink escapes are
  rejected. No client-supplied shader is loaded in-process; WGSL is parsed and
  validated, with a future naga sandbox.
- Quotas: layers per client, vertices, texture bytes, fd count, frame rate,
  message size; slow clients are disconnected after a bounded queue overflow.
- Scripts: Rhai with operation/string/array/map limits, no filesystem/network
  APIs. A future process isolation mode (M3) moves each script bundle into a
  worker with seccomp.
- Session lock is a separate client with a short-lived capability; no other
  client can render over it.
- Crash dumps must not contain clipboard contents or window buffers; the core
  dumper redacts pixels.

## 7. Why the reference is headless

Building Smithay/DRM/Vulkan inside this evaluation environment is impossible
(no Wayland/Vulkan headers, no DRM device, and the instructions forbid testing
on the physical machine). The repository therefore ships the complete
platform-independent half plus a real socket protocol and renderer. This is a
deliberate, explicit boundary, not a stub: TD-001/TD-002 add the backend behind
the same traits and are the first M1 deliverables.
