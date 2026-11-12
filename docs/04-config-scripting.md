# 04 — Configuration and Rhai scripting

Tridim configuration is a KDL document. It is intentionally strict: unknown
top-level sections/settings and invalid ranges are errors with 1-based
line/column diagnostics, and a rejected reload leaves the running configuration
untouched. The parser and hot reload are in `crates/tridim-config`; the runtime
integration is in `tridim-compositor` and the CLI watcher.

## 1. Loading, precedence and hot reload

Search order:

1. `--config FILE` (highest; also used by tests);
2. `$XDG_CONFIG_HOME/tridim/tridim.kdl` (or `~/.config/...`);
3. `/etc/tridim/tridim.kdl`;
4. built-in defaults (`Config::default()`), which include the built-in layouts
   and gesture map.

`tridim init` writes the packaged example to the user path (with scripts and
shaders). `tridim check-config` parses/validates and prints a one-line summary.

Reload semantics:

- The file watcher polls mtime every 500 ms (a future inotify backend is M2).
- A byte-identical file is `Unchanged` (no generation bump).
- A valid new file is parsed, validated, diffed and applied atomically; the
  generation increments. The compositor applies camera/input/layout changes and
  reflows non-pinned windows.
- A parse/validation error emits all diagnostics and **keeps the old config**.
- The diff lists changed sections and added/removed layouts. Runtime-only
  failures (e.g., an unknown startup layout) are also rejected.
- Scripts are re-read only on an explicit reload/config generation change, not
  on every input event.

Example failure:

```text
error: configuration rejected with 1 diagnostic(s)
  error:4:5: unknown camera setting `inertai` (help: check spelling; known keys are …)
```

## 2. Schema

Top-level sections: `general`, `camera`, `input`, `keyboard`, `layout`,
`rule`, `gesture`, `script`, `shader`, `de`. Unknown sections are errors.
KDL booleans are `#true` / `#false`; strings are quoted; vectors are positional
numbers.

### general

| Key | Type | Default | Meaning |
| --- | --- | --- | --- |
| `workspace-count` | int 1..64 | 4 | number of workspaces |
| `startup-layout` | string | `"arc-wall"` | must name a declared layout |
| `animations` | bool | `#true` | camera/OSD animations |
| `animation-duration-ms` | int | 260 | default fly/focus animation |
| `default-window-height` | float | 1.0 | world height of a 2D window |
| `theme` | string | `"tridim-dark"` | shell theme id |

### camera

| Key | Type | Default | Meaning |
| --- | --- | --- | --- |
| `fov-deg` | 15..120 | 50 | vertical FOV |
| `distance` | float | 3.4 | initial orbit distance |
| `pitch-deg` | -89..89 | 16 | initial pitch |
| `min-distance` / `max-distance` | float | 0.35 / 30 | dolly clamps |
| `inertia` | bool | `#true` | camera glide after drag |
| `damping` | float ≥0 | 9 | exponential decay rate |
| `overview-margin` | ≥1 | 1.25 | framing padding |
| `fly-duration-ms` | int | 320 | focus/overview flight |
| `twist` | `"roll"`, `"orbit"`, `"disabled"` | `"roll"` | two-finger twist mapping |

### input.touch / input.mouse

`touch`: `edge-width-px`, `tap-timeout-ms`, `double-tap-ms`, `long-press-ms`,
`slop-px`, `multi-slop-px`, `min-target-px` (≥24), `palm-rejection-mm`,
`reserve-multitouch`.
`mouse`: `orbit-sensitivity`, `wheel-zoom`, `natural-scroll`.

### keyboard

Bindings are strings; the compositor parses `Mod+Key` (Super, Ctrl, Alt,
Shift). Keys: `navigate-mod`, `toggle-mode`, `overview`, `focus-next`,
`focus-prev`, `close`, `launcher`. Unknown key names are rejected by the
runtime binding parser (M1) and reported; the config parser only type-checks.

