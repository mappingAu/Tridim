# 06 — Tridim desktop-environment suite

The DE suite is not a set of compositor-internal widgets. It is a normal client
(`tridim-shell`) plus small services, so a shell crash cannot take down session
input or other windows. Every shell surface is a 3D layer/surface in the same
scene and therefore inherits Tridim's picking, touch targets, gestures, focus,
scaling, HDR and accessibility paths.

## 1. Components and process boundaries

| Component | Process | Rendering | Interface to compositor |
| --- | --- | --- | --- |
| Panel | `tridim-shell` | arc of 3D quads, head-locked 1.1–1.5 m in front | Wayland layer-shell or layer API; shell effects |
| Launcher | `tridim-shell` | spatial grid/plane in front of user | layer API; privileged shell capability |
| Notification UI | `tridim-shell` | billboard stack, nearer than content | notification daemon + layer API |
| Notification daemon | `tridim-notify` | none | D-Bus `org.freedesktop.Notifications`, writes shell state |
| OSD | `tridim-shell` | small billboard, bottom-center | compositor events |
| Lock screen | `tridim-lock` | ext-session-lock surface, 2D/3D hybrid | ext-session-lock-v1; no other content rendered |
| Wallpaper/skybox | compositor or `tridim-shell` | 2D texture or cubemap background | output background protocol/config |
| Settings | `tridim-settings` (GTK4/libadwaita) | ordinary 2D window, optionally billboarded | normal 2D client + config reload |
| Portal frontend | `xdg-desktop-portal-tridim` | dialogs as shell layers | D-Bus + private broker |

Why separate: a toolkit crash in the panel must not kill input; shell updates
must not require rebuilding the compositor; sandboxing and portals are normal
process boundaries. The cost is IPC latency (≤1 frame for shell reactions) and a
protocol to keep panel placement in sync with the camera. The compositor owns
placement for head-locked shell surfaces; the shell owns their content and
interaction semantics.

## 2. 3D presentation

### Panel

- Five arc segments spanning ~66°, radius 2.6 m, 0.16 m high, dropped 0.42 m
  below eye level. Segments face the eye (off-centre billboard), not just the
  camera forward; otherwise side segments look skewed.
- Contents: workspaces, clock/calendar, status (network, audio, battery),
  launcher button, notification indicator. Segment hit-testing is exact
  ray-plane; items inside a segment are sub-rects with 44 px targets.
- The panel is head-locked in camera space but written into world space. It can
  be occluded by a window placed between the eye and panel; this is intentional
  spatial behavior. A config option pins it above everything for users who want
  a traditional always-on-top bar.
- Touch: tap activates; horizontal swipe scrolls segments; long press opens a
  menu; dragging from the bottom edge reveals the launcher. A large-target mode
  increases height/targets to 56 px.
- Accessibility: each item is exposed as a button with position and state; the
  panel itself is a `toolbar` grouping with a label.

### Launcher

- A spatial plane 1.15–1.8 m in front, slightly below eye level, 4–5 columns.
- Items are 0.22 m rounded cards with app icon, label, optional search field.
  Icons render at native texture resolution; labels are scaled to remain readable
  at the current camera distance (minimum 14 px equivalent).
- Touch: tap launches; long press shows actions; swipe pages; drag to a
  workspace preview (M2). A search field invokes the IME; candidate UI is placed
  below the field using the IME algorithm.
- Keyboard: typing filters; arrows navigate; Enter launches; Esc closes.
- It is a shell layer with overlay priority while open, but it does not block
  emergency compositor shortcuts.

### Notifications

- Right-side billboard stack, 1.55 m in front, 0.5 × 0.18 m cards, at most four
  visible; overflow collapses into a count.
- New notification animates in with a short ease-out (reduced-motion aware).
- Touch: tap opens app, swipe right dismisses, swipe down expands actions,
  long press shows the full history. Actions use 44 px targets.
- Critical notifications use a distinct border/icon and are never
  auto-dismissed; DND and per-app policies live in the daemon, not the
  compositor.
