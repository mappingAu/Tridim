//! Tridim's 3D layer protocol, version 1.0.
//!
//! One Unix-domain socket carries length-prefixed JSON messages. DMA-BUF file
//! descriptors travel as `SCM_RIGHTS` ancillary data attached to the frame
//! header. The protocol is transport-simple on purpose: a client can be a Rust
//! program, a Python tool, or a small C shim, and nothing requires a GPU API to
//! negotiate.
//!
//! # Security model
//!
//! The server authenticates peers with `SO_PEERCRED` (uid, gid, pid), applies
//! a per-user policy and grants capability bits. All capabilities that can
//! affect other windows or the shell (`Overlay`, `PointerLock`, `Fullscreen`)
//! are deny-by-default. Quotas are enforced by the server and reported in
//! [`Limits`].
//!
//! # Coordinate system
//!
//! Client layer space is right-handed, Y-up, +Z toward the viewer unless
//! [`LayerTransform::rotation`] says otherwise. Distances are metres, angles
//! radians. Screen coordinates are physical pixels with the top-left origin.
//! UV is top-left origin. Local coordinates are in the client's authored unit:
//! the same metres as world coordinates, before the layer transform.

use std::collections::BTreeSet;

use serde::{Deserialize, Serialize};

pub const PROTOCOL_MAJOR: u16 = 1;
pub const PROTOCOL_MINOR: u16 = 0;
pub const MAX_FRAME_BYTES: u32 = 16 * 1024 * 1024;
pub const MAX_FDS: usize = 8;

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
pub struct Version {
    pub major: u16,
    pub minor: u16,
}

impl Version {
    pub const V1_0: Self = Self {
        major: PROTOCOL_MAJOR,
        minor: PROTOCOL_MINOR,
    };

    pub fn is_compatible_with(self, server: Self) -> bool {
        self.major == server.major && self.minor <= server.minor
    }
}

impl std::fmt::Display for Version {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}.{}", self.major, self.minor)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Capability {
    /// Client renders a full scene description; Tridim draws it.
    SceneDescription,
    /// Client renders into DMA-BUFs with its own pipeline.
    Dmabuf,
    /// Client requests import of glTF/GLB/OBJ model files.
    ModelImport,
    /// Read the camera pose while this client's layer is focused.
    CameraPose,
    /// May place content above the shell (requires user policy).
    Overlay,
    /// May request exclusive pointer lock.
    PointerLock,
    /// Keyboard events are delivered while focused.
    KeyboardInput,
    /// Text-input/IME events are delivered while focused.
    TextInput,
    /// Hover events are delivered (higher event rate).
    Hover,
    /// Multi-touch point streams are delivered.
    Touch,
    /// Recognized gestures are delivered.
    Gesture,
    /// Drag-and-drop offers can be accepted.
    DragAndDrop,
    /// Clipboard offers can be requested.
    Clipboard,
    /// Client may ask for a fullscreen presentation.
    Fullscreen,
}

impl Capability {
    pub fn all() -> BTreeSet<Self> {
        use Capability::*;
        [
            SceneDescription,
            Dmabuf,
            ModelImport,
            CameraPose,
            Overlay,
            PointerLock,
            KeyboardInput,
            TextInput,
            Hover,
            Touch,
            Gesture,
            DragAndDrop,
            Clipboard,
            Fullscreen,
        ]
        .into_iter()
        .collect()
    }
}

