# 02 — Tridim 3D Layer API, version 1.0

Status: **normative for protocol 1.0**. The executable definition is
`crates/tridim-api`; this document explains semantics, security and lifecycle.
M0 implements the transport, handshake, lifecycle, scene content, touch/focus/
pointer routing and camera queries over a real Unix socket. GPU import and the
non-consuming gesture observer are tracked as TD-002/TD-014.

## 0. Design contract

A 3D client is an ordinary process that says:

> I have a rectangular (or bounded) 3D layer. Here is its content, pose, size,
> input policy and capabilities. You place it, transform it, route input into my
> local space and tell me about lifecycle/focus. You own the world; I own my
> content and my local interaction.

The API is **declarative for placement and content**, **command-oriented for
updates**, and **event-oriented for input**. Tridim never calls into client code
synchronously; every response/event is a message. That keeps a slow or dead
client from blocking the compositor.

## 1. Transport

- Unix domain socket, `SOCK_STREAM`.
- Path: `$XDG_RUNTIME_DIR/tridim-<uid>/layer-v1.sock` (session default;
  the headless test server uses a caller-provided path).
- Permissions `0600`; only the session user may connect. The server verifies
  `SO_PEERCRED` and records uid/gid/pid.
- Frame: `u32` big-endian payload length, then UTF-8 JSON of exactly that
  length. No trailing newline, no compression, no chunking.
- Max frame: **16 MiB** (including scene descriptions; pixel data must use
  DMA-BUF).
- File descriptors: `SCM_RIGHTS` ancillary data attached to the sendmsg that
  carries the frame header. Max **8** fds per frame. Descriptors are duplicated
  by the kernel; the sender may close them after `sendmsg`.
- A message with `fd_count` > 0 must carry exactly that many descriptors;
  mismatch is `dmabuf_rejected` (for frames) or `invalid_declaration`.
- Server → client event ordering is preserved per connection. Messages are
  JSON; unknown optional fields are ignored, unknown enum variants are protocol
  errors (see §12).
- The C/Rust/Python examples use the same framing; a C shim is ~80 lines.

JSON is not used for video pixels; it is used for control and small meshes.
DMA-BUF is the pixel path.

## 2. Versioning and handshake

### Version

`{ "major": 1, "minor": 0 }`. Rules:

- Same major, client minor ≤ server minor is accepted. The server advertises
  its protocol and may reduce minor to the client's for feature gating.
- A new minor may add optional fields, capabilities and messages. Messages
  guarded by a capability are only sent to clients that negotiated it.
- A new major may change semantics/types; it requires an explicit client
  upgrade. The socket name stays `layer-v1` for 1.x; v2 uses `layer-v2`.
- Deprecations are announced one minor before removal and documented in the
  changelog; no silent removal within a major.

### Handshake

1. Client connects and sends exactly one `hello` first.
2. Server validates version/capabilities/quota and replies `welcome`.
3. Any other first message receives `{"type":"error","error":{"code":"not_hello"}}`
   and the connection closes.
4. A second `hello` is an error.

The client must not use a capability absent from
`welcome.capabilities`. Requesting fewer permissions is encouraged.

```json
// client -> server
{
  "type": "hello",
  "client_name": "my-viz",
  "client_version": "1.2.0",
  "protocol": { "major": 1, "minor": 0 },
  "capabilities": ["scene_description", "touch", "gesture", "hover", "camera_pose"],
  "instance_key": "my-viz/main-window"
}
```

```json
// server -> client
{
  "type": "welcome",
  "server_name": "tridim",
  "server_version": "0.1.0",
  "protocol": { "major": 1, "minor": 0 },
  "capabilities": ["scene_description", "touch", "gesture", "hover", "camera_pose"],
  "session": "...",
  "peer_uid": 1000,
  "peer_gid": 1000,
  "peer_pid": 4242,
  "world": {
    "units": "metres",
    "axes": "y_up_right_handed",
    "screen_origin": "top-left",
    "uv_origin": "top-left"
  },
  "limits": {
    "max_layers": 128,
    "max_vertices_per_layer": 2000000,
    "max_texture_bytes": 268435456,
    "max_frame_bytes": 16777216,
    "max_event_rate_hz": 240,
    "max_camera_queries_per_second": 30
  }
}
```

