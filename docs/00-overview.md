# Tridim — Architecture Overview (one page)

Tridim is a Wayland-first window manager in which the desktop is a persistent
3D scene. The camera is a turntable/orbit camera; windows are planes (2D apps)
or client-authored objects (3D layers). Touch is a first-class input, not a
mouse emulation. All navigation, window manipulation, shell interaction and
gesture recognition share one input graph.

> **Normative status.** This document covers both the complete target design and
> the M0 reference implementation in this repository. The table in
> [Complete availability matrix](#complete-availability-matrix) marks the
> difference. The reference build is not a daily-driver compositor yet; see
> [`../KNOWN_LIMITATIONS.md`](../KNOWN_LIMITATIONS.md) for every gap and its
> completion path. The M1 bootstrap now hosts real xdg-shell/wl_shm clients
> with one static wl_output (verified by a real client test) and ships an
> experimental nested presenter; DRM/KMS, real multi-output, dmabuf/GPU and the
> shell remain the critical gaps.

## System picture

```mermaid
flowchart LR
    subgraph C["tridim compositor (Rust)"]
        W["Wayland frontend<br/>Smithay + xdg-shell<br/>layer-shell, text-input"]
        S["Scene graph + camera<br/>layouts, focus, picking"]
        I["Input & gesture engine<br/>mouse/touch/pen/keyboard"]
        R["Renderer<br/>Vulkan / GLES"]
        P["IPC broker<br/>tridim-layer v1"]
        K["Config + Rhai<br/>hot reload"]
        O["Session / outputs / portals<br/>logind, VRR, HDR"]
    end
    A["2D apps<br/>xdg-shell"] --> W
    L["3D clients<br/>Rust / Python / C"] --> P
    D["Tridim DE shell<br/>panel, launcher,<br/>notifications, lock"] --> W
    D --> P
    W --> S
    I --> S
    S --> R
    P --> S
    K --> S
    O --> R
    S --> W
    R --> DPY["DRM/KMS outputs"]
    S --> A11Y["AT-SPI bridge"]
    O --> SD["portals / logind / PipeWire"]
```

```text
                          ┌─────────────────────────────┐
 2D Wayland clients ─────▶│ Wayland frontend (Smithay)  │
  (xdg-shell, dmabuf)     │  seat, outputs, xdg-shell   │
                          └──────────────┬──────────────┘
 3D clients ──unix socket─▶ IPC broker ──┤ scene commands (channel)
 (layer protocol)         │  creds, caps │
                          └──────────────┤
                                         ▼
                          ┌─────────────────────────────┐
                          │ Scene graph + camera        │
                          │ focus, picking, layouts     │
                          └──────────────┬──────────────┘
                                         ▼
                          ┌─────────────────────────────┐
                          │ Render graph / GPU          │
                          │ Vulkan primary, GLES fallback│
                          └──────────────┬──────────────┘
                                         ▼
                          ┌─────────────────────────────┐
                          │ DRM/KMS: outputs, VRR, HDR  │
                          └─────────────────────────────┘
```

## Process and thread model

| Process | Responsibility | Isolation |
| --- | --- | --- |
| `tridim` compositor | Wayland server, scene, camera, layout, focus, picking, render scheduling, layer IPC broker, session state | session user; owns DRM master, input devices, layer sockets |
| `tridim-shell` (DE) | Panel, launcher, notification UI, OSD, settings, wallpaper/skybox, lock screen | ordinary client; uses layer API/3D shell protocol + portals; never touches DRM |
| notification daemon | `org.freedesktop.Notifications` implementation, history, DND policy | D-Bus activated, sandboxable |
| 2D application | ordinary Wayland client | normal Wayland security; buffer sharing via dmabuf |
| 3D client | submits scene/DMA-BUF/model layers over `tridim-layer` v1 | peer credentials + capability bits + quotas |
| portals / PipeWire / logind | screen cast, clipboard, input method, power/lock | standard system services |

Threads inside the compositor:

- **Wayland/event-loop thread** owns protocol state and mutates the scene via a
  single-writer command queue. Input and IPC threads never mutate the scene
  directly.
- **Render thread** receives an immutable scene snapshot per frame, records GPU
  work and presents. It never blocks on client protocols.
- **Input thread** (or libinput integration in the event loop) timestamps and
  normalises events, runs the gesture engine and sends semantic actions to the
  scene thread.
- **IPC broker** accepts layer clients, validates capabilities/quotas, converts
  protocol DTOs to commands, and routes input events back. One writer thread per
  client with bounded queues.
- **Script sandbox** executes Rhai hooks with operation/memory budgets on a
  dedicated thread; hooks are deadline-cancelled and never run on the render
  thread.

The reference code implements the scene/camera/input/picking/IPC/software-render
parts of this model headlessly. Smithay/DRM/GPU integration is TD-001/002.

## Render pipeline

1. **Scene update** — apply layout, direct manipulation, layer updates; validate
   invariants. The single-writer rule makes transactions cheap.
2. **Culling** — frustum cull world AABBs; occlusion cull opaque boxes/large
   planes with a coarse depth pyramid; 2D surfaces are never assumed opaque.
3. **Ordering** — opaque geometry uses a depth buffer; transparent surfaces are
   sorted back-to-front by view-axis depth with stable `z_priority`/insertion
   tie-breaks. 2D windows default to depth-tested, alpha-blended quads.
4. **GPU passes** — skybox/2D wallpaper → opaque 3D layers → 2D app planes with
   rounded corners/shadows → shell panel/notifications → gizmos/guides → HUD.
   MSAA 4x for geometry; text and 2D surfaces are rendered at native scale and
   sampled with correct sRGB filtering.
5. **Post** — color management, tone mapping (HDR), dithering, optional
   temporal anti-aliasing when the camera is settled, output encoding.
6. **Presentation** — per-output swapchain, frame pacing, VRR, direct scanout
   of fullscreen opaque buffers when policy allows, else composite.

Backends: Vulkan 1.3 is the primary renderer (explicit modifiers, HDR, VRR,
dmabuf import); GLES 3.2/EGL is the compatibility fallback; headless CPU
rasteriser is for tests. Windows/macOS are capture-based optional backends (see
[architecture](01-architecture.md)); the core design and API stay Wayland-first.

## Why these choices (summary)

| Decision | Alternative | Why | Cost |
| --- | --- | --- | --- |
| Smithay for the Wayland frontend | wlroots/C | native Rust, same ecosystem as niri, good dmabuf/text-input coverage; no C ABI | smaller protocol ecosystem than wlroots; must implement more policy |
| Vulkan primary + GLES fallback | wgpu only | explicit dmabuf modifiers, HDR, direct scanout, VRR control; GLES covers older GPUs | two renderer backends to maintain |
| Orbit camera default | free trackball | windows have canonical up; far less disorientation | less “modeling app” freedom; roll is explicit |
| Planes + 3D layer API | make every app a GPU client | zero-modification 2D compatibility; 3D is opt-in | layer API and input routing boundary |
| Unix socket + JSON + SCM_RIGHTS | Wayland extension | works for non-Wayland tools, trivially testable, fds still zero-copy | JSON is not a hot path for pixel data; large scenes need batching |
| KDL + Rhai | TOML + Lua | comments/hot reload friendly; Rhai is pure Rust, sandboxable, no C dependency | smaller scripting ecosystem; Rhai is slower than LuaJIT |
| Separate DE shell process | in-compositor widgets | crash isolation, normal client security, easier toolkit use | IPC boundary and extra latency |

## Complete availability matrix

Legend: **✅ covered** in code and tests; **◐ partial** — core exists, platform
or user-facing integration is missing; **○ designed** — complete design in these
docs, no implementation yet; **—** not applicable. Every ◐/○ has an issue id in
[`../KNOWN_LIMITATIONS.md`](../KNOWN_LIMITATIONS.md) and a milestone in
[`07-milestones.md`](07-milestones.md).

### Core window-system capabilities

| Capability | Status | What exists / what is missing | Completion path |
| --- | --- | --- | --- |
| Real 2D window hosting, mapping, resize | ◐ | Real xdg-shell/wl_shm clients map to scene planes with copied RGBA textures; popups and subsurfaces are composited as positioned children with input routing and popup dismissal; one static wl_output; keyboard/pointer/touch delivered; no DRM/KMS, multi-output, dmabuf, configure/resize policy or server-side decorations | TD-001/002, M1: output + dmabuf + configure; TD-026 for decorations |
| Control IPC (`tridim msg` query/action/subscribe) | ○ | Only the 3D layer protocol socket exists; no WM query/action channel, event subscription or CLI client | TD-027, M2: control socket, versioned JSON, query/action/subscribe, namespace decision |
| Render thread + immutable frame snapshot | ○ | Target model is documented (single writer, snapshot channel, render thread, per-output pacing); code shares `Arc<Mutex<Runtime>>` and renders on the frontend/bench thread | TD-028, M1/M2: command queue, snapshot, render thread, frame pacing |
| Focus, activation, raise/stack | ◐ | Focus state, `z_priority`, focus-preserving tie-break, focus events; real clients receive keyboard/pointer focus; no xdg-activation/foreign-toplevel or per-output focus | TD-001, M1: activation tokens, focus-stealing prevention, per-output focus |
| IME / text input in 3D | ○ | API `TextInputEvent` and caret anchor types; no text-input-v3/IME popup scene integration | TD-003, M2: text-input-v3 + input-method-v2, caret-plane billboard, candidate clamping |
| Clipboard and primary selection | ◐ | `wl_data_device_manager` v3 + primary-selection-v1, focus-following relay between 2D clients (two-client real test; foot works in the VM); no data-control/portal fallback, MIME allow-list or 3D API clipboard bridge | TD-004, M2: data-control, portal, allow-list, API bridge |
| Drag and drop, incl. 3D drop targets | ○ | API DnD event/response types, ray-plane UV mapping design; no drag icon/offer state machine | TD-005, M2: DnD state machine, 3D hit testing, drag icon billboard |
| Notifications | ◐ | DE notification models, billboard placement, level/actions; no `org.freedesktop.Notifications` daemon or portal integration | TD-006, M2: daemon + history + DND + input plumbing |
| Multi-monitor, mirror/extend, mixed DPI | ○ | Camera/viewport/render layout math single-output-agnostic; no output manager, per-output camera/frame pacing | TD-007, M1: Smithay output map, per-output camera/viewport, fractional scale policy |
| Session save / restore | ○ | `instance_key` in Hello, state snapshot struct; no on-disk session journal or relaunch | TD-008, M2: versioned session file, systemd scopes, xdg-activation restore |
| Crash recovery | ○ | Layer fd ownership and client disconnect cleanup; no watchdog/journal/reconnect | TD-009, M2: supervisor + journal + clients re-handshake with `instance_key` |
| Lock screen and power | ○ | DE lock-screen state flag, `lock-on-suspend` config; no ext-session-lock-v1 or logind | TD-010, M2: ext-session-lock-v1, logind idle/suspend, PAM lock helper |
| Accessibility / screen readers | ◐ | Flattened `accessibility_tree()` with screen rects/focus/depth; no AT-SPI bridge or 3D spatial descriptions | TD-011, M3: AT-SPI2 bridge, stable roles/names, spatial announcement policy |
| 2D app compatibility as planes | ◐ | Real SHM clients copied into planes and rendered by the CPU path, including xdg_popup menus/tooltips and wl_subsurface content; no dmabuf/GPU, configure/resize or server-side decoration policy | TD-001/002, M1/M2; TD-026 for decorations |
| Pointer capture / relative motion | ○ | Protocol `PointerLock` capability is deny-by-default; no zwp_relative_pointer/pointer-constraints bridge | TD-001, M2 |
| Fullscreen / direct scanout | ○ | API flags/capability negotiation; no output policy/direct scanout | TD-007/016, M3 |
| HDR / color management | ○ | Renderer abstraction and wallpaper colors; no wp-color-management, HDR metadata, PQ/HLG | TD-016, M3 |
| VRR / frame pacing | ○ | Frame-time benchmark only; no per-output VRR or deadline scheduling | TD-016, M3 |

### Touch, 3D and shell

| Capability | Status | What exists / what is missing | Completion path |
| --- | --- | --- | --- |
| Unified touch/mouse/pen/keyboard abstraction | ✅ | `tridim-core::input`, sequence ownership, timestamps, pressure/size, pointer path | extend with libinput/Smithay event mapping in M1 |
| Blender-style mouse/keyboard + Prisma3D-style touch defaults | ✅ | MMB orbit, Shift/Ctrl+MMB pan/dolly, wheel zoom, Numpad 1/3/7 views, Home/Numpad-period framing, G/R/S gizmos; one-finger orbit, two-finger pan/pinch/twist; unit tests in `tridim-core`/`tridim-compositor`/`tridim-nested` | configurable key/gesture bindings and Numpad 5 ortho (TD-013/M2) |
| Complete touch gesture system | ✅ | tap/double/long-press/drag/2-finger pan/pinch/rotate/twist/3-finger/4-finger/edge/palm rejection tests | add libinput timestamps, gamepad/VR mappings, on-device tuning |
| Mode separation (navigate vs manipulate) | ✅ | Target arbitration + explicit mode lock + gizmo; tests | on-device discoverability/HUD in M2 |
| 3D ray picking, touch target inflation, depth ambiguity | ✅ | ray/OBB-plane picking, 44 px min, focus/priority/cycle policy, tests | per-pixel mask picking for alpha content in M2 |
| Direct window manipulation (grab/move/rotate/scale/stack) | ◐ | window drag, gizmo translate/rotate/scale, pinch/spin, snapping, undo; no inertial throw/alignment guides rendering/stack reorder | M2 (inertia + stack drag + guide overlay) |
| Touch passthrough to 2D apps | ◐ | real `wl_touch` forwarding verified with a real client; no app input-region negotiation | TD-001/M2 |
| Billboarding and tilted-plane precision | ✅ | camera-facing/cylindrical billboards, ray-plane UV mapping, tests | on-device calibration test in M2 |
| 3D layer API (submit/pick/input/lifecycle) | ✅ (headless) | typed protocol, capabilities, quotas, fd framing, server/client, e2e tap/focus/gesture observer | GPU content import and WM-level gesture forwarding in M2 |
| Nested presenter (winit + softbuffer) | ✅ design | ◐ VM-validated under Xvfb in Fedora 45: hosts weston-terminal, renders it, routes pointer/keyboard, resizes and exits cleanly; touch and the real-app matrix are pending | TD-025/TD-019; foot needs TD-004 |
| 3D clients own render pipeline (DMA-BUF) | ◐ | descriptor/fd transport and `submit_frame` with reference counting; no EGL/Vulkan import | TD-002, M1/M2 |
| Model import (glTF/GLB/OBJ) | ○ | protocol types/security allow-list; no importer | TD-015, M2 |
| Client-rendered scene description | ✅ (CPU) | protocol model, software renderer of boxes/planes, update path | GPU renderer + full glTF/PBR in M2 |
| DE suite with 3D presentation | ◐ | panel arc segments, notification/launcher placements and touch hit tests; no shell process or settings app | TD-012, M2 |
| DE touch interactions / edge gestures | ✔ design + core edge gestures | edge recognizer, panel/launcher/notification models; no panel actions wired except shell events | M2 |
| Notifications in view | ◐ | placement math and state; not shown in runtime scene yet | M2 |
| Lock screen 3D | ○ | state/config only | TD-010, M2 |

### Customisation, quality and delivery

| Capability | Status | What exists / what is missing | Completion path |
| --- | --- | --- | --- |
| KDL configuration, validation, hot reload rollback | ✅ | strict parser, line/col diagnostics, atomic reload, tests, watcher in CLI | add schema version/migration in M3 |
| Scriptable layout / rules / curves / gesture maps | ◐ | Rhai host with 4 hooks and budgets/tests; runtime wires static KDL gestures and simple rules; custom layout/camera/gesture script hooks not all wired | TD-013, M3 |
| Camera behavior customisation | ◐ | KDL fov/inertia/twist/bounds; script curve host; no per-preset camera scripts | TD-013, M3 |
| Shaders / wallpaper | ◐ | shader config and example WGSL; software renderer uses gradient; GPU shader pipeline missing | TD-002/013, M3 |
| Window rules | ◐ | glob app/title/role, billboard/anchor/position/height/opacity/z/workspace/pinned; script predicates not evaluated at runtime | TD-013, M2 |
| Layout primitives | ✅ | free/grid/arc-wall/ring/stack/focus-context + snapshots | add user layouts via script in M3 |
| Overview / fly-to / reset / anchors | ◐ | overview, focus, reset, mini-map data via scene bounds; no visible mini-map or named anchors | M2 |
| Anti-lost search/window list | ○ | accessibility tree/list data; no UI/search | M2 |
| GL/GLES/Vulkan | ○ | renderer contract + CPU reference; no GPU backend | TD-002, M1 |
| Multi-backend Windows/macOS | ○ | capture-based design | TD-020, M3 |
| Performance budgets / CI gate | ◐ | bench command + p50/p99 gate script; numbers firmware-dependent; no GPU path yet | TD-018, continuous |
| Observability (frame tracing, API trace, touch trace) | ○ | benchmark and debug e2e; no tracing spans/ring buffers | TD-017, M3 |
| deb/rpm/Arch packages | ✅ | builder produces real artifacts; no signatures | TD-021 |
| Automated tests | ✅ | 108 tests incl. proptest, snapshots, socket e2e, real xdg-shell, popup/subsurface, clipboard and primary-selection clients, pixel baseline, perf | expand app matrix and VM matrix |
| Daily-driver completeness | ○ | requires M1+M2 and the TD-* gaps | M1/M2 exit criteria |

## Scope discipline

Tridim does **not** try to be a display server for remote rendering, a VR
compositor, or a 3D modeling application. It is a window manager whose scene is
3D. Features outside that boundary (spatial audio, scene editing, physics) are
explicit non-goals; they can consume the same API as ordinary 3D clients.