- The stack is placed closer to the eye than normal content but is not an
  overlay by default; it can be occluded if a window is closer. The
  notification indicator in the panel remains reachable.

### Wallpaper / environment

- `skybox` mode: cubemap or equirectangular HDR texture/namespace; rendered
  before all geometry, stereo-correct for future VR but not required.
- `2d` mode: a large billboard behind the scene, fixed to the world, or
  head-locked per config. It is not pickable.
- A shader path (WGSL) can animate the sky or draw a procedural gradient; the
  shader is validated and sandboxed (M2/M3). Wallpaper does not affect window
  color management; it is color-managed to the output.

### Lock screen

- A dedicated `tridim-lock` client acquires `ext-session-lock-v1`. While locked
  the compositor must not render any other surface to any output, must not
  expose notifications/clipboard content, and must filter layer API traffic.
- The lock surface is 2D (password/PIN, large targets, fingerprint prompt),
  optionally presented as a slightly curved plane at 0.8 m. A 3D scene
  background is allowed only if it contains no user content.
- Touch keypad: 48 px keys, haptics optional, no gesture passthrough. Failed
  attempts add delay; the lock client owns PAM interaction.
- On unlock, the lock client releases the lock; the compositor restores the
  prior scene and focus. On suspend, lock must be acknowledged before sleep.

## 3. Touch interaction summary

| Gesture | Panel | Launcher | Notification |
| --- | --- | --- | --- |
| Tap | activate item | launch/search | open/dismiss action |
| Long press | item menu | app actions | full actions/history |
| Horizontal drag | scroll segments | page | dismiss (right) |
| Vertical drag | reveal/hide | close (down) | expand (down) |
| Pinch | resize panel? (config, M2) | grid density (M2) | — |
| Edge swipe | bottom → launcher; top → notifications; left/right → back | — | — |
| Two/three/four finger | reserved for WM; not captured while a shell item is pressed | same | same |

All targets meet the 44 px minimum at the current camera distance. The shell
uses the same `hit_test_rect` math as the compositor's DE models; no independent
coordinate system. A gesture starting on a shell target does not orbit the
camera or move a window.

## 4. Interface boundary

Normal Wayland clients use xdg-shell. Shell surfaces use one of:

1. **layer-shell** for flat panels/notifications (with exclusive zones only if
   the user wants a reserved strip; Tridim's default is spatial placement), or
2. **`tridim-shell` private protocol** for 3D placement/animation, or
3. the public **3D layer API** for head-locked surfaces, with an internal
   capability that grants overlay placement.

The compositor exposes semantic shell events (launcher open/close, workspace
changed, notification count, lock state) over its shell channel; the shell does
not read compositor memory or DRM. The notifications daemon talks D-Bus and
forwards structured state; it never draws.

Settings app: a normal 2D window with a few pages (layout, camera, input,
gestures, rules, scripts, DE, accessibility). It writes KDL atomically and calls
`tridim reload`/the session bus; the compositor validates and applies or rejects
with diagnostics. It never edits running state directly.

## 5. Failure modes

- Shell crash: compositor removes shell layers, keeps windows alive, restarts
  the shell (systemd or supervisor) with the last scene placement; a short OSD
  explains. Panel input is unavailable until restart; emergency shortcuts
  (overview/reset/terminal) remain.
- Notification daemon crash: D-Bus activation restarts it; queued notifications
  are lost unless the daemon persists history (it should).
- Lock client crash while locked: compositor keeps the lock state and restarts
  the lock client; it must not fall back to the desktop. If the lock cannot be
  restored, power/suspend is blocked and a recovery prompt is shown.
- Settings write race: atomic temp+rename; the watcher debounces 100 ms.

## 6. Current status (M0)

Implemented in `crates/tridim-de`: arc panel segment placement with eye-facing
billboards, notification stack placement, spatial launcher grid, and screen-space
hit testing with minimum target inflation. The CPU renderer draws panel segments
for visual regression. Not implemented: a real `tridim-shell` process, panel
items/actions, live notifications, lock screen, settings app, portal frontend.
This is TD-012 and the M2 exit criterion.