`session` is a transparent string in the wire format; the Rust type is
`SessionId(String)`. `instance_key` is optional and is the session-restore
handle (TD-008).

### Capability table

| Capability | Meaning | Default policy |
| --- | --- | --- |
| `scene_description` | Tridim renders submitted meshes | granted |
| `dmabuf` | Client presents its own DMA-BUF frames | granted |
| `model_import` | Import glTF/GLB/OBJ from allow-listed assets | granted |
| `camera_pose` | Read camera pose for a focused layer | granted |
| `overlay` | Draw above shell UI | **deny** unless user/policy allows |
| `pointer_lock` | Relative/locked pointer | **deny** unless policy allows |
| `keyboard_input` | Keyboard events while focused | granted |
| `text_input` | IME/pre-edit/commit events while focused | granted |
| `hover` | Hover events (higher event rate) | granted |
| `touch` | Multi-touch point stream | granted |
| `gesture` | Recognized gesture events | granted |
| `drag_and_drop` | Accept DnD offers | granted |
| `clipboard` | Clipboard offers | granted |
| `fullscreen` | Request exclusive fullscreen | **deny** unless policy allows |

The server may grant a subset. It never grants a capability not requested.
`Overlay` and `Fullscreen` require an explicit user permission prompt in a
production session (M2); the headless flag `--allow-overlay` exists for tests.

## 3. Coordinates and units

| Space | Origin | Axes | Units |
| --- | --- | --- | --- |
| World | session origin | right-handed, +Y up, camera looks −Z | metres |
| Layer local | anchor/pivot after transform | +X right, +Y up, +Z toward viewer | metres |
| Screen | physical output top-left | +X right, +Y down | physical pixels |
| UV | layer content top-left | +U right, +V down | normalized [0,1] |

Every input event that has a position carries **both** screen and local
coordinates, plus world position, normal and ray distance. Clients should not
reconstruct the mapping themselves; use the provided values. This matters for
billboards and oblique planes.

## 4. Core types

### Identifiers

- `LayerId`: server-assigned `u64`, stable for the connection lifetime.
- `RequestId`: client-chosen `u64`; responses echo it. `0` is reserved.
- `SessionId`: opaque string.
- `sequence`: per-layer monotonic event counter (server-assigned).
- `revision`: per-layer content/declaration revision. Full updates may provide
  `expected_revision` for optimistic concurrency; mismatch is `revision_conflict`.

### Layer declaration

```json
{
  "name": "orbit-view",
  "content": { "type": "scene", "nodes": [], "camera": null, "environment": null, "assets": [] },
  "transform": {
    "position": [0.0, 1.35, -0.2],
    "rotation": [0.0, 0.0, 0.0, 1.0],
    "scale": [1.0, 1.0, 1.0],
    "anchor": [0.5, 0.5],
    "billboard": "cylindrical",
    "scale_with_camera": false
  },
  "input": {
    "pointer": true, "touch": true, "hover": true, "gesture": true,
    "keyboard": false, "text_input": false,
    "drag_and_drop": false, "pointer_lock": false
  },
  "flags": {
    "overlay": false, "fullscreen": false,
    "pointer_lock": false, "wants_keyboard": false
  },
  "world_size": [0.8, 0.8, 0.8],
  "bounds_hint": [0.4, 0.4, 0.4],
  "z_priority": 0,
  "opacity": 1.0,
  "visible": true,
  "interactive": true
}
```

Fields:

| Field | Meaning | Constraints |
| --- | --- | --- |
| `name` | diagnostic/accessibility label | 1..200 chars |
| `content` | scene, dmabuf or model (below) | required |
| `transform.position` | pivot in world metres | finite |
| `transform.rotation` | normalized quaternion `[x,y,z,w]` | finite, non-zero |
| `transform.scale` | local scale | non-zero, finite |
| `transform.anchor` | normalized pivot, top-left `(0,0)`, centre `(0.5,0.5)` | [0,1]² |
| `transform.billboard` | `none`, `face_camera`, `cylindrical` | — |
| `transform.scale_with_camera` | preserve screen size with depth | opt-in; breaks world memory |
| `input` | event classes delivered | policy/capability checked |
| `flags` | overlay/fullscreen/pointer lock/keyboard request | capability checked |
| `world_size` | desired world extent for layout/touch bounds | positive if set |
| `bounds_hint` | content bounding box if geometry is expensive | positive |
| `z_priority` | shell/UI priority; higher wins depth ties | i32; overlay gets ≥10000 |
| `opacity` | whole-layer alpha | 0..1 |
| `visible` | render and pick visibility | — |
| `interactive` | raycast/hover/touch participation | — |

`anchor` positions the pivot, not the geometric centre. A layer with
`anchor: [0,0]` and position `p` has its top-left corner at `p` (after rotation
and scale). This matches 2D window placement and lets a client pin a toolbar to
a corner without recomputing content bounds.

`billboard: cylindrical` rotates around world Y to face the camera and keeps
local +Y upright; `face_camera` uses the full camera direction. Billboard
orientation is recomputed every frame; `scale_with_camera` multiplies world
scale by `distance / reference_distance`, clamped. Use it only for HUD-like
layers where a constant screen size matters.

### Content modes

| Mode | Who renders | Wire payload | Use when | Tradeoff |
| --- | --- | --- | --- | --- |
| `scene` | Tridim | `SceneDescription` | 3D UI, visualisation, small models, hybrid apps | CPU→GPU scene upload; no custom shaders/state; JSON size; limited feature set |
| `dmabuf` | Client | `DmabufFrame` + fds | video, games, existing GL/Vulkan apps, pixel-heavy content | client owns sync/format; requires matching modifiers; no Tridim picking inside pixels |
| `model` | Tridim | `ModelSource` URI | static/product/asset layers | file access policy; importer limitations; no animation controls in v1 |

There is intentionally no portable "GPU command buffer" mode. Cross-process
Vulkan/GL command buffers are not portable across drivers and sandbox
boundaries; clients that want their own pipeline render to DMA-BUF. Clients that
want Tridim to render submit a portable display list (`scene`).

#### `scene` content

```json
{
  "type": "scene",
  "nodes": [
    {
      "name": "cube",
      "transform": { "translation": [0,0,0], "rotation": [0,0,0,1], "scale": [1,1,1] },
      "content": {
        "type": "mesh",
        "geometry": { "type": "box", "half_extents": [0.25,0.25,0.25] },
        "material": {
          "type": "pbr",
          "base_color": { "r": 0.2, "g": 0.7, "b": 1.0, "a": 1.0 },
          "metallic": 0.0,
          "roughness": 0.45,
          "emissive": { "r": 0, "g": 0, "b": 0, "a": 1 },
          "double_sided": false,
          "base_color_texture": null
        }
      },
      "children": [],
      "visible": true
    }
  ],
  "camera": null,
  "environment": null,
  "assets": []
}
```

Geometry: `box` (`half_extents`), `plane` (`width`, `height`), `sphere`
(`radius`, `segments`), `mesh` (`positions`, `indices`, optional `normals`,
`uvs`). Materials: `unlit` (`color`) or `pbr` (base color, metallic, roughness,
emissive, double-sided, optional texture ref). `SceneContent::surface` reserves
a rectangle for a future embedded 2D surface (hybrid app). `SceneDescription.camera`
is an optional local scene camera for off-screen/preview rendering; it does not
control the desktop camera. `assets` are logical names resolved through the
server allow-list.

#### `dmabuf` content

```json
{
  "type": "dmabuf",
  "width": 1280,
  "height": 720,
  "fourcc": 1094862674,
  "modifier": 0,
  "planes": [{ "offset": 0, "stride": 5120, "plane_index": 0 }],
  "fd_count": 1,
  "frame_seq": 7,
  "timestamp_ns": 123456789,
  "color_space": "srgb"
}
```

