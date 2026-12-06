# 03 — Input, touch gestures, 3D picking and direct manipulation

This is the normative input design. The reusable implementation is
`crates/tridim-core/src/input.rs` (state machine) and
`crates/tridim-core/src/picking.rs` (geometry). The compositor wires targets,
actions and effects in `crates/tridim-compositor/src/runtime.rs`.

## 1. One semantic layer for every device

| Device | Raw source | Normalised event | Notes |
| --- | --- | --- | --- |
| Mouse | libinput pointer/buttons/axes | `PointerMotion`, `PointerButton`, `PointerAxis` | pressure=1; hover available |
| Touchscreen | libinput slots | `TouchContact` with pressure, major_mm, timestamp | per-contact id, phase, palm rejection |
| Pen/tablet | libinput tablet tool | pointer with pressure + `TouchContact.pen` | pen takes priority over palm; eraser maps to right button policy |
| Touchpad | libinput gestures or raw 2-finger | axis/gesture events | compositor treats 2-finger scroll as pan/dolly by config |
| Keyboard | xkbcommon keymap | `Key` + modifier state | mode toggle and navigate-layer modifier |
| SpaceMouse | HID 6DoF | six semantic axes | orbit/pan/dolly/roll; deadzone + exponential curve |
| VR controllers | OpenXR (future) | pose + trigger/grip/stick | ray-pointer + grab semantics; TD-020 |

Backends resolve **what** is under the pointer and pass a `Target` with the
event. The core never guesses from a raw screen point. Targets:
`Background`, `WindowChrome(node)`, `WindowContent(node)`, `Gizmo(node,handle)`,
`Shell(node)`.

## 2. Layer separation: navigation vs operation

Two mechanisms, deliberately redundant:

1. **Target separation (always on).** A drag that starts on empty space
   navigates the camera. A drag that starts on a title bar/gizmo manipulates a
   window. A touch that starts inside app content belongs to the app. This is
   how Blender-style viewport navigation and object manipulation coexist.
2. **Explicit mode lock.** `InteractionMode::Navigate | Manipulate` is toggled
   by `Super+Space`, the four-finger tap, or the HUD. In `Manipulate`, a
   one-finger drag on empty space moves the selected window instead of orbiting;
   inertia is suppressed. In `Navigate`, the background one-finger drag always
   orbits.

Why both: target separation is fast and discoverable; the mode lock is needed
for precision work with a selected distant window and for touch users who want
to stop accidental camera motion. The mode is shown in the HUD at all times.

On touch, the mode is indicated by a coloured edge rail and a mode glyph; a
four-finger tap toggles it. A title-bar tap selects the window and opens the
gizmo without changing the global mode, so a quick touch workflow never needs
the mode menu.

### Blender-style mouse defaults

The mouse mapping follows Blender's viewport conventions. Middle-drag
navigation works **anywhere over the scene, including over window content**, so
a plane never blocks camera movement; left-click still goes to the app.

| Input | Action |
| --- | --- |
| Middle drag | orbit (yaw/pitch around target) |
| Shift+middle drag | pan camera in the view plane |
| Ctrl+middle drag | dolly (vertical drag) |
| Wheel | dolly (zoom) |
| Shift+wheel | pan horizontally |
| Ctrl+wheel | dolly with a fine step |
| Left click | select/focus the hit; empty space clears selection |
| Left drag on background | orbit fallback for mice/trackpads without a middle button |
| Left drag on title bar | move window in the camera plane |
| Left drag on gizmo | translate/rotate/scale along the handle |
| Right click | pass to the focused app; on empty space reserved for future context menus |
| `Super+Space` | toggle navigate/manipulate |
| Holding `Super` (config `navigate-mod`) | temporary navigate while over a window/gizmo |
| `Super+Tab` | overview |
| `Super+arrows` | focus next/prev, fly-to |
| `Super+0` (config) | reset camera |
| Esc | clear selection / close overlay |