### layout

```kdl
layout "name" {
    type "arc-wall" | "ring" | "grid" | "stack" | "focus-context" | "free"
    // type-specific keys below
}
```

- `arc-wall`: `centre x y z`, `radius`, `start-deg`, `end-deg`, `elevation`,
  `height`, `gap`, `tilt-deg`, `facing inward|outward`.
- `ring`: `centre`, `radius`, `elevation`, `height`, `gap`, `phase-deg`,
  `facing`.
- `grid`: `columns`, `spacing`, `height`, `origin`.
- `stack`: `origin`, `height`, `offset-x`, `offset-y`, `offset-z`, `yaw-deg`.
- `focus-context`: `origin`, `height`, `spread`, `depth`, `scale-falloff`.
- `free`: no keys.

Angle 0 for arc/ring is **in front of the default camera** (world −Z), not +Z;
this is what makes a new arc wall visible instead of behind the camera. The
window at angle 0 faces the viewer. Built-in defaults use radius 3/elevation
1.55.

### rule

```kdl
rule "name" {
    match app-id="org.mozilla.*" title="*" role="toplevel"
    layout "arc"              // stored; script/registry wiring M3
    billboard "cylindrical"
    anchor 0.0 0.5
    position 0 1.35 -0.8
    height 1.2
    opacity 0.96
    z-priority 5
    workspace 0
    pinned #true
    script "predicate"        // optional Rhai predicate; see §4
}
```

Globs support exact, `prefix*`, `*suffix`, and `*`. The first matching rule
applies. `position` + `pinned` pins a window; otherwise layouts reposition it.
`layout` is reserved for per-window layout groups (M3). Script predicates are
evaluated by the runtime when `script` is present (M3; the host API is ready).

### gesture

```kdl
gesture 3 tap area="any" action="overview"
gesture 2 swipe area="background" action="workspace-next"
gesture 1 edge-swipe area="any" action="launcher" edge="bottom"
```

Fields: positional finger count 1..5, kind (`tap`, `double-tap`, `long-press`,
`swipe`, `edge-swipe`), `area` (`background`, `window`, `shell`, `any`),
`action`, `enabled`. Actions: clear-selection, open-gizmo, focus-window,
focus-next, focus-prev, overview, toggle-mode, workspace-next, workspace-prev,
launcher, notifications, back, undo, reset-camera, context-menu, shell-activate.
If no gestures are declared, the built-in defaults apply; declaring any replaces
the set, so include everything you need. Duplicate binding triples override.

### de

`panel { mode arc|flat; radius; width; height; distance; touch-target-px }`;
`notifications { billboard; distance; max-visible; timeout-ms }`;
`launcher { columns; distance; icon-size; touch-target-px }`;
`wallpaper { kind "skybox"|"2d"; path; }`; `lock-on-suspend #true`.

### script / shader

```kdl
script "name" path="scripts/file.rhai" function="matches" max-operations=50000
shader "name" path="shaders/sky.wgsl" stage="fragment"
```

Script paths are resolved relative to the config file; a future version adds a
`base-dir`/bundle manifest. Shader paths are allow-listed and validated by naga
in the GPU backend (M2); the CPU renderer ignores them.

## 3. Example 1 — custom arc window wall

KDL selects the layout and tunes it:

```kdl
layout "presentation-wall" {
    type "arc-wall"
    centre 0 0 0
    radius 4.6
    start-deg -48
    end-deg 48
    elevation 1.45
    height 1.05
    gap 0.06
    tilt-deg 4
    facing "inward"
}

general {
    workspace-count 3
    startup-layout "presentation-wall"
    animations #true
    animation-duration-ms 380
    default-window-height 1.0
    theme "tridim-dark"
}
```

The custom Rhai version (M3 wiring; the host API is implemented and tested) lets
you use any curve, not just a circular arc:

```rhai
// contrib/scripts/arc-wall.rhai
fn layout(items) {
    let out = [];
    let n = items.len();
    let radius = 4.6;
    let span = 96.0 * 3.141592653589793 / 180.0;
    for i in 0..n {
        let item = items[i];
        let t = if n <= 1 { 0.5 } else { i / (n - 1) };
        let angle = -span * 0.5 + span * t;
        // A subtle vertical sag makes a wall of windows feel physical.
        let sag = (1.0 - angle.cos()) * 0.35;
        out.push(#{
            id: item["id"],
            x: angle.sin() * radius,
            y: 1.45 - sag,
            z: -angle.cos() * radius,
            yaw: -angle,
            pitch: 0.0,
            scale: 1.0
        });
    }
    out
}
```

The runtime integrator calls the `layout` hook only if the config declares a
script-backed layout; the returned IDs must cover every item exactly once, all
numbers must be finite, and scale must be non-zero. Violations are diagnosed with
the entry index and do not mutate the scene.

## 4. Example 2 — custom camera inertia

KDL sets the physical response:

```kdl
camera {
    fov-deg 52
    distance 3.6
    pitch-deg 12
    min-distance 0.4
    max-distance 34
    inertia #true
    damping 7.5
    overview-margin 1.3
    fly-duration-ms 420
    twist "orbit"
}
```

A Rhai easing hook can shape fly-to/focus:

```rhai
// contrib/scripts/camera-inertia.rhai
fn curve(t) {
    if t >= 1.0 { return 1.0; }
    // Critically damped, no overshoot; 1 - (1-t)^3.
    1.0 - (1.0 - t) * (1.0 - t) * (1.0 - t)
}
```

Reference it with:

```kdl
script "camera-curve" path="scripts/camera-inertia.rhai" function="curve" max-operations=20000
camera {
    // ... physical values ...
    // fly-curve "camera-curve"   // reserved; rejected until M3/TD-013
}
```

The host implements and tests `curve(t)`; the `fly-curve` runtime binding is
tracked in TD-013. Until then use `twist`/`damping`/`fly-duration-ms`, which are
fully wired. This is called out because a config key that silently does nothing
would be worse than a missing feature; the parser rejects `fly-curve` until it
is wired.

## 5. Example 3 — video window always billboard, front-left

```kdl
rule "video-pinned" {
    match app-id="mpv" title="*"
    billboard "cylindrical"
    anchor 0.0 0.0
    position -1.4 1.35 -0.8
    height 1.25
    opacity 0.97
    z-priority 5
    pinned #true
}

rule "vlc-pinned" {
    match app-id="org.videolan.VLC"
    billboard "cylindrical"
    anchor 0.0 0.0
    position -1.4 1.35 -0.8
    height 1.25
    pinned #true
}
```

`anchor 0 0` pins the top-left corner at the position, so the window grows
right/down as the client resizes. The rule is pinned, so `reflow()` leaves it
alone; it still participates in picking/focus and moves when the camera orbits
because it is billboarded.

A script predicate can express media detection:

```rhai
// referenced by `script "video-pin"` in a rule
fn matches(app_id, title, role) {
    app_id == "mpv" ||
    app_id == "org.videolan.VLC" ||
    title.contains("Video") ||
    title.contains("YouTube")
}
```

The host is implemented/tested; runtime evaluation is TD-013. The static
glob rule above works today.

## 6. Example 4 — custom touch gesture map

```kdl
// Replace the whole default map; include everything you rely on.
gesture 1 tap        area="background" action="clear-selection"
gesture 1 double-tap area="background" action="reset-camera"
gesture 1 tap        area="window"     action="open-gizmo"
gesture 1 double-tap area="window"     action="focus-window"
gesture 1 long-press area="any"        action="context-menu"
gesture 2 tap        area="any"        action="undo"
gesture 3 tap        area="any"        action="overview"
gesture 4 tap        area="any"        action="toggle-mode"
gesture 3 swipe      area="background" action="workspace-next"
gesture 3 swipe      area="background" action="focus-next"   // vertical refinement; see note
gesture 4 swipe      area="background" action="workspace-next"
gesture 1 edge-swipe area="any"        action="notifications"
gesture 1 tap        area="shell"      action="shell-activate"
```