`fourcc` is little-endian `'R'|'G'<<8|'B'<<16|'A'<<24` for RGBA8888; the server
advertises the full supported set on request in a future minor. `planes` order
is DRM plane order. `fd_count` must equal the number of SCM_RIGHTS descriptors on
the create/submit message. `modifier` is the DRM format modifier (`0` =
linear). On every subsequent frame send `submit_frame` with a new
`frame_seq`/`timestamp_ns` and descriptors; the old fds are dropped after the
GPU fence.

#### `model` content

```json
{ "type": "model", "uri": "products/teapot.glb", "format": "glb", "scale": 1.0 }
```

URIs are relative to the server's asset allow-list. Absolute paths and `..`
are rejected with `model_access_denied`. Model import is TD-015.

## 5. Messages

All messages are JSON objects with a `type` tag. Requests carry a
`request_id` where a direct reply is defined.

### Client → server

| Type | Fields | Reply |
| --- | --- | --- |
| `hello` | client_name, client_version, protocol, capabilities, instance_key | `welcome` |
| `create_layer` | request_id, declaration | `layer_created` / `error` |
| `update_layer` | layer, declaration, expected_revision? | `layer_updated` |
| `submit_frame` | layer, frame + fds | `layer_updated` |
| `update_scene` | layer, scene | `layer_updated` |
| `set_transform` | layer, transform | `layer_updated` |
| `set_visible` | layer, visible, opacity | `layer_updated` |
| `set_input_policy` | layer, input | `layer_updated` |
| `destroy_layer` | layer | `layer_destroyed` |
| `get_camera` | request_id, layer | `camera` |
| `dnd_response` | layer, accepted, action | none |
| `clipboard_response` | layer, accepted | none |
| `ping` | nonce | `pong` |
| `goodbye` | — | close |

`create_layer` response:

```json
{
  "type": "layer_created",
  "request_id": 1,
  "layer": 7,
  "revision": 1,
  "world_bounds": [-0.4, 0.95, -0.5, 0.4, 1.75, 0.3]
}
```

`world_bounds` is the layer's world AABB `[min_x,min_y,min_z,max_x,max_y,max_z]`,
including the current transform, for client-side diagnostics and camera
framing. It is a hint; use `get_camera` for authoritative camera state.

`get_camera` reply (requires `camera_pose`):

```json
{
  "type": "camera",
  "request_id": 2,
  "pose": {
    "position": [0, 1.1, 5.2], "target": [0, 1.2, -0.7],
    "yaw": 0.0, "pitch": 0.15, "roll": 0.0,
    "distance": 5.4, "fov_y_deg": 50,
    "viewport_px": [1920, 1080]
  },
  "viewport": [0, 0, 1920, 1080]
}
```

`viewport` is the current output rectangle `[x,y,w,h]` for the focused layer;
multi-output disambiguation is TD-007.

### Server → client events

```json
{
  "type": "event",
  "layer": 7,
  "event": {
    "sequence": 42,
    "time_us": 1712345678901234,
    "type": "touch",
    "points": [
      {
        "id": 1, "phase": "down",
        "point": {
          "screen_px": [960, 540],
          "world_m": [0.0, 1.35, 0.0],
          "local_m": [0.0, 0.0, 0.0],
          "uv": [0.5, 0.5],
          "normal": [0.0, 0.0, 1.0],
          "distance_m": 5.2
        },
        "pressure": 1.0, "major_mm": 8.0
      }
    ],
    "modifiers": { "alt": false, "ctrl": false, "shift": false, "logo": false, "caps_lock": false, "num_lock": false }
  }
}
```

Event kinds:

| Kind | Payload | Semantics |
| --- | --- | --- |
| `focus` | focused, reason | Layer gained/lost focus. Reasons: pointer, touch, keyboard, programmatic, shell. |
| `hover` | hit, point | Pointer moved over/off the layer (requires `hover`). |
| `pointer` | pointer_id, phase, button, pressed, axis, modifiers | Mouse/pen buttons and axes while focused/over. |
| `touch` | points[] | Raw touch points; phases down/move/up/cancel. |
| `gesture` | gesture, phase, fingers, centroid, translation, scale, rotation, duration_ms, edge | Recognized gesture **observer**, non-consuming. Requires `gesture`. |
| `key` | keysym, unicode, pressed, repeat, modifiers | Keyboard while focused (capability). |
| `text_input` | preedit, commit, cursor, caret_uv | IME state; `caret_uv` is a hint for candidate placement. |
| `dnd` | phase, point, mime_types, action, source_app_id | Drag offer state (capability). |
| `clipboard` | mime_types, offer | Paste offer; bytes are fetched through the data-device path, not inline. |
| `visibility` | visible, occluded_fraction | Occlusion/workspace visibility changes. |
| `close_requested` | — | Close button/session shutdown. |

Events are per-layer and sequenced. A client must tolerate events for a layer
after it sends `destroy_layer` until the destroy is acknowledged (no new focus
events after the ack; in-flight events may race and should be ignored by id).

**Gesture events are non-consuming.** Tridim may also use the same input for
camera/window manipulation if the touch started outside client content; once a
touch sequence is delivered to a client, it is not stolen. This is why `touch`
is the authoritative stream and `gesture` is an observation. The observer is
implemented for app-owned 3D touch streams in M0 (`observe_layer_gestures`),
including Tap/Pan/Pinch/Rotate Began/Changed/Ended. If an app wants raw-only
multi-touch, it should set `input.touch=true, input.gesture=false` and handle
points itself. Extending observation to WM-level gestures is TD-014/M2.

## 6. Layer lifecycle

```text
                    create_layer
                         │
                    [validating] ──error──▶ (no layer)
                         │
                      [mapped] ◀──────────── set_visible(false) / workspace hidden
                         │  ▲                            │
             destroy_layer│  └──────── set_visible(true) ┘
                         ▼
                    [destroyed]  (id never reused in the session)
```

- A layer is pickable only when `visible && interactive && opacity > 0` and its
  input policy allows the event class.
- Focus is compositor-owned. A layer may request keyboard focus via click/tap;
  the server applies policy. `close_requested` asks the client to tear down;
  the client should still send `destroy_layer`.
- Disconnect destroys all layers owned by the connection and drops their fds
  immediately. A client crash cannot leak GPU buffers.
- The server caps layers per connection (`limits.max_layers`) and globally.
  Exceeding returns `quota_exceeded` with a stable detail object.

## 7. Input routing semantics

### Target resolution

On press/contact-down the compositor casts a ray through the camera. It computes
hits for all visible interactive layers and shell widgets, sorts by ray distance,
and applies policy:

1. shell/UI `z_priority` dominates (notifications/panel can sit above 3D);
2. nearest surface at equal priority;
3. for touch, if the top hits are within the ambiguity distance, preserve the
   focused layer (see [touch spec](03-input-touch.md#44-depth-ambiguity));
4. repeated tap cycles the ordered hits for WM-owned targets (TD-022 for
   alpha masks).

For a 3D layer, a hit returns local coordinates in the layer's authored metric
space, not normalized units around a bounding box. If the layer has a custom
mesh, the hit point is on the actual ray-mesh hit (v1 uses the bounding OBB;
per-mesh picking is TD-022). Client hit regions are therefore conservative:
the whole oriented bounding box is the target. Clients that need per-pixel hit
masks should keep interactive content inside the bounds and can shrink bounds
via `world_size`/`bounds_hint`.

### What each input class means

| Policy | Event | Notes |
| --- | --- | --- |
| `input.pointer` | pointer | Requires pointer capability; hover separate |
| `input.touch` | touch | Raw points; first contact sequences ownership |
| `input.hover` | hover | High rate; clients may coalesce |
| `input.gesture` | gesture | Non-consuming observation (TD-014) |
| `input.keyboard` | key | Focus + `keyboard_input` capability |
| `input.text_input` | text_input | Focus + capability; IME pre-edit |
| `input.drag_and_drop` | dnd | TD-005 |
| `input.pointer_lock` | relative pointer | Deny-by-default capability |

Touch sequence ownership: if the first contact lands on a layer with
`input.touch`, the whole sequence is app-owned; later contacts are delivered to
that layer if they land on it (and swallowed otherwise). If the first contact
lands outside client content, the sequence is WM-owned even if later fingers
cross client geometry. This avoids half-delivered multi-touch. For exclusive
multi-touch, set `input.touch=true` and keep the layer interactive; the layer
receives all points.

### Coordinate mapping

For a plane hit at ray parameter `t`:

```text
world  = ray.origin + t * ray.direction
local  = inverse(layer_world) * world
uv     = (local.x / width + 0.5, 0.5 - local.y / height)   // top-left
```

This is exact for arbitrary rotation and perspective; no affine approximation
is used for touch. For an OBB layer, `local` is in metres and `uv` is the
bounding-box fraction. The server clamps `uv` to [0,1] only for events delivered
after a contact leaves the surface; the client should use `phase=move/up` and
the provided normal/local point to decide whether it is still over content.

### Focus

Press/contact on a layer requests focus (reason pointer/touch). The server
applies the focus policy: keyboard-focusable layers and `wants_keyboard` get
keyboard; all focused layers get pointer/touch. Focus is independent of
selection/z-order. Losing focus emits `focus {focused:false}`; a client must
stop showing a caret when unfocused.

## 8. Security, permissions, quotas

- **Identity:** same-uid only by default; `SO_PEERCRED` is recorded and exposed
  in `welcome`. A system service can enforce group policy above the socket.
- **Capabilities:** as table above. Overlay/fullscreen/pointer lock require a
  user-facing permission in a production session. Headless tests use flags.
- **Assets:** model URIs are relative, `..` is rejected, symlink resolution is
  checked against the allow-list root. Texture assets go through the same
  resolver. No client-supplied file descriptor is interpreted as a path.
- **Resource limits:** max layers/connection (128), max vertices/layer
  (2,000,000), max texture bytes (256 MiB), max frame 16 MiB, max 8 fds,
  event rate cap 240 Hz (coalesced, not dropped silently; a
  `rate_limited` error is sent for request floods).
- **CPU/IPC:** scene JSON is parsed with a size cap; nested depth and node count
  are limited. Slow client queues are bounded; overflow closes the connection
  (`quota_exceeded` / `internal`).
- **Shaders:** clients cannot submit GLSL/SPIR-V/WGSL in v1. Server-side WGSL
  is validated and loaded only from config allow-listed files.
- **Pixels:** dmabuf memory is accessed only by the GPU import path; CPU reads
  are never used for untrusted buffers. Fences prevent use-after-free.

## 9. Rust API

The crate is `tridim-api`. Normative signatures:

```rust
pub struct ClientOptions { /* client_name, client_version, capabilities, instance_key */ }
impl ClientOptions {
    pub fn named(name: impl Into<String>) -> Self;
    pub fn capability(self, capability: Capability) -> Self;
}

impl Client {
    pub fn connect(path: impl AsRef<Path>, options: ClientOptions)
        -> Result<Self, ClientError>;
    pub fn welcome(&self) -> &Welcome;
    pub fn has(&self, capability: Capability) -> bool;
    pub fn create_layer(&mut self, declaration: LayerDeclaration)
        -> Result<LayerId, ClientError>;
    pub fn update_layer(&mut self, layer: LayerId, declaration: LayerDeclaration,
                        expected_revision: Option<u64>) -> Result<(), ClientError>;
    pub fn update_scene(&mut self, layer: LayerId, scene: SceneDescription)
        -> Result<(), ClientError>;
    pub fn set_transform(&mut self, layer: LayerId, transform: LayerTransform)
        -> Result<(), ClientError>;
    pub fn set_visible(&mut self, layer: LayerId, visible: bool, opacity: f32)
        -> Result<(), ClientError>;
    pub fn submit_frame(&mut self, layer: LayerId, frame: DmabufFrame, fds: &[RawFd])
        -> Result<(), ClientError>;
    pub fn set_input_policy(&mut self, layer: LayerId, input: InputPolicy)
        -> Result<(), ClientError>;
    pub fn camera(&mut self, layer: LayerId) -> Result<CameraPose, ClientError>;
    pub fn destroy_layer(&mut self, layer: LayerId) -> Result<(), ClientError>;
    pub fn next_event(&mut self) -> Result<(LayerId, LayerEvent), ClientError>;
    pub fn set_read_timeout(&self, timeout: Option<Duration>) -> Result<(), ClientError>;
}
```

`ClientError` variants: `Transport(TransportError)`, `Server(ApiError)`,
`Protocol(String)`, `CapabilityDenied(Capability)`, `Closed(String)`.
`ApiError` implements `std::error::Error` and displays code + message + help.

Minimal client (compiles as `cargo run -p tridim-api --example cube_layer`):

```rust
use tridim_api::types::*;
use tridim_api::{Client, ClientOptions};

fn main() -> anyhow::Result<()> {
    let mut client = Client::connect(
        "/tmp/tridim.sock",
        ClientOptions::named("cube-demo"),
    )?;
    let scene = SceneDescription {
        nodes: vec![SceneNode::mesh(
            "cube",
            Geometry::cube(0.5),
            Material::pbr(Color::rgb(0.2, 0.7, 1.0)),
        )],
        ..Default::default()
    };
    let layer = client.create_layer(
        LayerDeclaration::new("cube-demo", ContentSource::scene(scene))
            .transform(LayerTransform::at([0.0, 1.35, -0.2]).facing_camera())
            .world_size([0.8, 0.8, 0.8]),
    )?;
    println!("camera = {:?}", client.camera(layer)?);
    for _ in 0..120 {
        let _ = client.next_event();
        std::thread::sleep(std::time::Duration::from_millis(16));
    }
    client.destroy_layer(layer)?;
    Ok(())
}
```

The full runnable example adds a rotating transform and error handling; see
`crates/tridim-api/examples/cube_layer.rs`.

## 10. Python binding

The Python binding is intentionally a small stdlib-only module, not a generated
SDK. It demonstrates interoperability and is useful for scripts/tests.

```python
import json, socket, struct

def send(sock, message):
    payload = json.dumps(message, separators=(",", ":")).encode()
    sock.sendall(struct.pack(">I", len(payload)) + payload)

def recv(sock):
    header = b""
    while len(header) < 4:
        header += sock.recv(4 - len(header))
    (length,) = struct.unpack(">I", header)
    body = b""
    while len(body) < length:
        body += sock.recv(length - len(body))
    return json.loads(body)

sock = socket.socket(socket.AF_UNIX, socket.SOCK_STREAM)
sock.connect("/tmp/tridim.sock")
send(sock, {
    "type": "hello", "client_name": "py-demo", "client_version": "1.0",
    "protocol": {"major": 1, "minor": 0},
    "capabilities": ["scene_description", "touch", "gesture", "camera_pose"],
    "instance_key": None,
})
print(recv(sock))  # welcome
send(sock, {"type": "create_layer", "request_id": 1, "declaration": {
    "name": "py-cube",
    "content": {"type": "scene", "nodes": [], "camera": None,
                "environment": None, "assets": []},
    "transform": {"position": [0, 1.35, 0], "rotation": [0, 0, 0, 1],
                  "scale": [1, 1, 1], "anchor": [0.5, 0.5],
                  "billboard": "cylindrical", "scale_with_camera": False},
    "input": {"pointer": True, "touch": True, "hover": True, "gesture": True,
              "keyboard": False, "text_input": False,
              "drag_and_drop": False, "pointer_lock": False},
    "flags": {"overlay": False, "fullscreen": False,
              "pointer_lock": False, "wants_keyboard": False},
    "world_size": [0.8, 0.8, 0.8], "bounds_hint": None,
    "z_priority": 0, "opacity": 1.0, "visible": True, "interactive": True,
}})
created = recv(sock)
print(created)
send(sock, {"type": "destroy_layer", "layer": created["layer"]})
```

The complete runnable script, including a mesh and touch event loop, is
`examples/tridim_layer_client.py`.

## 11. Error codes

All errors use:

```json
{
  "type": "error",
  "request_id": 42,
  "error": {
    "code": "quota_exceeded",
    "message": "layer quota exceeded",
    "help": "destroy a layer or raise limits.max_layers",
    "detail": { "limit": 128, "current": 128 },
    "retryable": true
  }
}
```

| Numeric | Code | Meaning | Retry |
| --- | --- | --- | --- |
| 1001 | `bad_version` | incompatible protocol | no |
| 1002 | `unknown_message` | unrecognized type | no |
| 1003 | `malformed_message` | invalid JSON/fields | no |
| 1004 | `capability_denied` | capability not granted | no |
| 1005 | `not_hello` | first message not hello | no |
| 2001 | `not_found` | unknown/unowned layer | no |
| 2002 | `invalid_declaration` | invalid transform/content/policy | no |
| 2003 | `invalid_state` | message out of order | no |
| 2004 | `revision_conflict` | optimistic concurrency mismatch | yes |
| 2005 | `quota_exceeded` | per-client/global quota | yes |
| 2006 | `overlay_denied` | overlay not allowed | no |
| 3001 | `content_decode` | malformed scene/model | no |
| 3002 | `unsupported_format` | dmabuf/model format unsupported | no |
| 3003 | `dmabuf_rejected` | bad descriptor/fd count/modifier | no |
| 3004 | `model_access_denied` | path policy violation | no |
| 4001 | `frame_too_large` | > 16 MiB | no |
| 4002 | `too_many_fds` | > 8 descriptors | no |
| 4003 | `rate_limited` | request/event flood | yes |
| 4999 | `internal` | server bug/resource | yes |

Rules:

- `message` is human-readable and stable enough for logs; `detail` is the
  machine-readable contract.
- `retryable` is a hint, not a promise; clients should use exponential backoff
  with jitter for 2004/2005/4003/4999 and stop on authorization errors.
- Unknown error codes must be displayed with their numeric code and treated as
  non-retryable unless `retryable` is true.
- A malformed message closes the connection after the error: the framing cannot
  be trusted after a decode failure.

## 12. Compatibility and evolution

- **Additive fields** (new optional object keys) are allowed in a minor.
  Clients must ignore unknown keys; the Rust types use serde default behavior.
- **New enum variants** are gated by a capability and/or minor handshake. The
  server does not send a `layer_event` kind to a connection that did not
  negotiate its capability. A client that wants future event kinds must update.
- **New client messages** are ignored with `unknown_message` by old servers;
  new servers reject over-minor clients at handshake.
- **Removing fields/variants or changing coordinate semantics requires v2.**
- **Session restore keys** (`instance_key`) are opaque and must remain stable
  for a window identity for at least one session. Reusing a key for different
  content is allowed but may reuse placement.
- The conformance suite lives in `crates/tridim-api/src/types.rs`,
  `codec.rs` and `crates/tridim-compositor/tests/api_e2e.rs`. Any protocol
  change must add a conformance test and a changelog entry.

## 13. Reference status

| Feature | M0 status |
| --- | --- |
| Handshake/version/capabilities | complete |
| Scene layers + transforms/anchors/billboards | complete (rendered by CPU reference) |
| Touch/focus/pointer event routing | complete for the headless probe path |
| Camera queries | complete |
| DMA-BUF descriptor/fd transport & ownership | complete (import into GPU: TD-002) |
| Gesture observer events | implemented for app-owned 3D touch streams (Tap/Pan/Pinch/Rotate); WM-level forwarding TD-014 |
| IME/keyboard to 3D clients | types only (TD-003) |
| DnD/clipboard | types + response messages (TD-005); 2D clipboard uses wl_data_device, API offer bridging pending (TD-004) |
| Model import | allow-list validation only (TD-015) |
| Quotas/security | core quota checks and caps; production policy prompts in M2 |
| Multi-output camera | single viewport (TD-007) |