### Blender-style keyboard defaults (when no app has keyboard focus)

These run only when the focused surface is not a real client surface, so typing
into a terminal still produces normal characters. `Super+Space`, `Super+Tab`
and `Super+arrows` remain global.

| Key | Action |
| --- | --- |
| Numpad 1 / 3 / 7 | front / right / top view (target and zoom preserved) |
| Ctrl+Numpad 1 / 3 / 7 | back / left / bottom view |
| Home | frame all windows on the workspace |
| Numpad . or F | frame the selected window |
| G / R / S | translate / rotate / scale gizmo for the selected (or focused) window |
| Tab | toggle Navigate/Manipulate mode (Blender's mode switch analogue) |
| Esc | clear selection and gizmo |

Not implemented yet: Numpad 5 orthographic/perspective toggle, Numpad 0 camera
view, trackball rotation. Numpad 5 is deliberately a no-op rather than a
surprising mode change.

### Prisma3D-style touch defaults

Tridim's touch layer uses the same gesture vocabulary as a mobile 3D editor:
one finger moves the view, two fingers pan/zoom, a tap selects. The sequence
ownership rule above still applies (a touch that starts inside app content
belongs to the app).

| Touch input | Area | Action |
| --- | --- | --- |
| One-finger drag | background | orbit around the target (Prisma3D rotate view) |
| Two-finger drag | background | pan camera |
| Pinch | background | dolly (zoom in/out) |
| Two-finger twist | background | roll camera (`camera.twist = "roll"` default) |
| Tap | background | clear selection / close gizmo |
| Double tap | background | reset camera |
| Tap | title bar | focus; double tap flies to the window |
| Tap | window content | focus + pass the tap to the app (app policy) |
| Long press | any WM target | context menu / gesture hint |
| Two-finger tap | background/chrome | undo the last window transform |
| Three-finger tap | background | overview |
| Four-finger tap | background | toggle Navigate/Manipulate |
| Edge swipe | edge | launcher / notifications / back (see table below) |

`InputEngine` emits one-finger orbit, two-finger pan, dolly and twist deltas
independently; the camera composes them. A single-finger drag that starts on
window content is forwarded to the app, matching the “apps own complete touch
streams” rule.

## 3. Complete gesture table

Defaults are implemented in `GestureMap` and configurable through KDL
`gesture` nodes. “Area” is the target at the first contact. Multi-finger gestures
use the **sequence ownership** rule below: the first contact decides whether the
sequence is WM-owned; a client-owned sequence is never stolen.

| # | Gesture | Fingers | Start area | Default semantic action | Emitted API event | Configurable |
| --- | --- | --- | --- | --- | --- | --- |
| 1 | Tap | 1 | background | clear selection / close gizmo | — | yes |
| 2 | Double tap | 1 | background | reset camera to default | — | yes |
| 3 | Tap | 1 | window title/gizmo | focus + open translate gizmo | gesture (to app if content) | yes |
| 4 | Double tap | 1 | window title | focus + fly-to window | — | yes |
| 5 | Tap | 1 | window content | **pass to application** (and focus) | touch/pointer to app | app policy |
| 6 | Long press | 1 | any WM target | context menu / gesture hint | gesture | yes |
| 7 | Drag | 1 | background | orbit camera (or move selected in Manipulate) | — | yes |
| 8 | Drag | 1 | title bar | move window in camera plane | — | yes |
| 9 | Drag | 1 | gizmo handle | translate/rotate/scale along handle | — | yes |
| 10 | Drag | 1 | app content | pass to app | touch/pointer | app policy |
| 11 | Tap | 2 | background/chrome | undo last window transform | — | yes |
| 12 | Drag (translate) | 2 | background | pan camera | — | yes |
| 13 | Pinch | 2 | background | dolly camera (zoom in/out) | — | yes |
| 14 | Twist | 2 | background | camera roll by default (`twist="roll"`, or orbit/disabled) | — | yes |
| 15 | Drag (translate) | 2 | title bar | move window in camera plane | — | yes |
| 16 | Pinch | 2 | title bar | scale window uniformly | — | yes |
| 17 | Twist | 2 | title bar | rotate window around its surface normal | — | yes |
| 18 | Drag / pinch / twist | 2 | gizmo handle | feed the active gizmo handle | — | yes |
| 19 | Tap | 3 | background | toggle overview | — | yes |
| 20 | Horizontal swipe | 3 | background | workspace next/prev (direction) | — | yes |
| 21 | Vertical swipe | 3 | background | focus next/prev | — | yes |
| 22 | Tap | 4 | background | toggle Navigate/Manipulate | — | yes |
| 23 | Horizontal swipe | 4 | background | workspace next/prev | — | yes |
| 24 | Vertical swipe | 4 | background | overview | — | yes |
| 25 | Edge swipe from bottom | 1 | bottom 26 px | launcher (up) | gesture | yes |
| 26 | Edge swipe from top | 1 | top 26 px | notification center (down) | gesture | yes |
| 27 | Edge swipe left/right | 1 | left/right 26 px | back / close overlay | gesture | yes |
| 28 | Edge tap | 1 | edge | show the edge affordance; no action on release | — | yes |
| 29 | Tap | 1 | shell panel item | activate shell item | shell effect | yes |
| 30 | Swipe | 1 | shell panel | scroll panel/notification stack | shell effect | yes |
| 31 | Long press | 1 | app content | app-defined (passed) | touch | app policy |

Additional rules:

- **Pinch + pan + twist can be simultaneous** for a background two-finger
  gesture. The engine emits pan, dolly and twist deltas independently; the
  camera composes them. A deadzone per component avoids jitter.
- **Two-finger twist is camera roll by default**, not orbit. Rolling is the
  screen-plane rotation users expect from a physical object; yaw is easier with
  one finger. `camera.twist = "orbit"` maps it to yaw for Blender users;
  `"disabled"` ignores it.
- **Three/four-finger gestures are discrete.** Continuous 3D navigation with
  3+ contacts is too easy to trigger accidentally, so only tap/swipe are
  recognized. This is deliberate and configurable only by changing bindings,
  not by adding continuous 3+ finger actions in v1.
- **Edge swipes are captured before orbit**; an edge-initiated one-finger drag
  never orbits. The edge map refines by edge: bottom→launcher, top→notifications,
  left/right→back, unless a config binding says otherwise.
- **Touch targets**: touch picking inflates a target to at least 44 CSS px
  (WCAG 2.2 recommends 24 px minimum; Tridim's default is 44). Shell controls
  use 44–48 px. Mouse picking uses the exact geometry.

### Sequence ownership and conflict resolution

Touches are grouped into a sequence at first contact. The engine decides once:

```text
first contact target = WindowContent(app)
    → sequence owner = app
    → every contact that lands on that app is sent as Down/Move/Up
    → contacts outside are swallowed for this sequence
    → no WM gesture may claim any contact
first contact target != WindowContent
    → sequence owner = WM
    → all subsequent contacts are WM-owned, even over app content
    → camera/window/gizmo/shell gestures may use them
```

Consequences:

- Apps always receive complete, consistent touch streams; the compositor never
  sends a Down and then steals the contact for a gesture.
- Two-finger WM gestures must start on background, chrome, gizmo or shell. If a
  user starts inside an app and expects a desktop pinch, the app gets it; this
  is the correct compatibility trade-off. A future per-app “reserve multi-touch”
  opt-in (M2) can change it.
- Edges win only for WM-owned sequences; an edge strip is not stolen from an
  app that already received the contact.
- Gesture ownership is resolved by *thresholds*, but ownership is fixed at
  contact-down. Movement thresholds (8 px single, 14 px multi, 4% pinch, 3.4°
  twist, 500 ms tap, 300 ms double-tap, 550 ms long-press) only decide when an
  action is emitted, not who owns it.
- A gesture is not emitted while a pointer is held with no motion beyond the
  slop; a long press fires once and cancels the tap.
- Palm rejection: contacts with major axis > 25 mm are ignored before ownership;
  while typing, touches within 40 mm of the keyboard/trackpad edge are ignored
  for 300 ms (config); a physical palm rejection from libinput is also honored.
- Undo: every completed direct manipulation pushes one entry to the bounded undo
  stack; two-finger tap invokes undo. A cancelled gesture emits end/cancel
  events but does not push an entry if nothing changed.

## 4. 3D picking algorithm

### 4.1 Screen ray

Given a screen point `s` in physical pixels, viewport `W×H`, inverse
view-projection matrix `VP⁻¹`, and the backend depth convention `z ∈ [0,1]`
(Vulkan) or `[-1,1]` (GL):

```text
ndc  = (2*s.x/W - 1, 1 - 2*s.y/H)
near = VP⁻¹ * (ndc, z_near)  (perspective divide)
far  = VP⁻¹ * (ndc, z_far)
ray  = normalize(far - near), origin = near
```

The reference renderer uses GL convention (`[-1,1]`); the API is explicit so
the Vulkan backend cannot silently invert depth.

### 4.2 Layer tests

For every visible, interactive node:

1. Compute world matrix `M` with the current camera (billboards depend on the
   camera position, not a cached orientation).
2. Transform the ray into local space: `ray_local = M⁻¹ * ray` (normalize).
3. **2D surface / shell widget:** intersect the plane `z=0`; reject if the ray
   points away from the front face (dot(ray.dir, world_normal) ≥ 0); compute
   local `(x,y)`; reject if outside `±size/2` plus touch inflation.
4. **3D layer:** ray-OBB slab test against the layer's half extents; the hit
   point is the box surface.
5. Record world hit, local point, UV, normal, ray distance, node `z_priority`,
   and whether the hit exists only because of inflation.
6. Sort by ray distance; equal distances tie-break on node id for determinism.

### 4.3 Touch target inflation

Screen-space target sizing is more meaningful than world sizes because the
camera distance and FOV change. For a surface hit at distance `d`:

```text
wpp      = 2*d*tan(fov_y/2) / viewport_height      # metres per pixel
projected_min_px = 2*min(half_w, half_h) / wpp
pad_px   = max(touch_radius_px, (min_target_px - projected_min_px)/2)
pad_m    = pad_px * wpp
```

`touch_radius_px` defaults to 8, `min_target_px` to 44. The surface extents are
inflated by `pad_m` **only for picking**, not for rendering; UV is clamped and
`inflated=true` is reported. 3D layers are inflated by the same world pad where
their bounds permit; shell widgets get the same treatment. The hit is discarded
if the ray misses by more than the pad.

Why not enlarge rendered targets? It would change the visual layout and cause
overlaps. Why not require 44 px content? Existing apps are not resizable that
way; padding preserves their layout while keeping touch usable.

### 4.4 Depth ambiguity

Overlapping windows on nearly the same plane are common in a 3D desktop. A ray
can hit several surfaces at different depths. Tridim does **not** simply pick
the nearest; that makes a focused window unreachable when another window is
slightly closer and causes “ghost taps”.

Algorithm (`PickPolicy` + compositor policy):

1. Collect all hits, sorted near→far.
2. **Topmost UI wins:** higher `z_priority` dominates distance (shell panel,
   notifications, overlay layers). Never let a window occlude a system panel.
3. Among equal priority:
   - mouse/pen: nearest hit;
   - touch: if the top two hits are within **90 mm** (the ambiguity distance),
     and the currently focused layer is among the hits with equal priority and
     within **250 mm** of the top hit, keep the focused layer. This preserves
     the user's spatial context while still allowing a clearly closer window to
     win.
   - otherwise: nearest hit.
4. **Cycle:** for WM-owned targets, the compositor offers the ordered hit list
   to repeated taps at the same screen point within 300 ms. The cycle index
   advances modulo the number of overlapping layers; the selected window gets
   focus, the gizmo appears, and a brief toast names it. Touch users can reach a
   fully occluded window without moving the camera. API clients see the
   topmost/first hit unless the user cycles to them; this is a WM interaction,
   not a property of client content.
5. **Ambiguity feedback:** when the ambiguity policy changed the geometric
   choice, the HUD shows a small “stack” badge and the tap cycle is primed. A
   future long-press “pick menu” will show thumbnails (M2).

Constants are configurable (`ambiguity-distance-mm`,
`focus-preserving-distance-mm`) but should not be tuned per application;
per-window `z_priority` and layout are the right tools.

### 4.5 Alpha, meshes and precision

v1 picks the oriented bounding box for 3D layers and the full rectangle for 2D
surfaces. This can over-report transparent areas. Mitigations:

- clients should set `world_size`/`bounds_hint` tightly;
- 2D windows can define a per-surface pick mask (TD-022, M2);
- for 3D content, a future client-provided pick mesh or depth-buffer readback is
  planned; it must not stall the compositor;
- touch inflation is applied after the geometric test, so a transparent corner
  can still be hit; this is a known trade-off favoring reachability.

### 4.6 Billboards and oblique planes

Billboard transforms are recomputed from the camera position at pick time, so
picking, rendering and touch coordinates agree in the same frame. For a plane
with arbitrary rotation, mapping is exact via inverse world transform and
ray-plane intersection; no affine screen-space approximation is used. This is
what keeps touch accurate on a window turned 60° away.

Two precision details:

- **UV stability:** UV is computed from the local hit, not from the screen
  bounding box. Perspective-correct interpolation is used in the reference
  rasteriser for visuals; input always uses the analytic ray.
- **Pixel snapping:** for 2D clients, the compositor sends logical surface
  coordinates rounded to the client's pixel grid (physical/logical scale) after
  mapping. Rounding happens at the last step, so motion remains smooth and
  text selection does not jitter. For 3D clients, floats are passed unrounded;
  the client decides.

## 5. Direct manipulation

### 5.1 Move (touch or title-bar drag)

At drag start, record the hit point and a camera-facing plane through the
window's pivot. Each move casts a ray, intersects that fixed plane, and applies
the world delta to the window translation. This “grab” plane keeps the window
under the finger even as the camera moves slightly due to inertia. Snap targets:

- window edges/centres within 55 mm;
- 0.1 m grid when no window target wins;
- optional arc/stack slot alignment (M2).

Alignment guides are emitted for snapped axes and drawn as 1 px screen-space
lines. Window-to-window alignment wins over the grid. Snapping is independent
per axis; z snapping is off by default.

### 5.2 Rotate and scale

- Title-bar two-finger twist rotates around the surface normal; a gizmo rotate
  ring rotates around a world/object axis.
- Pinch scales uniformly; gizmo scale handles scale one axis or all.
- Scale is clamped to `[0.02, 40]` per axis in the reference runtime to prevent
  degenerate matrices. A future elastic limit shows a resistance cue.
- Rotation is stored as a normalized quaternion; the gizmo uses the window's
  world orientation so rings are local by default (config `gizmo-space=world`).
- Inertia: camera has inertial decay; window throw/stack reorder is designed for
  M2. Window inertia will be a velocity on the grab plane with a 90 ms release
  window (same damping model as the camera), never on z rotation (too
  disorienting).

### 5.3 Gizmo

A tap on a title bar (or a long-press action) opens a Blender-style gizmo at the
window's anchor. Handles are drawn in 3D but sized for a constant 110 px screen
arm (clamped 0.08–4 m), so they stay usable at depth. Hit testing is screen-space
with a 44 px touch slop / 9 px mouse slop. Modes: translate (X/Y/Z arrows),
rotate (rings), scale (cubes + uniform). `G`/`R`/`S` and mode toggles are
keyboard equivalents. All gizmo drags use the same ray algebra and undo stack as
touch.

### 5.4 Snapping, stacking and undo

- Stacking order is not implicit in depth; explicit `z_priority` wins, and the
  stack layout uses a focused-first order. Drag-to-stack (screen-space overlap
  + hold) is M2; the layout primitive already supports it.
- Undo is per completed manipulation. Redo and named gesture transactions are
  M3. A cancelled gesture does not consume undo.
- Guides are transient render state, not scene nodes; they never affect picking.

## 6. Touch + 2D applications

- A 2D app’s content is an ordinary Wayland surface. Touch is delivered through
  `wl_touch` with the contact id, surface-local coordinates and timestamp.
  Coordinates are obtained analytically (ray-plane) and converted to logical
  pixels with the surface scale. No synthetic mouse events are used unless the
  app or a compatibility rule requests it.
- **Billboard tilt:** the mapping is exact; the visible quad and the input plane
  are the same plane. The client receives logical coordinates that may fall
  outside [0,1] near the edge; it should clamp/ignore. The compositor sends
  `touch.cancel` on any sequence ownership change or surface destruction.
- **Touch target inflation** is applied at the compositor’s target resolution,
  not inside the client; the app still receives coordinates outside its surface
  when the inflated target was hit (with a normal UV). This means a tap just
  outside a small window can activate it; the client can reject it. A future
  “strict edges” app hint can disable inflation for that surface.
- **Gestures inside apps** are not synthesized. Apps receive raw touches; games
  and toolkits handle pinch directly. WM gestures start outside client content
  or via edge/system gestures. This is the compatibility-first policy.
- **Stylus:** pressure and tilt are forwarded to tablet-aware clients; palm
  touches are dropped while the pen is in proximity.
- **IME popups:** candidate windows are compositor-owned 2D/billboard surfaces
  anchored to the caret; they do not become app content (see §8).

## 7. Touch + DE suite

| Surface | Touch behavior | Target size |
| --- | --- | --- |
| Panel (arc segments) | Tap item; horizontal swipe scrolls; long press opens item menu; edge drag can reveal | 44–48 px |
| Launcher | Tap icon, swipe pages, long-press app actions, drag to workspace (M2) | 48 px, spatial grid |
| Notification | Tap opens, swipe right dismisses, swipe down expands, long-press actions | 44 px / 0.2 m height |
| Workspace switcher | Tap workspace, swipe between workspaces, drag window preview (M2) | 44 px |
| OSD (volume/brightness) | drag slider; taps ignore | 44 px |
| Lock screen | keypad/PIN, large targets, no gesture passthrough | 48 px |

The DE is a normal client. Its panel is placed by the shell in camera space but
rendered/picked by the compositor’s scene; this keeps one rasterisation and one
input path. The panel is **not** an overlay that ignores depth: it is placed
1.1–1.6 m in front of the eye so windows can occlude it only if the user
explicitly places them there; a config flag pins it above everything.

Edge gestures are always available to the shell for launcher/notifications/back
even when an app is focused, because edge strips are WM-owned at contact-down.
A fullscreen app can opt out of edge gestures with a capability/policy (M2).

## 8. IME and text input in 3D

- When a client sets `input.text_input` and is focused, the compositor brokers
  `zwp_text_input_v3` (client↔compositor) and `zwp_input_method_v2` (compositor↔
  IME) exactly as a 2D compositor does.
- The client’s caret rectangle (in layer UV) is mapped to a world plane using
  the exact same inverse transform as picking. The candidate popup is placed as
  a billboard anchored at the caret, offset downward/right in screen space and
  clamped to the visible output. It is always at a smaller ray distance than the
  caret plane (closer to the camera), so it cannot be occluded by the window it
  edits.
- If the window is billboarded, the popup is also billboarded. If the window is
  oblique, the popup remains screen-aligned (readability beats geometric
  consistency); its anchor follows the caret.
- Pre-edit text is rendered by the app if it supports it; the compositor only
  draws the candidate UI and the caret. Fallback: a thin caret overlay for
  clients that do not render pre-edit.
- Touch: tapping a text field focuses IME; candidate list is touch-first with
  44 px items; swipe/scroll supported. A hardware keyboard/IME switch is shown
  in the panel. IME state is per focused surface and never shared across
  clients.
- **3D clients** receive `text_input` events with preedit/commit/caret_uv; they
  render pre-edit themselves. A 3D layer without text input capability never
  receives IME events.

(TD-003; the event types exist, the protocol bridge is M2.)

## 9. Accessibility and error tolerance

- **Minimum targets:** 44 CSS px default, 24 px absolute floor enforced by
  config validation. “Large target mode” increases to 56 px and adds labels.
- **Palm rejection:** contact size, typing-edge exclusion, pen proximity,
  libinput palm detection; rejected contacts never generate app or WM events.
- **Accidental gesture suppression:** slop thresholds, long-press cancellation
  on movement, no 3+ finger continuous actions, edge capture only, and a “cancel
  current gesture” key/button (Esc or the HUD stop icon). A cancelled gesture
  rolls back to its start transform.
- **Undo:** completed manipulation entries; two-finger tap; visible undo HUD.
  Undo restores transform, opacity? (opacity rules are config, not gestures).
- **Screen reader model:** `accessibility_tree()` flattens the 3D scene to an
  ordered list with role, label, focused and a **screen rectangle** plus camera
  depth. Frontmost-first, focused first. The AT-SPI bridge (TD-011) exposes
  windows, panel items and notifications. For 3D layers, the client supplies a
  name (`LayerDeclaration.name`) and can publish child elements through an
  a11y extension (M3). Spatial descriptions announce “front-left, 1.4 m, tilted
  18°” rather than raw matrices.
- **Color/motion:** theme config, reduced-motion setting disables camera
  animation and inertia (M2), high-contrast focus ring.
- **Touch disambiguation:** cycle, focus preservation, HUD stack badge, and a
  future long-press picker. No double-tap timing below 250 ms.

## 10. SpaceMouse and VR controller mapping (manual-test scope)

SpaceMouse (6DoF):

| Axis | Camera action | Config |
| --- | --- | --- |
| X/Y translation | pan in view plane | sensitivity, invert |
| Z translation | dolly | exponential, clamp |
| Rx/Ry rotation | orbit yaw/pitch | sensitivity, pitch clamp |
| Rz rotation | roll | limit ±180° |
| Button 1 | reset/overview | binding |
| Button 2 | toggle navigate/manipulate | binding |

Deadzone 3%, exponential response, 120 Hz poll; no inertia from device noise.
VR controllers (future): trigger = primary action at ray hit; grip = grab/translate;
stick = dolly/teleport (config); both controllers = scale/rotate selected;
ray pointer uses the same picking code but originates at the controller pose.
These are explicitly out of M0/M1 and tracked by TD-020; they must not be
presented as working in the reference build.

## 11. Implementation status

| Item | Status |
| --- | --- |
| Unified events + sequence ownership | implemented + tests |
| Gesture table 1–24, 29–31 | implemented in core / mapped via config |
| Edge map refinement | implemented in core; edge action routing partially wired |
| Picking, inflation, ambiguity/cycle | implemented + tests |
| Direct move/rotate/scale/undo/snap | implemented (inertia/stack M2) |
| API gesture observer (3D) | implemented for app-owned streams; Tap/Pan/Pinch/Rotate; tests |
| Touch passthrough to 2D | real wl_touch forwarding tested with a real xdg client; input-region/text-input pending |
| IME candidate placement | designed; TD-003 |
| DE touch interactions | models/hit tests; shell process TD-012 |
| SpaceMouse/VR | designed; manual scope TD-020 |
| Real client seat input | xdg client test covers pointer enter/button, key and touch |
| AT-SPI | flattened tree implemented; bridge TD-011 |