pub type RequestId = u64;

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(transparent)]
pub struct LayerId(pub u64);

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct SessionId(pub String);

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CoordinateSystem {
    /// Right-handed, Y-up, +Z toward the viewer, metres.
    YUpRightHanded,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct WorldConvention {
    pub units: String,
    pub axes: CoordinateSystem,
    pub screen_origin: String,
    pub uv_origin: String,
}

impl Default for WorldConvention {
    fn default() -> Self {
        Self {
            units: "metres".into(),
            axes: CoordinateSystem::YUpRightHanded,
            screen_origin: "top-left".into(),
            uv_origin: "top-left".into(),
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Limits {
    pub max_layers: u32,
    pub max_vertices_per_layer: u32,
    pub max_texture_bytes: u64,
    pub max_frame_bytes: u32,
    pub max_event_rate_hz: u32,
    pub max_camera_queries_per_second: u32,
}

impl Default for Limits {
    fn default() -> Self {
        Self {
            max_layers: 128,
            max_vertices_per_layer: 2_000_000,
            max_texture_bytes: 256 * 1024 * 1024,
            max_frame_bytes: MAX_FRAME_BYTES,
            max_event_rate_hz: 240,
            max_camera_queries_per_second: 30,
        }
    }
}

/// Handshake sent by the client as the very first message.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Hello {
    pub client_name: String,
    pub client_version: String,
    pub protocol: Version,
    /// Capability intersection is performed server-side; requesting fewer
    /// permissions is good practice.
    pub capabilities: BTreeSet<Capability>,
    /// Optional stable instance key for session restore.
    pub instance_key: Option<String>,
}

/// Handshake response. The server echoes the negotiated protocol and the
/// granted capability set. A capability absent here must not be used.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Welcome {
    pub server_name: String,
    pub server_version: String,
    pub protocol: Version,
    pub capabilities: BTreeSet<Capability>,
    pub session: SessionId,
    pub peer_uid: u32,
    pub peer_gid: u32,
    pub peer_pid: u32,
    pub world: WorldConvention,
    pub limits: Limits,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Color {
    pub r: f32,
    pub g: f32,
    pub b: f32,
    pub a: f32,
}

impl Color {
    pub const fn rgb(r: f32, g: f32, b: f32) -> Self {
        Self { r, g, b, a: 1.0 }
    }

    pub const fn rgba(r: f32, g: f32, b: f32, a: f32) -> Self {
        Self { r, g, b, a }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum BillboardMode {
    #[default]
    None,
    FaceCamera,
    Cylindrical,
}

#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct LayerTransform {
    pub position: [f32; 3],
    /// Normalised quaternion `[x, y, z, w]`.
    pub rotation: [f32; 4],
    pub scale: [f32; 3],
    /// Normalised `[x, y]`, `(0,0)` top-left, `(0.5,0.5)` centre.
    pub anchor: [f32; 2],
    pub billboard: BillboardMode,
    /// Keep a roughly constant screen size by scaling with camera distance.
    /// Only meaningful with billboard; opt-in because it breaks world-space
    /// spatial memory.
    pub scale_with_camera: bool,
}

impl Default for LayerTransform {
    fn default() -> Self {
        Self {
            position: [0.0, 0.0, 0.0],
            rotation: [0.0, 0.0, 0.0, 1.0],
            scale: [1.0, 1.0, 1.0],
            anchor: [0.5, 0.5],
            billboard: BillboardMode::None,
            scale_with_camera: false,
        }
    }
}

impl LayerTransform {
    pub fn at(position: [f32; 3]) -> Self {
        Self {
            position,
            ..Self::default()
        }
    }

    pub fn facing_camera(mut self) -> Self {
        self.billboard = BillboardMode::Cylindrical;
        self
    }

    pub fn with_rotation(mut self, quat_xyzw: [f32; 4]) -> Self {
        self.rotation = quat_xyzw;
        self
    }

    pub fn with_anchor(mut self, x: f32, y: f32) -> Self {
        self.anchor = [x, y];
        self
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct InputPolicy {
    pub pointer: bool,
    pub touch: bool,
    pub hover: bool,
    pub gesture: bool,
    pub keyboard: bool,
    pub text_input: bool,
    pub drag_and_drop: bool,
    pub pointer_lock: bool,
}

impl Default for InputPolicy {
    fn default() -> Self {
        Self {
            pointer: true,
            touch: true,
            hover: true,
            gesture: true,
            keyboard: false,
            text_input: false,
            drag_and_drop: false,
            pointer_lock: false,
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct LayerFlags {
    pub overlay: bool,
    pub fullscreen: bool,
    pub pointer_lock: bool,
    /// Request keyboard focus when clicked; capability must be granted.
    pub wants_keyboard: bool,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum ContentSource {
    /// Tridim renders this portable scene description with its own pipeline.
    Scene(SceneDescription),
    /// The client owns the pipeline and presents DMA-BUFs. The initial frame
    /// is a placeholder; use [`ClientMessage::SubmitFrame`] for updates.
    Dmabuf(DmabufFrame),
    /// Import a model file. The server applies its allow-list policy.
    Model(ModelSource),
}

impl ContentSource {
    pub fn scene(scene: SceneDescription) -> Self {
        ContentSource::Scene(scene)
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct LayerDeclaration {
    pub name: String,
    pub content: ContentSource,
    pub transform: LayerTransform,
    pub input: InputPolicy,
    pub flags: LayerFlags,
    /// Desired world-space extent `[x,y,z]` in metres. The compositor uses it
    /// for layout and touch sizing; content may render smaller.
    pub world_size: Option<[f32; 3]>,
    pub bounds_hint: Option<[f32; 3]>,
    pub z_priority: i32,
    pub opacity: f32,
    pub visible: bool,
    /// False layers never receive raycasts, hover or touch.
    pub interactive: bool,
}

impl LayerDeclaration {
    pub fn new(name: impl Into<String>, content: ContentSource) -> Self {
        Self {
            name: name.into(),
            content,
            transform: LayerTransform::default(),
            input: InputPolicy::default(),
            flags: LayerFlags::default(),
            world_size: None,
            bounds_hint: None,
            z_priority: 0,
            opacity: 1.0,
            visible: true,
            interactive: true,
        }
    }

    pub fn transform(mut self, transform: LayerTransform) -> Self {
        self.transform = transform;
        self
    }

    pub fn world_size(mut self, size: [f32; 3]) -> Self {
        self.world_size = Some(size);
        self
    }

    pub fn input(mut self, input: InputPolicy) -> Self {
        self.input = input;
        self
    }

    pub fn flags(mut self, flags: LayerFlags) -> Self {
        self.flags = flags;
        self
    }

    pub fn opacity(mut self, opacity: f32) -> Self {
        self.opacity = opacity.clamp(0.0, 1.0);
        self
    }

    pub fn visible(mut self, visible: bool) -> Self {
        self.visible = visible;
        self
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct DmabufFrame {
    pub width: u32,
    pub height: u32,
    /// DRM fourcc, e.g. `b'R' << 24 | b'G' << 16 | b'B' << 8 | b'A'`.
    pub fourcc: u32,
    /// DRM format modifier.
    pub modifier: u64,
    pub planes: Vec<DmabufPlane>,
    /// Number of SCM_RIGHTS descriptors attached to this message.
    pub fd_count: u32,
    pub frame_seq: u64,
    /// Presentation timestamp in nanoseconds, CLOCK_MONOTONIC.
    pub timestamp_ns: u64,
    pub color_space: ColorSpace,
}

impl DmabufFrame {
    pub fn rgba8888(width: u32, height: u32, stride: u32, frame_seq: u64) -> Self {
        Self {
            width,
            height,
            fourcc: fourcc(*b"RGBA"),
            modifier: 0,
            planes: vec![DmabufPlane {
                offset: 0,
                stride,
                plane_index: 0,
            }],
            fd_count: 1,
            frame_seq,
            timestamp_ns: 0,
            color_space: ColorSpace::Srgb,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct DmabufPlane {
    pub offset: u32,
    pub stride: u32,
    pub plane_index: u32,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ColorSpace {
    #[default]
    Srgb,
    Linear,
    DisplayP3,
    Hdr10,
}

pub const fn fourcc(code: [u8; 4]) -> u32 {
    (code[0] as u32) | ((code[1] as u32) << 8) | ((code[2] as u32) << 16) | ((code[3] as u32) << 24)
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ModelFormat {
    Gltf,
    Glb,
    Obj,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct ModelSource {
    pub uri: String,
    pub format: ModelFormat,
    /// Additional uniform scale applied before the layer transform.
    pub scale: f32,
}

// ---------------------------------------------------------------------------
// Portable scene description

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct SceneDescription {
    pub nodes: Vec<SceneNode>,
    pub camera: Option<SceneCamera>,
    pub environment: Option<Environment>,
    /// Files a scene may reference for textures/models. Resolved through the
    /// server's asset allow-list, never through arbitrary client paths.
    pub assets: Vec<Asset>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct SceneNode {
    pub name: String,
    pub transform: NodeTransform,
    pub content: SceneContent,
    pub children: Vec<SceneNode>,
    pub visible: bool,
}

impl SceneNode {
    pub fn new(name: impl Into<String>, content: SceneContent) -> Self {
        Self {
            name: name.into(),
            transform: NodeTransform::default(),
            content,
            children: Vec::new(),
            visible: true,
        }
    }

    pub fn mesh(name: impl Into<String>, geometry: Geometry, material: Material) -> Self {
        Self::new(name, SceneContent::Mesh { geometry, material })
    }

    pub fn at(mut self, position: [f32; 3]) -> Self {
        self.transform.translation = position;
        self
    }

    pub fn with_child(mut self, child: SceneNode) -> Self {
        self.children.push(child);
        self
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
pub struct NodeTransform {
    pub translation: [f32; 3],
    pub rotation: [f32; 4],
    pub scale: [f32; 3],
}

impl Default for NodeTransform {
    fn default() -> Self {
        Self {
            translation: [0.0; 3],
            rotation: [0.0, 0.0, 0.0, 1.0],
            scale: [1.0; 3],
        }
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum SceneContent {
    Group,
    Mesh {
        geometry: Geometry,
        material: Material,
    },
    /// Reserve a sub-rectangle for an embedded 2D surface (for hybrid apps).
    Surface {
        width: f32,
        height: f32,
        placeholder_color: Color,
    },
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum Geometry {
    Box {
        half_extents: [f32; 3],
    },
    Plane {
        width: f32,
        height: f32,
    },
    Sphere {
        radius: f32,
        segments: u32,
    },
    Mesh {
        positions: Vec<[f32; 3]>,
        indices: Vec<u32>,
        normals: Option<Vec<[f32; 3]>>,
        uvs: Option<Vec<[f32; 2]>>,
    },
}

impl Geometry {
    pub fn cube(size: f32) -> Self {
        Geometry::Box {
            half_extents: [size * 0.5; 3],
        }
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum Material {
    Unlit {
        color: Color,
    },
    Pbr {
        base_color: Color,
        metallic: f32,
        roughness: f32,
        emissive: Color,
        double_sided: bool,
        base_color_texture: Option<TextureRef>,
    },
}

impl Material {
    pub fn unlit(color: Color) -> Self {
        Material::Unlit { color }
    }

    pub fn pbr(color: Color) -> Self {
        Material::Pbr {
            base_color: color,
            metallic: 0.0,
            roughness: 0.55,
            emissive: Color::rgba(0.0, 0.0, 0.0, 1.0),
            double_sided: false,
            base_color_texture: None,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct TextureRef {
    pub asset: String,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct SceneCamera {
    pub position: [f32; 3],
    pub target: [f32; 3],
    pub up: [f32; 3],
    pub fov_y_deg: f32,
    pub near: f32,
    pub far: f32,
}

impl Default for SceneCamera {
    fn default() -> Self {
        Self {
            position: [0.0, 0.0, 3.0],
            target: [0.0, 0.0, 0.0],
            up: [0.0, 1.0, 0.0],
            fov_y_deg: 50.0,
            near: 0.03,
            far: 100.0,
        }
    }
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Environment {
    pub clear_color: Color,
    pub background_gradient: Option<Gradient>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Gradient {
    pub top: Color,
    pub bottom: Color,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Asset {
    pub name: String,
    /// Opaque asset handle, resolved server-side.
    pub uri: String,
}

// ---------------------------------------------------------------------------
// Messages

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum ClientMessage {
    Hello(Hello),
    CreateLayer {
        request_id: RequestId,
        declaration: LayerDeclaration,
    },
    /// Full replacement of a layer declaration. Revisions make concurrent
    /// updates detectable; omitted revision means "replace unconditionally".
    UpdateLayer {
        layer: LayerId,
        declaration: LayerDeclaration,
        expected_revision: Option<u64>,
    },
    /// Hot path for client-rendered content. FDs accompany the message.
    SubmitFrame {
        layer: LayerId,
        frame: DmabufFrame,
    },
    UpdateScene {
        layer: LayerId,
        scene: SceneDescription,
    },
    SetTransform {
        layer: LayerId,
        transform: LayerTransform,
    },
    SetVisible {
        layer: LayerId,
        visible: bool,
        opacity: f32,
    },
    SetInputPolicy {
        layer: LayerId,
        input: InputPolicy,
    },
    DestroyLayer {
        layer: LayerId,
    },
    /// Request camera state for a focused layer. Requires `CameraPose`.
    GetCamera {
        request_id: RequestId,
        layer: LayerId,
    },
    /// Response to a DnD offer.
    DndResponse {
        layer: LayerId,
        accepted: bool,
        action: DndAction,
    },
    /// Response to a clipboard paste offer.
    ClipboardResponse {
        layer: LayerId,
        accepted: bool,
    },
    Ping {
        nonce: u64,
    },
    Goodbye,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum ServerMessage {
    Welcome(Welcome),
    LayerCreated {
        request_id: RequestId,
        layer: LayerId,
        revision: u64,
        world_bounds: [f32; 6],
    },
    LayerUpdated {
        layer: LayerId,
        revision: u64,
    },
    LayerDestroyed {
        layer: LayerId,
    },
    Event {
        layer: LayerId,
        event: LayerEvent,
    },
    Camera {
        request_id: RequestId,
        pose: CameraPose,
        viewport: [f32; 4],
    },
    Pong {
        nonce: u64,
    },
    Error {
        request_id: Option<RequestId>,
        error: ApiError,
    },
    Bye {
        reason: String,
    },
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct LayerEvent {
    /// Monotonic per-layer event sequence.
    pub sequence: u64,
    /// CLOCK_MONOTONIC, microseconds.
    pub time_us: u64,
    #[serde(flatten)]
    pub kind: LayerEventKind,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum LayerEventKind {
    Focus {
        focused: bool,
        reason: FocusReason,
    },
    Hover {
        hit: bool,
        point: Option<ContactPoint>,
    },
    Pointer(PointerEvent),
    Touch(TouchEvent),
    Gesture(GestureEvent),
    Key(KeyEvent),
    TextInput(TextInputEvent),
    Dnd(DndEvent),
    Clipboard(ClipboardOffer),
    Visibility {
        visible: bool,
        occluded_fraction: f32,
    },
    /// Layer content should close (window close button / session end).
    CloseRequested,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum FocusReason {
    Pointer,
    Touch,
    Keyboard,
    Programmatic,
    Shell,
}

#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
pub struct ContactPoint {
    pub screen_px: [f32; 2],
    pub world_m: [f32; 3],
    pub local_m: [f32; 3],
    pub uv: [f32; 2],
    /// Surface normal in world space at the hit point.
    pub normal: [f32; 3],
    /// Metres along the picking ray.
    pub distance_m: f32,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PointerButton {
    Left,
    Middle,
    Right,
    Back,
    Forward,
    Other(u16),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PointerPhase {
    Enter,
    Leave,
    Move,
    Button,
    Axis,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct PointerEvent {
    pub pointer_id: u32,
    pub phase: PointerPhase,
    pub point: Option<ContactPoint>,
    pub button: Option<PointerButton>,
    pub pressed: bool,
    pub axis: [f32; 2],
    pub modifiers: Modifiers,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Modifiers {
    pub alt: bool,
    pub ctrl: bool,
    pub shift: bool,
    pub logo: bool,
    pub caps_lock: bool,
    pub num_lock: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TouchPhase {
    Down,
    Move,
    Up,
    Cancel,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct TouchPoint {
    pub id: u64,
    pub phase: TouchPhase,
    pub point: Option<ContactPoint>,
    pub pressure: f32,
    pub major_mm: f32,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct TouchEvent {
    pub points: Vec<TouchPoint>,
    pub modifiers: Modifiers,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum GestureType {
    Tap,
    DoubleTap,
    LongPress,
    Pan,
    Pinch,
    Rotate,
    Swipe,
    EdgeSwipe,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum GesturePhase {
    Began,
    Changed,
    Ended,
    Cancelled,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct GestureEvent {
    pub gesture: GestureType,
    pub phase: GesturePhase,
    pub fingers: u8,
    /// Centroid on the layer surface (for gestures that start on the layer).
    pub centroid: Option<ContactPoint>,
    /// Screen-space translation since the previous event, pixels.
    pub translation: [f32; 2],
    /// Relative scale since gesture start; 1.0 for non-pinch gestures.
    pub scale: f32,
    /// Relative rotation since gesture start, radians.
    pub rotation: f32,
    /// Total gesture duration so far, milliseconds.
    pub duration_ms: u64,
    pub edge: Option<Edge>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Edge {
    Left,
    Right,
    Top,
    Bottom,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct KeyEvent {
    pub keysym: u32,
    pub unicode: Option<char>,
    pub pressed: bool,
    pub repeat: bool,
    pub modifiers: Modifiers,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct TextInputEvent {
    /// Pre-edit text, empty when the composition is committed.
    pub preedit: String,
    /// Committed text, if any.
    pub commit: Option<String>,
    /// Cursor position inside the pre-edit string, in Unicode scalar values.
    pub cursor: u32,
    /// Anchor for the candidate window, if the client requested IME placement.
    pub caret_uv: Option<[f32; 2]>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct DndEvent {
    pub phase: DndPhase,
    pub point: Option<ContactPoint>,
    pub mime_types: Vec<String>,
    pub action: DndAction,
    pub source_app_id: String,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DndPhase {
    Enter,
    Over,
    Leave,
    Drop,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DndAction {
    #[default]
    None,
    Copy,
    Move,
    Link,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ClipboardOffer {
    pub mime_types: Vec<String>,
    /// Opaque offer token; the actual bytes are requested through the
    /// compositor's data-device path, not inline in JSON.
    pub offer: u64,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct CameraPose {
    pub position: [f32; 3],
    pub target: [f32; 3],
    pub yaw: f32,
    pub pitch: f32,
    pub roll: f32,
    pub distance: f32,
    pub fov_y_deg: f32,
    pub viewport_px: [f32; 2],
}

// ---------------------------------------------------------------------------
// Errors

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ErrorCode {
    // 1xxx: handshake / protocol
    BadVersion = 1001,
    UnknownMessage = 1002,
    MalformedMessage = 1003,
    CapabilityDenied = 1004,
    NotHello = 1005,
    // 2xxx: layer lifecycle
    NotFound = 2001,
    InvalidDeclaration = 2002,
    InvalidState = 2003,
    RevisionConflict = 2004,
    QuotaExceeded = 2005,
    OverlayDenied = 2006,
    // 3xxx: content
    ContentDecode = 3001,
    UnsupportedFormat = 3002,
    DmabufRejected = 3003,
    ModelAccessDenied = 3004,
    // 4xxx: transport / server
    FrameTooLarge = 4001,
    TooManyFds = 4002,
    RateLimited = 4003,
    Internal = 4999,
}

impl ErrorCode {
    pub fn numeric(self) -> u32 {
        self as u32
    }

    pub fn retryable(self) -> bool {
        matches!(
            self,
            ErrorCode::QuotaExceeded
                | ErrorCode::RateLimited
                | ErrorCode::RevisionConflict
                | ErrorCode::Internal
        )
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct ApiError {
    pub code: ErrorCode,
    pub message: String,
    /// Human-readable hint for logs; never machine-parsed.
    pub help: Option<String>,
    /// Stable machine-readable detail (field name, quota, layer id, ...).
    pub detail: Option<serde_json::Value>,
    pub retryable: bool,
}

impl ApiError {
    pub fn new(code: ErrorCode, message: impl Into<String>) -> Self {
        Self {
            code,
            message: message.into(),
            help: None,
            detail: None,
            retryable: code.retryable(),
        }
    }

    pub fn with_help(mut self, help: impl Into<String>) -> Self {
        self.help = Some(help.into());
        self
    }

    pub fn with_detail(mut self, detail: serde_json::Value) -> Self {
        self.detail = Some(detail);
        self
    }
}

impl std::fmt::Display for ApiError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "[{}] {}", self.code.numeric(), self.message)?;
        if let Some(help) = &self.help {
            write!(f, " — {help}")?;
        }
        Ok(())
    }
}

impl std::error::Error for ApiError {}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn capability_and_version_negotiation() {
        assert!(Version { major: 1, minor: 0 }.is_compatible_with(Version { major: 1, minor: 3 }));
        assert!(!Version { major: 2, minor: 0 }.is_compatible_with(Version { major: 1, minor: 3 }));
        assert!(!Version { major: 1, minor: 4 }.is_compatible_with(Version { major: 1, minor: 3 }));
    }

    #[test]
    fn fourcc_is_little_endian() {
        assert_eq!(fourcc(*b"RGBA"), 0x4142_4752);
    }

    #[test]
    fn layer_builder_is_ergonomic() {
        let node = SceneNode::mesh(
            "cube",
            Geometry::cube(0.4),
            Material::pbr(Color::rgb(0.2, 0.7, 1.0)),
        );
        let scene = SceneDescription {
            nodes: vec![node],
            ..Default::default()
        };
        let layer = LayerDeclaration::new("test", ContentSource::scene(scene))
            .transform(LayerTransform::at([0.0, 1.4, 0.0]).facing_camera())
            .world_size([0.8, 0.8, 0.8])
            .opacity(0.9);
        assert_eq!(layer.name, "test");
        assert_eq!(layer.transform.billboard, BillboardMode::Cylindrical);
    }
}