Conflict note: the parser stores bindings in order; the first matching
(kind, fingers, area) wins, so a later duplicate is ignored by
`GestureMap::action_for` (the config API's `bind()` replaces exact triples,
but the parser appends; duplicate triples are a validation warning in M1).
The runtime refines `workspace-next` by horizontal direction and `edge-swipe`
by edge unless an explicit edge binding exists. See
[the touch spec](03-input-touch.md#3-complete-gesture-table).

A Rhai mapper can compute an action from geometry (M3 runtime binding, host API
ready):

```rhai
// fn map_gesture(kind, fingers, area, dx, dy) -> String or ()
fn map_gesture(kind, fingers, area, dx, dy) {
    if kind == "swipe" && fingers == 3 && dx.abs() > dy.abs() {
        if dx < 0.0 { return "workspace-prev"; } else { return "workspace-next"; }
    }
    ()
}
```

## 7. Rhai host API and sandbox

The `ScriptHost` compiles one AST per named script and calls:

| Hook | Signature | Consumer |
| --- | --- | --- |
| `matches` | `(app_id, title, role) -> bool` | window rules (TD-013) |
| `curve` | `(t: f64) -> f64` | camera/animation easing (TD-013) |
| `map_gesture` | `(kind, fingers, area, dx, dy) -> String or ()` | gesture mapping (TD-013) |
| `layout` | `(items: Array<Map>) -> Array<Map>` | custom layouts (TD-013) |

`items` maps contain `id` (int), `aspect` (float), `height` (float). Output maps
must contain `id`, `x`, `y`, `z`; `yaw`, `pitch`, `scale` are optional
(defaults 0/0/1). All coordinates are metres; yaw/pitch are radians. IDs must
match the input set exactly once. Errors include the script path, function,
line/column, and entry index.

Limits: 512 KiB source, 100k operations default (config override), call depth 24,
expression depth 48, string 64 KiB, array/map 16k entries, no modules, no
filesystem/network APIs. A runaway script is cancelled and the previous hook
value is retained. Scripts are trusted configuration in M0; `--isolate-scripts`
(worker process + seccomp) is M3.

## 8. Shaders and wallpaper

The example `contrib/shaders/sky.wgsl` is a fragment shader consuming a uniform
`SkyParams`. Production WGSL is validated with naga and compiled by the renderer
(M2/TD-013); the CPU reference renderer always uses the deterministic gradient
in `render.rs`, so pixel tests do not depend on a GPU compiler. A shader can
only access explicitly bound uniforms/textures; no storage buffer writes, no
sampling of other windows, no device pointers. A shader failure falls back to
the built-in sky and shows an OSD error without taking down the session.

## 9. Config schema versioning and migration

This document describes schema 1.0. A future schema version is added to the
top-level `meta { schema 2 }` section; the loader migrates old keys with a
warning, and refuses unknown future schemas. The reload path always validates
the new schema before swapping. Migration tests live in
`crates/tridim-config/src/config.rs`.

## 10. Status

| Feature | Status |
| --- | --- |
| KDL parser/validation/diagnostics | complete |
| Atomic hot reload + CLI watcher | complete |
| Layouts/camera/input/de schema | complete |
| Rules (glob, pose, pinned) | complete |
| Rules (script predicate) | host complete, runtime TD-013 |
| Gesture map (KDL) | complete; duplicate/refinement edge cases M1 |
| Rhai layout/curve/map/matches | host complete + tests, runtime TD-013 |
| Shader pipeline | example + design; TD-013/M2 |
| Schema migration | designed (M3) |
