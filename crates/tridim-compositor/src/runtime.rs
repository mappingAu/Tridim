//! Headless reference compositor: window/layer bookkeeping, focus, direct
//! manipulation, gesture dispatch and effects for the shell/backend.
//!
//! This runtime is the integration point for the platform-independent core.
//! It deliberately does not own a Wayland connection or a GPU: the headless
//! test harness, the software renderer and (in a future milestone) the Wayland
//! backend all drive the same [`Runtime`].

use std::collections::BTreeMap;
use std::sync::Arc;

use glam::{Quat, Vec2, Vec3};
use serde::{Deserialize, Serialize};
use thiserror::Error;

use tridim_api::types::{
    CameraPose as ApiCameraPose, ContactPoint, DmabufFrame, LayerDeclaration, LayerEvent,
    LayerEventKind, LayerId, PointerButton as ApiPointerButton, TouchPhase as ApiTouchPhase,
};
use tridim_config::{Config, ConfigManager};
use tridim_core::camera::{CameraController, Easing, Viewport};
use tridim_core::gizmo::{Gizmo, GizmoHandle, GizmoMode};
use tridim_core::input::{
    Action, GestureAction, GestureEvent, InputEngine, InputEvent, InteractionMode, Modifiers,
    PointerButton, Target, TouchContact, TouchPhase,
};
use tridim_core::layout::{Layout, LayoutItem, Placement};
use tridim_core::math::{world_per_pixel, Aabb};
use tridim_core::picking::{pick, Hit, PickPolicy, PickRequest};
use tridim_core::scene::{
    Anchor, Billboard, Layer3d, NodeId, NodeKind, SceneGraph, Surface2d, Transform,
};
use tridim_core::snap::{snap_translation, AlignmentGuide, SnapOptions};
use tridim_core::PickResult;

use tridim_de::ShellState;

#[derive(Clone, Debug)]
pub struct SurfaceTexture {
    pub width: u32,
    pub height: u32,
    /// Tightly packed RGBA8, top-left origin.
    pub rgba: Arc<Vec<u8>>,
    pub serial: u64,
}

impl SurfaceTexture {
    pub fn aspect(&self) -> f32 {
        self.width as f32 / self.height.max(1) as f32
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum WindowKind {
    Surface2d,
    Layer3d(LayerId),
}

#[derive(Clone, Debug)]
pub struct WindowMeta {
    pub app_id: String,
    pub title: String,
    pub kind: WindowKind,
    pub workspace: u32,
    pub desired_height: f32,
    pub pinned: bool,
    /// API client connection, if this is a 3D layer.
    pub client_id: Option<u64>,
}

#[derive(Debug)]
pub struct LayerRecord {
    pub id: LayerId,
    pub node: NodeId,
    pub declaration: LayerDeclaration,
    pub revision: u64,
    pub client_id: Option<u64>,
    pub frame: Option<DmabufFrame>,
    /// FDs backing the current frame. Dropping them releases the client's
    /// buffers; this is the reference-counting boundary tested in QA.
    pub fds: Vec<std::os::fd::OwnedFd>,
    pub sequence: u64,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub enum SurfaceEvent {
    Touch {
        id: u64,
        phase: ApiTouchPhase,
        screen: [f32; 2],
        uv: [f32; 2],
        time_ms: u64,
    },
    Pointer {
        button: ApiPointerButton,
        pressed: bool,
        screen: [f32; 2],
        uv: [f32; 2],
        time_ms: u64,
    },
    Focus {
        focused: bool,
    },
}

#[derive(Clone, Debug)]
pub enum ShellEvent {
    Launcher(bool),
    Notifications,
    ContextMenu(NodeId),
    Activate(String),
    Back,
}

/// Events the backend must deliver to a client or shell process. The runtime
/// never performs I/O itself.
#[derive(Clone, Debug)]
pub enum Effect {
    Focus {
        node: NodeId,
        layer: Option<LayerId>,
        focused: bool,
        reason: tridim_api::types::FocusReason,
    },
    Layer {
        layer: LayerId,
        event: LayerEvent,
    },
    Surface {
        node: NodeId,
        event: SurfaceEvent,
    },
    Shell(ShellEvent),
    StateChanged,
}

#[derive(Clone, Debug, Default)]
pub struct RuntimeOutput {
    pub actions: Vec<Action>,
    pub effects: Vec<Effect>,
    pub consumed: bool,
}

#[derive(Debug, Error)]
pub enum RuntimeError {
    #[error("invalid layer declaration: {0}")]
    InvalidDeclaration(String),
    #[error("unknown layer {0:?}")]
    UnknownLayer(LayerId),
    #[error("layer quota exceeded ({0})")]
    QuotaExceeded(u32),
    #[error("unknown node {0}")]
    UnknownNode(NodeId),
    #[error("config error: {0}")]
    Config(String),
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct CreatedLayer {
    pub layer: LayerId,
    pub node: NodeId,
    pub revision: u64,
    pub world_bounds: [f32; 6],
}

#[derive(Clone, Debug)]
enum DragKind {
    Window,
    Gizmo(GizmoHandle),
    Selection,
}

#[derive(Clone, Debug)]
struct Drag {
    node: NodeId,
    kind: DragKind,
    start_screen: Vec2,
    start_transform: Transform,
    start_plane_point: Vec3,
    plane_normal: Vec3,
    before: Transform,
    moved: bool,
    gizmo_axis_t: f32,
    gizmo_angle: f32,
    gizmo_scale_distance: f32,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct WindowSnapshot {
    pub node: NodeId,
    pub title: String,
    pub app_id: String,
    pub kind: String,
    pub workspace: u32,
    pub position: [f32; 3],
    pub visible: bool,
    pub focused: bool,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct RuntimeSnapshot {
    pub camera: tridim_core::camera::CameraPose,
    pub mode: InteractionMode,
    pub workspace: u32,
    pub layout: String,
    pub focus: Option<NodeId>,
    pub selected: Option<NodeId>,
    pub windows: Vec<WindowSnapshot>,
    pub layers: Vec<UiLayerSnapshot>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct UiLayerSnapshot {
    pub layer: LayerId,
    pub node: NodeId,
    pub name: String,
    pub revision: u64,
    pub visible: bool,
    pub z_priority: i32,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct A11yEntry {
    pub node: NodeId,
    pub role: String,
    pub label: String,
    pub focused: bool,
    pub app_id: String,
    /// Screen rectangle `[x, y, width, height]`; `None` when off-screen.
    pub rect: Option<[f32; 4]>,
    /// Camera-space depth, larger is farther.
    pub depth: f32,
}

/// The headless compositor state machine.
/// Blender-style numpad view presets. The camera keeps its target and
/// distance; only yaw/pitch/roll change, so 1/3/7 behave like Blender's
/// front/right/top while the user keeps their current zoom.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ViewPreset {
    Front,
    Back,
    Left,
    Right,
    Top,
    Bottom,
}

impl ViewPreset {
    fn yaw_pitch(self) -> (f32, f32) {
        use std::f32::consts::{FRAC_PI_2, PI};
        let top = 89.0_f32.to_radians();
        match self {
            ViewPreset::Front => (0.0, 0.0),
            ViewPreset::Back => (PI, 0.0),
            ViewPreset::Right => (FRAC_PI_2, 0.0),
            ViewPreset::Left => (-FRAC_PI_2, 0.0),
            ViewPreset::Top => (0.0, top),
            ViewPreset::Bottom => (0.0, -top),
        }
    }
}

pub struct Runtime {
    pub config: Config,
    pub scene: SceneGraph,
    pub camera: CameraController,
    pub input: InputEngine,
    pub viewport: Viewport,
    pub shell: ShellState,
    pub layout_name: String,
    pub workspace: u32,
    pub focus: Option<NodeId>,
    pub selected: Option<NodeId>,
    pub gizmo: Option<Gizmo>,
    pub guides: Vec<AlignmentGuide>,
    pub snap_options: SnapOptions,
    pub windows: BTreeMap<NodeId, WindowMeta>,
    pub layers: BTreeMap<LayerId, LayerRecord>,
    pub surface_textures: BTreeMap<NodeId, SurfaceTexture>,
    pub next_layer_id: u64,
    now_ms: u64,
    drag: Option<Drag>,
    undo: UndoStack,
    gesture_observers: BTreeMap<LayerId, LayerGestureObserver>,
}

#[derive(Clone, Debug)]
struct ObservedContact {
    start: Vec2,
    current: Vec2,
}

/// (gesture, phase, translation, scale, rotation, fingers, centroid, duration)
type PendingGesture = (
    tridim_api::types::GestureType,
    tridim_api::types::GesturePhase,
    Vec2,
    f32,
    f32,
    u8,
    Vec2,
    u64,
);

#[derive(Clone, Debug, Default)]
struct LayerGestureObserver {
    contacts: BTreeMap<u64, ObservedContact>,
    start_time: u64,
    last_centroid: Vec2,
    last_spread: f32,
    last_angle: f32,
    start_spread: f32,
    start_angle: f32,
    pan_active: bool,
    pinch_active: bool,
    rotate_active: bool,
}

#[derive(Debug, Default)]
struct UndoStack {
    entries: Vec<(NodeId, Transform)>,
    limit: usize,
}

impl UndoStack {
    fn new(limit: usize) -> Self {
        Self {
            entries: Vec::new(),
            limit,
        }
    }

    fn push(&mut self, node: NodeId, transform: Transform) {
        self.entries.push((node, transform));
        if self.entries.len() > self.limit.max(1) {
            self.entries.remove(0);
        }
    }

    fn pop(&mut self) -> Option<(NodeId, Transform)> {
        self.entries.pop()
    }
}

impl Runtime {
    pub fn new(config: Config, viewport: Viewport) -> Self {
        let mut camera = CameraController::default();
        camera.camera.fov_y = config.camera.fov_deg.to_radians();
        camera.camera.distance = config
            .camera
            .distance
            .clamp(config.camera.min_distance, config.camera.max_distance);
        camera.camera.pitch = config.camera.pitch_deg.to_radians();
        camera.camera.min_distance = config.camera.min_distance;
        camera.camera.max_distance = config.camera.max_distance;
        camera.inertia = config.camera.inertia;
        camera.damping = config.camera.damping;
        let mut input = InputEngine::new(viewport);
        input.orbit_sensitivity = config.input.mouse.orbit_sensitivity;
        input.touch_slop_px = config.input.touch.slop_px;
        input.multi_touch_slop_px = config.input.touch.multi_slop_px;
        input.tap_max_ms = config.input.touch.tap_timeout_ms;
        input.double_tap_ms = config.input.touch.double_tap_ms;
        input.long_press_ms = config.input.touch.long_press_ms;
        input.edge_width_px = config.input.touch.edge_width_px;
        input.selected = None;
        let layout_name = config.general.startup_layout.clone();
        Self {
            config,
            scene: SceneGraph::new(),
            camera,
            input,
            viewport,
            shell: ShellState::default(),
            layout_name,
            workspace: 0,
            focus: None,
            selected: None,
            gizmo: None,
            guides: Vec::new(),
            snap_options: SnapOptions::default(),
            windows: BTreeMap::new(),
            layers: BTreeMap::new(),
            surface_textures: BTreeMap::new(),
            next_layer_id: 1,
            now_ms: 0,
            drag: None,
            undo: UndoStack::new(128),
            gesture_observers: BTreeMap::new(),
        }
    }

    pub fn from_config_manager(manager: &ConfigManager, viewport: Viewport) -> Self {
        Self::new(manager.config().clone(), viewport)
    }

    pub fn viewport_mut(&mut self) -> &mut Viewport {
        &mut self.viewport
    }

    pub fn set_viewport(&mut self, viewport: Viewport) {
        self.viewport = viewport;
        self.input.viewport = viewport;
    }

    pub fn apply_config(&mut self, config: Config) -> Result<(), RuntimeError> {
        tridim_config::validate(&config).map_err(|e| RuntimeError::Config(e.to_string()))?;
        self.camera.camera.fov_y = config.camera.fov_deg.to_radians();
        self.camera.camera.min_distance = config.camera.min_distance;
        self.camera.camera.max_distance = config.camera.max_distance;
        self.camera.inertia = config.camera.inertia;
        self.camera.damping = config.camera.damping;
        self.input.orbit_sensitivity = config.input.mouse.orbit_sensitivity;
        self.input.touch_slop_px = config.input.touch.slop_px;
        self.input.multi_touch_slop_px = config.input.touch.multi_slop_px;
        self.input.edge_width_px = config.input.touch.edge_width_px;
        self.config = config;
        if self.config.layout_named(&self.layout_name).is_none() {
            self.layout_name = self.config.general.startup_layout.clone();
        }
        self.reflow();
        Ok(())
    }

    pub fn config_manager_config(&self) -> &Config {
        &self.config
    }

    // ---------------------------------------------------------------------
    // Windows and layers

    /// Adds a 2D app window. `size_px` is the client's logical buffer size;
    /// the plane keeps its aspect ratio and targets the configured height.
    pub fn add_window_2d(
        &mut self,
        app_id: impl Into<String>,
        title: impl Into<String>,
        size_px: Vec2,
    ) -> NodeId {
        let app_id = app_id.into();
        let title = title.into();
        let aspect = (size_px.x / size_px.y.max(1.0)).clamp(0.2, 8.0);
        let height = self.config.general.default_window_height;
        let width = height * aspect;
        let mut surface = Surface2d::new(Vec2::new(width, height), app_id.clone(), title.clone());
        surface.buffer = self.windows.len() as u64 + 1;
        let id = self
            .scene
            .add_node(NodeKind::Surface2d(surface), format!("{app_id}: {title}"));
        self.windows.insert(
            id,
            WindowMeta {
                app_id,
                title,
                kind: WindowKind::Surface2d,
                workspace: self.workspace,
                desired_height: height,
                pinned: false,
                client_id: None,
            },
        );
        self.apply_rules(id);
        self.reflow();
        id
    }

    /// Updates the pixels backing a 2D surface. The texture is intentionally
    /// copied into owned RGBA memory so the renderer never reads client memory
    /// without synchronization. This is the CPU path; the GPU path imports
    /// DMA-BUF directly.
    pub fn set_surface_texture(
        &mut self,
        node: NodeId,
        width: u32,
        height: u32,
        rgba: Arc<Vec<u8>>,
    ) {
        if width == 0 || height == 0 || rgba.len() < (width * height * 4) as usize {
            return;
        }
        let serial = self
            .surface_textures
            .get(&node)
            .map(|t| t.serial.wrapping_add(1))
            .unwrap_or(1);
        self.surface_textures.insert(
            node,
            SurfaceTexture {
                width,
                height,
                rgba,
                serial,
            },
        );
        let aspect = width as f32 / height as f32;
        let old_aspect = self
            .scene
            .get(node)
            .and_then(|n| n.kind.size())
            .map(|size| size.x / size.y.max(0.01));
        if let Some(n) = self.scene.get_mut(node) {
            if let NodeKind::Surface2d(surface) = &mut n.kind {
                let height_m = surface.size.y.max(0.1);
                surface.size = Vec2::new(height_m * aspect, height_m);
            }
        }
        // Clients commit every frame; only a size/aspect change should reflow
        // the layout. Otherwise a 60 Hz video would jitter its neighbours.
        if old_aspect
            .map(|a| (a - aspect).abs() > 1.0e-3)
            .unwrap_or(true)
        {
            self.reflow();
        }
    }

    pub fn surface_texture(&self, node: NodeId) -> Option<&SurfaceTexture> {
        self.surface_textures.get(&node)
    }

    /// Adds a transient child surface - an `xdg_popup` or a `wl_subsurface` -
    /// to a mapped 2D window. `offset_px` is the child's top-left corner in the
    /// parent's buffer pixels and `size_px` its buffer size. The plane is sized
    /// in metres from the parent's current scale and attached to the parent
    /// node, so it follows the window through reflows and camera moves.
    /// `depth_m` is the offset along the parent's +Z: render it above the
    /// parent plane without z-fighting (popups use a larger offset than
    /// subsurfaces).
    pub fn add_child_surface(
        &mut self,
        parent: NodeId,
        offset_px: (i32, i32),
        size_px: (u32, u32),
        depth_m: f32,
        name: impl Into<String>,
    ) -> Option<NodeId> {
        if size_px.0 == 0 || size_px.1 == 0 {
            return None;
        }
        let scale = self.window_pixel_scale(parent)?;
        let size = Vec2::new(size_px.0 as f32 * scale.x, size_px.1 as f32 * scale.y);
        let mut surface = Surface2d::new(size, String::new(), String::new());
        surface.buffer = 0;
        surface.decorated = false;
        let node = self.scene.add_node(NodeKind::Surface2d(surface), name);
        if self.scene.attach(parent, node).is_err() {
            let _ = self.scene.remove_subtree(node);
            return None;
        }
        self.place_child_surface(node, parent, offset_px, size_px, depth_m);
        Some(node)
    }

    /// Moves and resizes a child surface created by [`add_child_surface`].
    /// Call again when the parent's buffer or size changes.
    pub fn place_child_surface(
        &mut self,
        child: NodeId,
        parent: NodeId,
        offset_px: (i32, i32),
        size_px: (u32, u32),
        depth_m: f32,
    ) {
        let Some(scale) = self.window_pixel_scale(parent) else {
            return;
        };
        let Some(parent_size) = self.scene.get(parent).and_then(|n| n.kind.size()) else {
            return;
        };
        let pivot = self
            .scene
            .get(parent)
            .map(|n| n.pivot())
            .unwrap_or(Vec3::ZERO);
        let w = size_px.0 as f32 * scale.x;
        let h = size_px.1 as f32 * scale.y;
        // Parent-local frame: origin at the parent's pivot, +Y up, +Z towards
        // the camera. Child offsets are measured from the parent's top-left.
        let centre = Vec3::new(
            -parent_size.x * 0.5 + offset_px.0 as f32 * scale.x + w * 0.5,
            parent_size.y * 0.5 - offset_px.1 as f32 * scale.y - h * 0.5,
            depth_m,
        );
        if let Some(node) = self.scene.get_mut(child) {
            node.transform.translation = pivot + centre;
            if let NodeKind::Surface2d(surface) = &mut node.kind {
                surface.size = Vec2::new(w, h);
            }
        }
    }

    /// Metres per buffer pixel for a mapped 2D window, derived from its plane
    /// size and texture size. Aspect-preserving layout keeps both axes equal.
    fn window_pixel_scale(&self, node: NodeId) -> Option<Vec2> {
        let size = self.scene.get(node)?.kind.size()?;
        let texture = self.surface_textures.get(&node)?;
        if texture.width == 0 || texture.height == 0 {
            return None;
        }
        Some(Vec2::new(
            size.x / texture.width as f32,
            size.y / texture.height as f32,
        ))
    }

    /// Removes a 2D window (or a child surface) and its texture. Used by the
    /// Wayland frontend when an xdg_toplevel/popup/subsurface is destroyed.
    /// Idempotent.
    pub fn remove_window_2d(&mut self, node: NodeId) {
        self.surface_textures.remove(&node);
        self.windows.remove(&node);
        let _ = self.scene.remove_subtree(node);
        if self.focus == Some(node) {
            self.focus = None;
        }
        if self.selected == Some(node) {
            self.selected = None;
            self.gizmo = None;
        }
    }

    pub fn add_layer(
        &mut self,
        declaration: LayerDeclaration,
        client_id: Option<u64>,
    ) -> Result<CreatedLayer, RuntimeError> {
        self.validate_declaration(&declaration)?;
        let id = LayerId(self.next_layer_id);
        self.next_layer_id += 1;
        let half = self.bounds_for_declaration(&declaration);
        let anchor = Anchor::new(
            declaration.transform.anchor[0],
            declaration.transform.anchor[1],
        )
        .map_err(|e| RuntimeError::InvalidDeclaration(e.to_string()))?;
        let rotation = quat_from_array(declaration.transform.rotation).ok_or_else(|| {
            RuntimeError::InvalidDeclaration("rotation is not a valid quaternion".into())
        })?;
        let scale = Vec3::from_array(declaration.transform.scale);
        if scale.x.abs() < 1e-4 || scale.y.abs() < 1e-4 || scale.z.abs() < 1e-4 {
            return Err(RuntimeError::InvalidDeclaration(
                "scale components must be non-zero".into(),
            ));
        }
        let node = self.scene.add_node(
            NodeKind::Layer3d(Layer3d {
                half_extents: half,
                layer_id: id.0,
                name: declaration.name.clone(),
            }),
            declaration.name.clone(),
        );
        {
            let n = self.scene.get_mut(node).expect("just added");
            n.transform = Transform {
                translation: Vec3::from_array(declaration.transform.position),
                rotation,
                scale,
            };
            n.anchor = anchor;
            n.billboard = billboard_from(declaration.transform.billboard);
            n.z_priority = effective_z(&declaration);
            n.opacity = declaration.opacity.clamp(0.0, 1.0);
            n.visible = declaration.visible;
            n.interactive = declaration.interactive;
        }
        self.windows.insert(
            node,
            WindowMeta {
                app_id: format!("layer:{}", id.0),
                title: declaration.name.clone(),
                kind: WindowKind::Layer3d(id),
                workspace: self.workspace,
                desired_height: half.y * 2.0,
                // Client-authored 3D layers keep their declared pose unless a
                // user rule/layout explicitly opts into automatic layout.
                pinned: true,
                client_id,
            },
        );
        let record = LayerRecord {
            id,
            node,
            declaration,
            revision: 1,
            client_id,
            frame: None,
            fds: Vec::new(),
            sequence: 0,
        };
        self.layers.insert(id, record);
        let bounds = self.layer_world_bounds(id).unwrap_or([0.0; 6]);
        Ok(CreatedLayer {
            layer: id,
            node,
            revision: 1,
            world_bounds: bounds,
        })
    }

    pub fn update_layer(
        &mut self,
        layer: LayerId,
        declaration: LayerDeclaration,
    ) -> Result<u64, RuntimeError> {
        self.validate_declaration(&declaration)?;
        let half = self.bounds_for_declaration(&declaration);
        let (node, revision) = {
            let record = self
                .layers
                .get_mut(&layer)
                .ok_or(RuntimeError::UnknownLayer(layer))?;
            record.declaration = declaration.clone();
            record.revision += 1;
            (record.node, record.revision)
        };
        let anchor = Anchor::new(
            declaration.transform.anchor[0],
            declaration.transform.anchor[1],
        )
        .map_err(|e| RuntimeError::InvalidDeclaration(e.to_string()))?;
        let rotation = quat_from_array(declaration.transform.rotation).ok_or_else(|| {
            RuntimeError::InvalidDeclaration("rotation is not a valid quaternion".into())
        })?;
        let n = self
            .scene
            .get_mut(node)
            .ok_or(RuntimeError::UnknownNode(node))?;
        n.kind = NodeKind::Layer3d(Layer3d {
            half_extents: half,
            layer_id: layer.0,
            name: declaration.name.clone(),
        });
        n.transform = Transform {
            translation: Vec3::from_array(declaration.transform.position),
            rotation,
            scale: Vec3::from_array(declaration.transform.scale),
        };
        n.anchor = anchor;
        n.billboard = billboard_from(declaration.transform.billboard);
        n.z_priority = effective_z(&declaration);
        n.opacity = declaration.opacity.clamp(0.0, 1.0);
        n.visible = declaration.visible;
        n.interactive = declaration.interactive;
        if let Some(meta) = self.windows.get_mut(&node) {
            meta.title = declaration.name.clone();
        }
        Ok(revision)
    }

    pub fn update_scene(
        &mut self,
        layer: LayerId,
        scene: tridim_api::types::SceneDescription,
    ) -> Result<u64, RuntimeError> {
        let record = self
            .layers
            .get_mut(&layer)
            .ok_or(RuntimeError::UnknownLayer(layer))?;
        match &mut record.declaration.content {
            tridim_api::types::ContentSource::Scene(existing) => {
                *existing = scene;
            }
            _ => {
                return Err(RuntimeError::InvalidDeclaration(
                    "layer is not scene-backed".into(),
                ))
            }
        }
        record.revision += 1;
        Ok(record.revision)
    }

    pub fn set_layer_transform(
        &mut self,
        layer: LayerId,
        transform: tridim_api::types::LayerTransform,
    ) -> Result<u64, RuntimeError> {
        let record = self
            .layers
            .get_mut(&layer)
            .ok_or(RuntimeError::UnknownLayer(layer))?;
        let rotation = quat_from_array(transform.rotation)
            .ok_or_else(|| RuntimeError::InvalidDeclaration("invalid rotation".into()))?;
        let anchor = Anchor::new(transform.anchor[0], transform.anchor[1])
            .map_err(|e| RuntimeError::InvalidDeclaration(e.to_string()))?;
        let node = record.node;
        record.declaration.transform = transform;
        record.revision += 1;
        let revision = record.revision;
        if let Some(n) = self.scene.get_mut(node) {
            n.transform = Transform {
                translation: Vec3::from_array(transform.position),
                rotation,
                scale: Vec3::from_array(transform.scale),
            };
            n.anchor = anchor;
            n.billboard = billboard_from(transform.billboard);
        }
        Ok(revision)
    }

    pub fn set_layer_visible(
        &mut self,
        layer: LayerId,
        visible: bool,
        opacity: f32,
    ) -> Result<u64, RuntimeError> {
        let record = self
            .layers
            .get_mut(&layer)
            .ok_or(RuntimeError::UnknownLayer(layer))?;
        record.declaration.visible = visible;
        record.declaration.opacity = opacity.clamp(0.0, 1.0);
        record.revision += 1;
        let (revision, node) = (record.revision, record.node);
        if let Some(n) = self.scene.get_mut(node) {
            n.visible = visible;
            n.opacity = opacity.clamp(0.0, 1.0);
        }
        Ok(revision)
    }

    pub fn submit_frame(
        &mut self,
        layer: LayerId,
        frame: DmabufFrame,
        fds: Vec<std::os::fd::OwnedFd>,
    ) -> Result<u64, RuntimeError> {
        if fds.len() != frame.fd_count as usize {
            return Err(RuntimeError::InvalidDeclaration(format!(
                "descriptor says {} fds, received {}",
                frame.fd_count,
                fds.len()
            )));
        }
        if frame.width == 0 || frame.height == 0 {
            return Err(RuntimeError::InvalidDeclaration(
                "frame has zero size".into(),
            ));
        }
        let record = self
            .layers
            .get_mut(&layer)
            .ok_or(RuntimeError::UnknownLayer(layer))?;
        record.frame = Some(frame);
        record.fds = fds;
        record.revision += 1;
        Ok(record.revision)
    }

    pub fn destroy_layer(&mut self, layer: LayerId) -> Result<NodeId, RuntimeError> {
        let record = self
            .layers
            .remove(&layer)
            .ok_or(RuntimeError::UnknownLayer(layer))?;
        let node = record.node;
        self.windows.remove(&node);
        self.surface_textures.remove(&node);
        let _ = self.scene.remove_subtree(node);
        if self.focus == Some(node) {
            self.focus = None;
        }
        if self.selected == Some(node) {
            self.selected = None;
            self.gizmo = None;
        }
        Ok(node)
    }

    pub fn layer(&self, id: LayerId) -> Option<&LayerRecord> {
        self.layers.get(&id)
    }

    pub fn layer_declaration(&self, id: LayerId) -> Option<&LayerDeclaration> {
        self.layers.get(&id).map(|r| &r.declaration)
    }

    fn validate_declaration(&self, d: &LayerDeclaration) -> Result<(), RuntimeError> {
        if d.name.trim().is_empty() {
            return Err(RuntimeError::InvalidDeclaration(
                "name must not be empty".into(),
            ));
        }
        if d.name.len() > 200 {
            return Err(RuntimeError::InvalidDeclaration("name too long".into()));
        }
        if !(0.0..=1.0).contains(&d.opacity) || !d.opacity.is_finite() {
            return Err(RuntimeError::InvalidDeclaration(
                "opacity must be in [0,1]".into(),
            ));
        }
        if !d.transform.position.iter().all(|v| v.is_finite()) {
            return Err(RuntimeError::InvalidDeclaration(
                "position must be finite".into(),
            ));
        }
        if !d.transform.scale.iter().all(|v| v.is_finite()) {
            return Err(RuntimeError::InvalidDeclaration(
                "scale must be finite".into(),
            ));
        }
        if !(0.0..=1.0).contains(&d.transform.anchor[0])
            || !(0.0..=1.0).contains(&d.transform.anchor[1])
        {
            return Err(RuntimeError::InvalidDeclaration(
                "anchor must be in [0,1]^2".into(),
            ));
        }
        if let Some(size) = d.world_size {
            if !size.iter().all(|v| v.is_finite() && *v > 0.0) {
                return Err(RuntimeError::InvalidDeclaration(
                    "world_size components must be positive".into(),
                ));
            }
        }
        if self.layers.len() >= 128 {
            return Err(RuntimeError::QuotaExceeded(128));
        }
        Ok(())
    }

    fn bounds_for_declaration(&self, d: &LayerDeclaration) -> Vec3 {
        if let Some(size) = d.world_size {
            return Vec3::new(size[0], size[1], size[2]) * 0.5;
        }
        match &d.content {
            tridim_api::types::ContentSource::Scene(scene) => {
                let b = scene_bounds(scene);
                (b.half_extents()).max(Vec3::splat(0.05))
            }
            tridim_api::types::ContentSource::Dmabuf(f) => {
                let aspect = f.width as f32 / f.height.max(1) as f32;
                Vec3::new(0.5 * aspect, 0.5, 0.02)
            }
            tridim_api::types::ContentSource::Model(m) => Vec3::splat(0.5 * m.scale.max(0.01)),
        }
    }

    pub fn layer_world_bounds(&self, layer: LayerId) -> Option<[f32; 6]> {
        let node = self.layers.get(&layer)?.node;
        let aabb = self
            .scene
            .world_aabb(node, Some(self.camera.camera.position()))?;
        Some([
            aabb.min.x, aabb.min.y, aabb.min.z, aabb.max.x, aabb.max.y, aabb.max.z,
        ])
    }

    pub fn camera_state(&self) -> ApiCameraPose {
        let p = self.camera.camera.position();
        let c = &self.camera.camera;
        ApiCameraPose {
            position: p.to_array(),
            target: c.target.to_array(),
            yaw: c.yaw,
            pitch: c.pitch,
            roll: c.roll,
            distance: c.distance,
            fov_y_deg: c.fov_y.to_degrees(),
            viewport_px: [self.viewport.width, self.viewport.height],
        }
    }

    // ---------------------------------------------------------------------
    // Rules, layouts, workspaces

    fn apply_rules(&mut self, node: NodeId) {
        let Some(meta) = self.windows.get(&node) else {
            return;
        };
        let app_id = meta.app_id.clone();
        let title = meta.title.clone();
        let Some(rule) = self.config.matching_rule(&app_id, &title, "toplevel") else {
            return;
        };
        let Some(n) = self.scene.get_mut(node) else {
            return;
        };
        if let Some(b) = rule.billboard {
            n.billboard = b;
        }
        if let Some(anchor) = rule.anchor {
            n.anchor = anchor;
        }
        if let Some(pos) = rule.position {
            n.transform.translation = Vec3::from_array(pos);
        }
        if let Some(opacity) = rule.opacity {
            n.opacity = opacity;
        }
        if let Some(z) = rule.z_priority {
            n.z_priority = z;
        }
        if let Some(workspace) = rule.workspace {
            if let Some(meta) = self.windows.get_mut(&node) {
                meta.workspace = workspace;
            }
        }
        if let Some(meta) = self.windows.get_mut(&node) {
            meta.pinned = rule.pinned || rule.position.is_some();
        }
        if let Some(height) = rule.height {
            let surface = match self.scene.get(node).map(|n| &n.kind) {
                Some(NodeKind::Surface2d(surface)) => Some(surface.clone()),
                _ => None,
            };
            if let Some(surface) = surface {
                let aspect = surface.size.x / surface.size.y.max(0.01);
                if let Some(n) = self.scene.get_mut(node) {
                    n.kind = NodeKind::Surface2d(Surface2d {
                        size: Vec2::new(height * aspect, height),
                        ..surface
                    });
                }
                if let Some(meta) = self.windows.get_mut(&node) {
                    meta.desired_height = height;
                }
            }
        }
    }

    pub fn set_layout(&mut self, name: &str) -> Result<(), RuntimeError> {
        if self.config.layout_named(name).is_none() {
            return Err(RuntimeError::Config(format!("unknown layout `{name}`")));
        }
        self.layout_name = name.to_string();
        self.reflow();
        Ok(())
    }

    /// Reflows all non-pinned windows in the active workspace. Pinned and
    /// client-authored 3D layers keep their pose.
    pub fn reflow(&mut self) {
        let Some(layout) = self.config.layout_named(&self.layout_name).cloned() else {
            return;
        };
        if matches!(layout, Layout::Free) {
            self.place_free();
            return;
        }
        let items: Vec<LayoutItem> = self
            .windows
            .iter()
            .filter(|(_, m)| {
                !m.pinned
                    && m.workspace == self.workspace
                    && matches!(m.kind, WindowKind::Surface2d)
            })
            .map(|(id, m)| {
                let aspect = self
                    .scene
                    .get(*id)
                    .and_then(|n| n.kind.size())
                    .map(|s| s.x / s.y.max(0.01))
                    .unwrap_or(1.6);
                let mut item = LayoutItem::new(*id, aspect);
                item.height = m.desired_height;
                item
            })
            .collect();
        let placements = layout.arrange(&items);
        for Placement {
            id,
            transform,
            anchor,
        } in placements
        {
            if let Some(n) = self.scene.get_mut(id) {
                n.transform = transform;
                n.anchor = anchor;
            }
        }
    }

    fn place_free(&mut self) {
        let ids: Vec<NodeId> = self
            .windows
            .iter()
            .filter(|(_, m)| {
                m.workspace == self.workspace && matches!(m.kind, WindowKind::Surface2d)
            })
            .map(|(id, _)| *id)
            .collect();
        let n = ids.len().max(1) as f32;
        for (i, id) in ids.into_iter().enumerate() {
            if self.windows.get(&id).map(|m| m.pinned).unwrap_or(false) {
                continue;
            }
            let offset = (i as f32 - (n - 1.0) * 0.5) * 0.18;
            if let Some(node) = self.scene.get_mut(id) {
                node.transform.translation = Vec3::new(offset, -(i as f32) * 0.08, 0.0);
                node.transform.rotation = Quat::IDENTITY;
                node.transform.scale = Vec3::ONE;
            }
        }
    }

    pub fn switch_workspace(&mut self, workspace: u32) {
        let count = self.config.general.workspace_count.max(1);
        self.workspace = workspace % count;
        let ids: Vec<NodeId> = self.windows.keys().copied().collect();
        for id in ids {
            let visible = self.windows.get(&id).map(|m| m.workspace).unwrap_or(0) == self.workspace;
            if let Some(n) = self.scene.get_mut(id) {
                n.visible = visible;
            }
        }
        self.focus = None;
        self.selected = None;
        self.gizmo = None;
        self.reflow();
    }

    pub fn workspace_count(&self) -> u32 {
        self.config.general.workspace_count
    }

    // ---------------------------------------------------------------------
    // Focus and selection

    pub fn focus_node(
        &mut self,
        node: Option<NodeId>,
        reason: tridim_api::types::FocusReason,
    ) -> Vec<Effect> {
        if node == self.focus {
            return Vec::new();
        }
        let old = self.focus;
        self.focus = node;
        let mut effects = Vec::new();
        if let Some(old) = old {
            let layer = self.layer_of_node(old);
            effects.push(Effect::Focus {
                node: old,
                layer,
                focused: false,
                reason,
            });
            if let Some(layer) = layer {
                effects.push(self.layer_effect(
                    layer,
                    LayerEventKind::Focus {
                        focused: false,
                        reason,
                    },
                ));
            } else if let Some(meta) = self.windows.get(&old) {
                if matches!(meta.kind, WindowKind::Surface2d) {
                    effects.push(Effect::Surface {
                        node: old,
                        event: SurfaceEvent::Focus { focused: false },
                    });
                }
            }
        }
        if let Some(new) = node {
            let layer = self.layer_of_node(new);
            effects.push(Effect::Focus {
                node: new,
                layer,
                focused: true,
                reason,
            });
            if let Some(layer) = layer {
                effects.push(self.layer_effect(
                    layer,
                    LayerEventKind::Focus {
                        focused: true,
                        reason,
                    },
                ));
            } else if let Some(meta) = self.windows.get(&new) {
                if matches!(meta.kind, WindowKind::Surface2d) {
                    effects.push(Effect::Surface {
                        node: new,
                        event: SurfaceEvent::Focus { focused: true },
                    });
                }
            }
        }
        effects
    }

    pub fn selected_node(&self) -> Option<NodeId> {
        self.selected
    }

    pub fn select_node(&mut self, node: Option<NodeId>) {
        self.selected = node;
        self.input.selected = node;
        self.refresh_gizmo();
    }

    fn refresh_gizmo(&mut self) {
        self.gizmo = self
            .selected
            .map(|n| self.make_gizmo(n, GizmoMode::Translate));
    }

    fn make_gizmo(&self, node: NodeId, mode: GizmoMode) -> Gizmo {
        let camera = &self.camera.camera;
        let cam_pos = camera.position();
        let world = self.scene.world_matrix(node, Some(cam_pos));
        let centre = world
            .map(|m| m.transform_point3(Vec3::ZERO))
            .unwrap_or(Vec3::ZERO);
        let rotation = world
            .map(|m| m.to_scale_rotation_translation().1)
            .unwrap_or(Quat::IDENTITY);
        Gizmo::new(node, centre, rotation, mode).with_pixel_size(camera, self.viewport, 110.0)
    }

    pub fn set_gizmo_mode(&mut self, mode: GizmoMode) {
        if let Some(node) = self.selected {
            self.gizmo = Some(self.make_gizmo(node, mode));
        }
    }

    fn layer_of_node(&self, node: NodeId) -> Option<LayerId> {
        match self.windows.get(&node).map(|m| m.kind.clone()) {
            Some(WindowKind::Layer3d(id)) => Some(id),
            _ => None,
        }
    }

    // ---------------------------------------------------------------------
    // Picking and target resolution

    /// Returns the ordered hits and a WM target with the documented depth
    /// policy. `cycle` selects among overlapping hits when non-zero.
    pub fn pick_at(&self, screen: Vec2, touch: bool, cycle: Option<usize>) -> PickChoice {
        let mut request = if touch {
            PickRequest::touch(screen, self.viewport)
        } else {
            PickRequest::mouse(screen, self.viewport)
        };
        request.focus = self.focus;
        request.policy = if cycle.is_some() {
            PickPolicy::Cycle
        } else {
            PickPolicy::Nearest
        };
        request.cycle = cycle.unwrap_or(0);
        let result = pick(&self.scene, &self.camera.camera, &request);
        let chosen_index = if cycle.is_some() {
            cycle
        } else {
            choose_hit(&result, self.focus, touch)
        };
        let chosen = chosen_index.and_then(|i| result.ordered.get(i)).cloned();
        let target = chosen.as_ref().and_then(|h| self.target_for_hit(h, touch));
        PickChoice {
            hits: result.ordered.clone(),
            chosen,
            target,
            ambiguous: result.ambiguous,
            cycle_len: result.cycle_len,
        }
    }

    fn resolve_target(&self, screen: Vec2, touch: bool) -> Target {
        if let Some((node, gizmo)) = self.gizmo.as_ref().zip(self.selected) {
            if let Some((handle, _)) =
                node.hit_test(&self.camera.camera, self.viewport, screen, touch)
            {
                return Target::Gizmo {
                    node: gizmo,
                    handle,
                };
            }
        }
        let choice = self.pick_at(screen, touch, None);
        choice.target.unwrap_or(Target::Background)
    }

    fn target_for_hit(&self, hit: &Hit, touch: bool) -> Option<Target> {
        let node = self.scene.get(hit.node)?;
        match &node.kind {
            NodeKind::Group => None,
            NodeKind::Widget(_) => Some(Target::Shell { node: hit.node }),
            NodeKind::Surface2d(surface) => {
                let camera = &self.camera.camera;
                let wpp = world_per_pixel(hit.distance, camera.fov_y, self.viewport.height);
                let chrome = (30.0 * self.viewport.scale.max(0.75) * wpp).clamp(0.02, 0.20);
                let is_chrome = surface.decorated && hit.local.y >= surface.size.y * 0.5 - chrome;
                if is_chrome || (!surface.accepts_touch && touch) {
                    Some(Target::WindowChrome { node: hit.node })
                } else {
                    Some(Target::WindowContent { node: hit.node })
                }
            }
            NodeKind::Layer3d(_) => {
                let meta = self.windows.get(&hit.node);
                let declaration = meta
                    .and_then(|m| match m.kind {
                        WindowKind::Layer3d(id) => self.layers.get(&id),
                        _ => None,
                    })
                    .map(|r| &r.declaration);
                let input_ok = declaration
                    .map(|d| {
                        if touch {
                            d.input.touch
                        } else {
                            d.input.pointer
                        }
                    })
                    .unwrap_or(false);
                let manipulate =
                    self.input.mode == InteractionMode::Manipulate && self.focus == Some(hit.node);
                if !input_ok || manipulate {
                    Some(Target::WindowChrome { node: hit.node })
                } else {
                    Some(Target::WindowContent { node: hit.node })
                }
            }
        }
    }

    /// Contact information for an API client. Uses the same ray as picking so
    /// client-local coordinates cannot drift from hit testing.
    pub fn contact_point(&self, node: NodeId, screen: Vec2) -> Option<ContactPoint> {
        let req = PickRequest::touch(screen, self.viewport);
        let result = pick(&self.scene, &self.camera.camera, &req);
        let hit = result.ordered.iter().find(|h| h.node == node)?;
        Some(ContactPoint {
            screen_px: screen.to_array(),
            world_m: hit.world.to_array(),
            local_m: hit.local.to_array(),
            uv: hit.uv.to_array(),
            normal: hit.world_normal.to_array(),
            distance_m: hit.distance,
        })
    }

    // ---------------------------------------------------------------------
    // Input entry points

    pub fn dispatch(&mut self, event: InputEvent) -> RuntimeOutput {
        self.now_ms = event_time(&event).unwrap_or(self.now_ms);
        let outcome = self.input.handle(event);
        let effects = self.process_actions(&outcome.actions);
        RuntimeOutput {
            actions: outcome.actions,
            effects,
            consumed: outcome.consumed,
        }
    }

    pub fn touch_down(
        &mut self,
        id: u64,
        pos: Vec2,
        time_ms: u64,
        pressure: f32,
        major_mm: f32,
    ) -> RuntimeOutput {
        let target = self.resolve_target(pos, true);
        let contact = TouchContact {
            pressure,
            major_mm,
            ..TouchContact::down(id, pos, time_ms)
        };
        self.dispatch(InputEvent::Touch { contact, target })
    }

    pub fn touch_move(&mut self, id: u64, pos: Vec2, time_ms: u64) -> RuntimeOutput {
        self.dispatch(InputEvent::Touch {
            contact: TouchContact {
                phase: TouchPhase::Move,
                ..TouchContact::down(id, pos, time_ms)
            },
            target: Target::Background,
        })
    }

    pub fn touch_up(&mut self, id: u64, pos: Vec2, time_ms: u64) -> RuntimeOutput {
        self.dispatch(InputEvent::Touch {
            contact: TouchContact {
                phase: TouchPhase::Up,
                ..TouchContact::down(id, pos, time_ms)
            },
            target: Target::Background,
        })
    }

    pub fn touch_cancel(&mut self) -> RuntimeOutput {
        self.dispatch(InputEvent::Cancel)
    }

    pub fn pointer_button(
        &mut self,
        button: PointerButton,
        pressed: bool,
        pos: Vec2,
        time_ms: u64,
    ) -> RuntimeOutput {
        let target = self.resolve_target(pos, false);
        self.dispatch(InputEvent::PointerButton {
            pos,
            button,
            pressed,
            time_ms,
            target,
        })
    }

    pub fn pointer_motion(&mut self, pos: Vec2, time_ms: u64) -> RuntimeOutput {
        self.dispatch(InputEvent::PointerMotion {
            pos,
            time_ms,
            pressure: 1.0,
        })
    }

    pub fn pointer_axis(
        &mut self,
        pos: Vec2,
        delta: Vec2,
        source: tridim_core::input::AxisSource,
        time_ms: u64,
    ) -> RuntimeOutput {
        self.dispatch(InputEvent::PointerAxis {
            pos,
            delta,
            source,
            time_ms,
        })
    }

    pub fn modifiers(&mut self, mods: Modifiers) {
        let _ = self.dispatch(InputEvent::ModifiersChanged(mods));
    }

    pub fn tick(&mut self, dt: f32, time_ms: u64) -> RuntimeOutput {
        self.now_ms = time_ms;
        let mut effects = Vec::new();
        let timed = self.input.handle(InputEvent::Tick { time_ms });
        effects.extend(self.process_actions(&timed.actions));
        self.camera.update(dt);
        RuntimeOutput {
            actions: vec![],
            effects,
            consumed: false,
        }
    }

    pub fn update_camera(&mut self, dt: f32) {
        self.camera.update(dt);
    }

    // ---------------------------------------------------------------------
    // Action processing

    fn process_actions(&mut self, actions: &[Action]) -> Vec<Effect> {
        let mut effects = Vec::new();
        for action in actions {
            match action {
                Action::CameraOrbit { delta } => {
                    self.camera.orbit_input(*delta);
                }
                Action::CameraPan { delta_px } => {
                    self.camera.pan_input(*delta_px, self.viewport);
                }
                Action::CameraDolly { factor } => {
                    self.camera.dolly_input(*factor);
                }
                Action::CameraTwist { radians } => match self.config.camera.twist {
                    tridim_config::TwistMode::Roll => self.camera.roll_input(*radians),
                    tridim_config::TwistMode::Orbit => {
                        self.camera.orbit_input(Vec2::new(-*radians, 0.0))
                    }
                    tridim_config::TwistMode::Disabled => {}
                },
                Action::WindowDragBegin { node, screen } => {
                    effects.extend(
                        self.focus_node(Some(*node), tridim_api::types::FocusReason::Pointer),
                    );
                    self.begin_drag(*node, DragKind::Window, *screen);
                }
                Action::WindowDragUpdate { screen, .. } => {
                    self.update_drag(*screen);
                }
                Action::WindowDragEnd { .. } => {
                    self.end_drag();
                    effects.push(Effect::StateChanged);
                }
                Action::PointerClick { screen } => {
                    let choice = self.pick_at(*screen, false, None);
                    if let Some(hit) = choice.chosen {
                        if self.windows.contains_key(&hit.node) {
                            effects.extend(self.focus_node(
                                Some(hit.node),
                                tridim_api::types::FocusReason::Pointer,
                            ));
                            self.select_node(Some(hit.node));
                        }
                    } else {
                        self.select_node(None);
                    }
                }
                Action::SelectionDragBegin { screen } => {
                    if let Some(node) = self.selected {
                        self.begin_drag(node, DragKind::Selection, *screen);
                    }
                }
                Action::SelectionDragUpdate { screen } => self.update_drag(*screen),
                Action::SelectionDragEnd => {
                    self.end_drag();
                    effects.push(Effect::StateChanged);
                }
                Action::GizmoDragBegin {
                    node,
                    handle,
                    screen,
                } => {
                    effects.extend(
                        self.focus_node(Some(*node), tridim_api::types::FocusReason::Pointer),
                    );
                    self.begin_drag(*node, DragKind::Gizmo(*handle), *screen);
                }
                Action::GizmoDragUpdate { screen, .. } => self.update_drag(*screen),
                Action::GizmoDragEnd { .. } => {
                    self.end_drag();
                    effects.push(Effect::StateChanged);
                }
                Action::WindowPinch { node, factor } => {
                    self.scale_window(*node, *factor);
                }
                Action::WindowSpin { node, radians } => {
                    self.spin_window(*node, *radians);
                }
                Action::ShellPress { .. } => {
                    // Shell presses are consumed by the shell/gesture mapping;
                    // the generic WM does not invent a context-menu action for
                    // every press/release pair.
                }
                Action::TouchPass {
                    node,
                    id,
                    phase,
                    screen,
                    time_ms,
                } => {
                    effects.extend(self.on_touch_pass(*node, *id, *phase, *screen, *time_ms));
                }
                Action::PointerPass {
                    node,
                    button,
                    pressed,
                    screen,
                    time_ms,
                } => {
                    effects
                        .extend(self.on_pointer_pass(*node, *button, *pressed, *screen, *time_ms));
                }
                Action::EdgeSwipeUpdate { .. } => {}
                Action::Gesture(gesture) => {
                    effects.extend(self.on_gesture(gesture));
                }
            }
        }
        if !effects.is_empty() {
            effects.push(Effect::StateChanged);
        }
        effects
    }

    fn on_touch_pass(
        &mut self,
        node: NodeId,
        id: u64,
        phase: TouchPhase,
        screen: Vec2,
        time_ms: u64,
    ) -> Vec<Effect> {
        let mut effects = Vec::new();
        if self.focus != Some(node) {
            effects.extend(self.focus_node(Some(node), tridim_api::types::FocusReason::Touch));
        }
        let uv = self
            .contact_point(node, screen)
            .map(|p| p.uv)
            .unwrap_or([0.0, 0.0]);
        let layer = self.layer_of_node(node);
        if let Some(layer) = layer {
            let kind = LayerEventKind::Touch(tridim_api::types::TouchEvent {
                points: vec![tridim_api::types::TouchPoint {
                    id,
                    phase: match phase {
                        TouchPhase::Down => ApiTouchPhase::Down,
                        TouchPhase::Move => ApiTouchPhase::Move,
                        TouchPhase::Up => ApiTouchPhase::Up,
                        TouchPhase::Cancel => ApiTouchPhase::Cancel,
                    },
                    point: self.contact_point(node, screen),
                    pressure: 1.0,
                    major_mm: 8.0,
                }],
                modifiers: tridim_api::types::Modifiers::default(),
            });
            effects.push(self.layer_effect(layer, kind));
            effects.extend(self.observe_layer_gestures(node, layer, id, phase, screen, time_ms));
        } else {
            effects.push(Effect::Surface {
                node,
                event: SurfaceEvent::Touch {
                    id,
                    phase: match phase {
                        TouchPhase::Down => ApiTouchPhase::Down,
                        TouchPhase::Move => ApiTouchPhase::Move,
                        TouchPhase::Up => ApiTouchPhase::Up,
                        TouchPhase::Cancel => ApiTouchPhase::Cancel,
                    },
                    screen: screen.to_array(),
                    uv,
                    time_ms,
                },
            });
        }
        effects
    }

    /// Non-consuming gesture observation for 3D layers. Raw touch remains the
    /// authoritative stream; these events let clients react to recognized
    /// pans/pinches/rotations without the compositor stealing contacts.
    fn observe_layer_gestures(
        &mut self,
        node: NodeId,
        layer: LayerId,
        id: u64,
        phase: TouchPhase,
        screen: Vec2,
        time_ms: u64,
    ) -> Vec<Effect> {
        let enabled = self
            .layers
            .get(&layer)
            .map(|r| r.declaration.input.gesture)
            .unwrap_or(false);
        if !enabled {
            return Vec::new();
        }
        match phase {
            TouchPhase::Down => {
                let state =
                    self.gesture_observers
                        .entry(layer)
                        .or_insert_with(|| LayerGestureObserver {
                            start_time: time_ms,
                            last_centroid: screen,
                            ..Default::default()
                        });
                if state.contacts.is_empty() {
                    state.start_time = time_ms;
                    state.pan_active = false;
                    state.pinch_active = false;
                    state.rotate_active = false;
                }
                state.contacts.insert(
                    id,
                    ObservedContact {
                        start: screen,
                        current: screen,
                    },
                );
                let (centroid, spread, angle) = observed_metrics(&state.contacts);
                state.last_centroid = centroid;
                state.last_spread = spread;
                state.last_angle = angle;
                state.start_spread = spread;
                state.start_angle = angle;
                Vec::new()
            }
            TouchPhase::Move => {
                let pending: Vec<PendingGesture> = {
                    let Some(state) = self.gesture_observers.get_mut(&layer) else {
                        return Vec::new();
                    };
                    let Some(contact) = state.contacts.get_mut(&id) else {
                        return Vec::new();
                    };
                    contact.current = screen;
                    let (centroid, spread, angle) = observed_metrics(&state.contacts);
                    let delta = centroid - state.last_centroid;
                    let duration = time_ms.saturating_sub(state.start_time);
                    let fingers = state.contacts.len() as u8;
                    let mut pending = Vec::new();
                    if !state.pan_active && delta.length() >= 8.0 {
                        state.pan_active = true;
                        pending.push((
                            tridim_api::types::GestureType::Pan,
                            tridim_api::types::GesturePhase::Began,
                            delta,
                            1.0,
                            0.0,
                            fingers,
                            centroid,
                            duration,
                        ));
                    } else if state.pan_active && delta.length() > 0.1 {
                        pending.push((
                            tridim_api::types::GestureType::Pan,
                            tridim_api::types::GesturePhase::Changed,
                            delta,
                            1.0,
                            0.0,
                            fingers,
                            centroid,
                            duration,
                        ));
                    }
                    let scale = if state.start_spread > 1.0 {
                        spread / state.start_spread
                    } else {
                        1.0
                    };
                    if !state.pinch_active && (scale - 1.0).abs() >= 0.04 {
                        state.pinch_active = true;
                        pending.push((
                            tridim_api::types::GestureType::Pinch,
                            tridim_api::types::GesturePhase::Began,
                            Vec2::ZERO,
                            scale,
                            0.0,
                            fingers,
                            centroid,
                            duration,
                        ));
                    } else if state.pinch_active && (scale - 1.0).abs() >= 0.04 {
                        pending.push((
                            tridim_api::types::GestureType::Pinch,
                            tridim_api::types::GesturePhase::Changed,
                            Vec2::ZERO,
                            scale,
                            0.0,
                            fingers,
                            centroid,
                            duration,
                        ));
                    }
                    let rotation = wrap_angle(angle - state.start_angle);
                    if !state.rotate_active && rotation.abs() >= 0.05 {
                        state.rotate_active = true;
                        pending.push((
                            tridim_api::types::GestureType::Rotate,
                            tridim_api::types::GesturePhase::Began,
                            Vec2::ZERO,
                            1.0,
                            rotation,
                            fingers,
                            centroid,
                            duration,
                        ));
                    } else if state.rotate_active && rotation.abs() >= 0.05 {
                        pending.push((
                            tridim_api::types::GestureType::Rotate,
                            tridim_api::types::GesturePhase::Changed,
                            Vec2::ZERO,
                            1.0,
                            rotation,
                            fingers,
                            centroid,
                            duration,
                        ));
                    }
                    state.last_centroid = centroid;
                    state.last_spread = spread;
                    state.last_angle = angle;
                    pending
                };
                let mut out = Vec::new();
                for (gesture, phase, translation, scale, rotation, fingers, centroid, duration) in
                    pending
                {
                    out.push(self.layer_gesture_effect(
                        node,
                        layer,
                        gesture,
                        phase,
                        fingers,
                        centroid,
                        translation,
                        scale,
                        rotation,
                        duration,
                    ));
                }
                out
            }
            TouchPhase::Up | TouchPhase::Cancel => {
                let Some(mut state) = self.gesture_observers.remove(&layer) else {
                    return Vec::new();
                };
                let (centroid, spread, angle) = observed_metrics(&state.contacts);
                let duration = time_ms.saturating_sub(state.start_time);
                let moved = state
                    .contacts
                    .get(&id)
                    .map(|c| (c.current - c.start).length())
                    .unwrap_or(0.0);
                let mut out = Vec::new();
                let fingers = state.contacts.len().max(1) as u8;
                if phase == TouchPhase::Up
                    && !state.pan_active
                    && !state.pinch_active
                    && !state.rotate_active
                    && fingers == 1
                    && moved < 8.0
                    && duration <= 500
                {
                    out.push(self.layer_gesture_effect(
                        node,
                        layer,
                        tridim_api::types::GestureType::Tap,
                        tridim_api::types::GesturePhase::Ended,
                        fingers,
                        centroid,
                        Vec2::ZERO,
                        1.0,
                        0.0,
                        duration,
                    ));
                }
                if state.pan_active {
                    out.push(self.layer_gesture_effect(
                        node,
                        layer,
                        tridim_api::types::GestureType::Pan,
                        tridim_api::types::GesturePhase::Ended,
                        fingers,
                        centroid,
                        centroid - state.last_centroid,
                        1.0,
                        0.0,
                        duration,
                    ));
                }
                if state.pinch_active {
                    let scale = if state.start_spread > 1.0 {
                        spread / state.start_spread
                    } else {
                        1.0
                    };
                    out.push(self.layer_gesture_effect(
                        node,
                        layer,
                        tridim_api::types::GestureType::Pinch,
                        tridim_api::types::GesturePhase::Ended,
                        fingers,
                        centroid,
                        Vec2::ZERO,
                        scale,
                        0.0,
                        duration,
                    ));
                }
                if state.rotate_active {
                    let rotation = wrap_angle(angle - state.start_angle);
                    out.push(self.layer_gesture_effect(
                        node,
                        layer,
                        tridim_api::types::GestureType::Rotate,
                        tridim_api::types::GesturePhase::Ended,
                        fingers,
                        centroid,
                        Vec2::ZERO,
                        1.0,
                        rotation,
                        duration,
                    ));
                }
                state.contacts.clear();
                out
            }
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn layer_gesture_effect(
        &mut self,
        node: NodeId,
        layer: LayerId,
        gesture: tridim_api::types::GestureType,
        phase: tridim_api::types::GesturePhase,
        fingers: u8,
        centroid: Vec2,
        translation: Vec2,
        scale: f32,
        rotation: f32,
        duration_ms: u64,
    ) -> Effect {
        let event = tridim_api::types::GestureEvent {
            gesture,
            phase,
            fingers,
            centroid: self.contact_point(node, centroid),
            translation: translation.to_array(),
            scale,
            rotation,
            duration_ms,
            edge: None,
        };
        self.layer_effect(layer, LayerEventKind::Gesture(event))
    }

    fn on_pointer_pass(
        &mut self,
        node: NodeId,
        button: PointerButton,
        pressed: bool,
        screen: Vec2,
        time_ms: u64,
    ) -> Vec<Effect> {
        let mut effects = Vec::new();
        if pressed && self.focus != Some(node) {
            effects.extend(self.focus_node(Some(node), tridim_api::types::FocusReason::Pointer));
        }
        let uv = self
            .contact_point(node, screen)
            .map(|p| p.uv)
            .unwrap_or([0.0, 0.0]);
        if let Some(layer) = self.layer_of_node(node) {
            let api_button = match button {
                PointerButton::Left => ApiPointerButton::Left,
                PointerButton::Middle => ApiPointerButton::Middle,
                PointerButton::Right => ApiPointerButton::Right,
                PointerButton::Back => ApiPointerButton::Back,
                PointerButton::Forward => ApiPointerButton::Forward,
                PointerButton::Other(v) => ApiPointerButton::Other(v as u16),
            };
            let kind = LayerEventKind::Pointer(tridim_api::types::PointerEvent {
                pointer_id: 1,
                phase: tridim_api::types::PointerPhase::Button,
                point: self.contact_point(node, screen),
                button: Some(api_button),
                pressed,
                axis: [0.0, 0.0],
                modifiers: tridim_api::types::Modifiers::default(),
            });
            effects.push(self.layer_effect(layer, kind));
        } else {
            effects.push(Effect::Surface {
                node,
                event: SurfaceEvent::Pointer {
                    button: match button {
                        PointerButton::Left => ApiPointerButton::Left,
                        PointerButton::Middle => ApiPointerButton::Middle,
                        PointerButton::Right => ApiPointerButton::Right,
                        PointerButton::Back => ApiPointerButton::Back,
                        PointerButton::Forward => ApiPointerButton::Forward,
                        PointerButton::Other(v) => ApiPointerButton::Other(v as u16),
                    },
                    pressed,
                    screen: screen.to_array(),
                    uv,
                    time_ms,
                },
            });
        }
        effects
    }

    fn layer_effect(&mut self, layer: LayerId, kind: LayerEventKind) -> Effect {
        let sequence = if let Some(record) = self.layers.get_mut(&layer) {
            record.sequence += 1;
            record.sequence
        } else {
            0
        };
        Effect::Layer {
            layer,
            event: LayerEvent {
                sequence,
                time_us: self.now_ms.saturating_mul(1000),
                kind,
            },
        }
    }

    fn on_gesture(&mut self, gesture: &GestureEvent) -> Vec<Effect> {
        let action = self.config.gesture_map().action_for(gesture);
        let Some(action) = action else {
            return Vec::new();
        };
        let node = gesture.target.node();
        let mut effects = Vec::new();
        match action {
            GestureAction::ClearSelection => {
                self.select_node(None);
            }
            GestureAction::OpenGizmo => {
                if let Some(node) = node {
                    effects
                        .extend(self.focus_node(Some(node), tridim_api::types::FocusReason::Touch));
                    self.select_node(Some(node));
                }
            }
            GestureAction::FocusWindow => {
                if let Some(node) = node {
                    effects
                        .extend(self.focus_node(Some(node), tridim_api::types::FocusReason::Touch));
                    if let Some(aabb) = self
                        .scene
                        .world_aabb(node, Some(self.camera.camera.position()))
                    {
                        self.camera.focus_on(
                            aabb,
                            self.viewport,
                            self.config.general.animation_duration_ms as f32 / 1000.0,
                        );
                    }
                }
            }
            GestureAction::FocusNext => self.focus_next(1, &mut effects),
            GestureAction::FocusPrev => self.focus_next(-1, &mut effects),
            GestureAction::Overview => self.overview(),
            GestureAction::ToggleMode => {
                self.input.toggle_mode();
                if self.input.mode == InteractionMode::Navigate {
                    self.select_node(None);
                }
            }
            GestureAction::WorkspaceNext => {
                // A horizontal swipe selects direction; vertical swipes default
                // to next. `workspace-prev` remains an explicit binding for
                // users who prefer two bindings over directional gestures.
                let dir = if gesture.delta.x < 0.0 { -1 } else { 1 };
                let count = self.workspace_count() as i32;
                self.switch_workspace((self.workspace as i32 + dir).rem_euclid(count) as u32);
                effects.push(Effect::StateChanged);
            }
            GestureAction::WorkspacePrev => {
                let count = self.workspace_count() as i32;
                self.switch_workspace((self.workspace as i32 - 1).rem_euclid(count) as u32);
                effects.push(Effect::StateChanged);
            }
            GestureAction::Launcher => {
                self.shell.toggle_launcher();
                effects.push(Effect::Shell(ShellEvent::Launcher(
                    self.shell.launcher_open,
                )));
            }
            GestureAction::Notifications => {
                effects.push(Effect::Shell(ShellEvent::Notifications));
            }
            GestureAction::Back => {
                if self.shell.close_overlays() {
                    effects.push(Effect::Shell(ShellEvent::Back));
                } else {
                    self.select_node(None);
                }
            }
            GestureAction::Undo => {
                if self.undo() {
                    effects.push(Effect::StateChanged);
                }
            }
            GestureAction::ResetCamera => {
                self.camera
                    .reset(self.config.general.animation_duration_ms as f32 / 1000.0);
            }
            GestureAction::ContextMenu => {
                if let Some(node) = node {
                    effects.push(Effect::Shell(ShellEvent::ContextMenu(node)));
                }
            }
            GestureAction::ShellActivate => {
                effects.push(Effect::Shell(ShellEvent::Activate("panel-item".into())));
            }
        }
        effects
    }

    fn focus_next(&mut self, direction: i32, effects: &mut Vec<Effect>) {
        let ids: Vec<NodeId> = self
            .windows
            .iter()
            .filter(|(_, m)| m.workspace == self.workspace)
            .map(|(id, _)| *id)
            .collect();
        if ids.is_empty() {
            return;
        }
        let current = self
            .focus
            .and_then(|f| ids.iter().position(|n| *n == f))
            .unwrap_or(0) as i32;
        let next = (current + direction).rem_euclid(ids.len() as i32) as usize;
        effects.extend(self.focus_node(Some(ids[next]), tridim_api::types::FocusReason::Keyboard));
        if let Some(aabb) = self
            .scene
            .world_aabb(ids[next], Some(self.camera.camera.position()))
        {
            self.camera.focus_on(
                aabb,
                self.viewport,
                self.config.general.animation_duration_ms as f32 / 1000.0,
            );
        }
    }

    /// Orients the camera to a Blender-style axis view while keeping the
    /// orbit target and distance.
    pub fn set_view(&mut self, preset: ViewPreset) {
        let (yaw, pitch) = preset.yaw_pitch();
        let mut pose = self.camera.camera.pose();
        pose.yaw = yaw;
        pose.pitch = pitch;
        pose.roll = 0.0;
        let duration = self.config.general.animation_duration_ms as f32 / 1000.0;
        self.camera.fly_to(pose, duration, Easing::EaseInOutCubic);
    }

    /// Animates the camera to frame every window on the current workspace
    /// (Blender `Home`).
    pub fn frame_all(&mut self) {
        self.overview();
    }

    /// Animates the camera to frame the selected window (`Numpad .` / `F`).
    pub fn frame_selected(&mut self) {
        let Some(node) = self.selected else {
            return;
        };
        let cam = self.camera.camera.position();
        let Some(aabb) = self.scene.world_aabb(node, Some(cam)) else {
            return;
        };
        let pose = self.camera.camera.focus_pose(aabb, self.viewport);
        let duration = self.config.general.animation_duration_ms as f32 / 1000.0;
        self.camera.fly_to(pose, duration, Easing::EaseInOutCubic);
    }

    /// Selects the keyboard-focused window; used by G/R/S when nothing is
    /// selected yet.
    pub fn select_focused(&mut self) {
        if let Some(node) = self.focus {
            self.select_node(Some(node));
        }
    }

    /// Snaps the camera so every window on the current workspace is framed,
    /// without animation. Frontends call this when the first window appears:
    /// the arc/ring layouts sit at eye height (1.55 m) while the default
    /// camera targets the origin, which leaves a fresh session with the
    /// windows half above the viewport.
    pub fn frame_windows_now(&mut self) {
        let cam = self.camera.camera.position();
        let mut bounds: Option<Aabb> = None;
        for (id, meta) in &self.windows {
            if meta.workspace != self.workspace {
                continue;
            }
            if let Some(aabb) = self.scene.world_aabb(*id, Some(cam)) {
                bounds = Some(bounds.map(|b| b.union(aabb)).unwrap_or(aabb));
            }
        }
        if let Some(bounds) = bounds {
            let pose = self.camera.camera.framing_pose(bounds, self.viewport, 1.25);
            self.camera.snap_pose(pose);
        }
    }

    pub fn overview(&mut self) {
        let cam = self.camera.camera.position();
        let mut bounds: Option<Aabb> = None;
        for (id, meta) in &self.windows {
            if meta.workspace != self.workspace {
                continue;
            }
            if let Some(aabb) = self.scene.world_aabb(*id, Some(cam)) {
                bounds = Some(bounds.map(|b| b.union(aabb)).unwrap_or(aabb));
            }
        }
        if let Some(bounds) = bounds {
            self.camera.overview(
                bounds,
                self.viewport,
                self.config.general.animation_duration_ms as f32 / 1000.0,
            );
        }
    }

    // ---------------------------------------------------------------------
    // Direct manipulation

    fn begin_drag(&mut self, node: NodeId, kind: DragKind, screen: Vec2) {
        let Some(start_transform) = self.scene.get(node).map(|n| n.transform) else {
            return;
        };
        let Some(ray) = self.camera.camera.screen_ray(screen, self.viewport) else {
            return;
        };
        let plane_normal = self.camera.camera.forward();
        let centre = self
            .scene
            .world_position(node, Some(self.camera.camera.position()))
            .unwrap_or(start_transform.translation);
        let start_plane_point = ray.point_at_plane(centre, plane_normal).unwrap_or(centre);
        let (gizmo_axis_t, gizmo_angle, gizmo_scale_distance) = match &kind {
            DragKind::Gizmo(handle) => {
                let gizmo = self.make_gizmo(node, GizmoMode::Translate);
                let axis = match handle {
                    GizmoHandle::Translate { axis }
                    | GizmoHandle::Rotate { axis }
                    | GizmoHandle::Scale { axis } => gizmo.axis_world(*axis),
                    GizmoHandle::ScaleUniform => self.camera.camera.up(),
                };
                let t = ray_axis_parameter(&ray, gizmo.centre, axis).unwrap_or(0.0);
                let hit = ray.point_at_plane(gizmo.centre, axis);
                let angle = hit
                    .map(|p| {
                        let v = p - gizmo.centre;
                        v.z.atan2(v.x)
                    })
                    .unwrap_or(0.0);
                let screen_centre = self
                    .camera
                    .camera
                    .project(gizmo.centre, self.viewport)
                    .unwrap_or(screen);
                (t, angle, (screen - screen_centre).length().max(18.0))
            }
            _ => (0.0, 0.0, 0.0),
        };
        self.drag = Some(Drag {
            node,
            kind,
            start_screen: screen,
            start_transform,
            start_plane_point,
            plane_normal,
            before: start_transform,
            moved: false,
            gizmo_axis_t,
            gizmo_angle,
            gizmo_scale_distance,
        });
    }

    fn update_drag(&mut self, screen: Vec2) {
        let Some(drag) = self.drag.clone() else {
            return;
        };
        if (screen - drag.start_screen).length() > 0.5 {
            if let Some(d) = &mut self.drag {
                d.moved = true;
            }
        }
        let node = drag.node;
        let start = drag.start_transform;
        let Some(ray) = self.camera.camera.screen_ray(screen, self.viewport) else {
            return;
        };
        match drag.kind {
            DragKind::Window | DragKind::Selection => {
                let Some(point) = ray.point_at_plane(drag.start_plane_point, drag.plane_normal)
                else {
                    return;
                };
                let delta = point - drag.start_plane_point;
                let proposed = start.translation + delta;
                let half = self
                    .scene
                    .world_aabb(node, Some(self.camera.camera.position()))
                    .map(|b| b.half_extents())
                    .unwrap_or(Vec3::splat(0.2));
                let others: Vec<(NodeId, Aabb)> = self
                    .windows
                    .keys()
                    .filter(|id| **id != node)
                    .filter_map(|id| {
                        self.scene
                            .world_aabb(*id, Some(self.camera.camera.position()))
                            .map(|b| (*id, b))
                    })
                    .collect();
                let snapped = snap_translation(proposed, half, &others, &self.snap_options);
                self.guides = snapped.guides.clone();
                if let Some(n) = self.scene.get_mut(node) {
                    n.transform.translation = snapped.translation;
                }
            }
            DragKind::Gizmo(handle) => {
                let gizmo = self.make_gizmo(node, GizmoMode::Translate);
                let world_axis = match handle {
                    GizmoHandle::Translate { axis }
                    | GizmoHandle::Rotate { axis }
                    | GizmoHandle::Scale { axis } => gizmo.axis_world(axis),
                    GizmoHandle::ScaleUniform => self.camera.camera.up(),
                };
                match handle {
                    GizmoHandle::Translate { .. } => {
                        let t = ray_axis_parameter(&ray, gizmo.centre, world_axis)
                            .unwrap_or(drag.gizmo_axis_t);
                        let delta = world_axis * (t - drag.gizmo_axis_t);
                        if let Some(n) = self.scene.get_mut(node) {
                            n.transform.translation = start.translation + delta;
                        }
                    }
                    GizmoHandle::Rotate { .. } => {
                        let Some(hit) = ray.point_at_plane(gizmo.centre, world_axis) else {
                            return;
                        };
                        let (u, v) = orthonormal_basis(world_axis);
                        let point = hit - gizmo.centre;
                        let angle = point.dot(v).atan2(point.dot(u));
                        let delta = wrap_angle(angle - drag.gizmo_angle);
                        if let Some(n) = self.scene.get_mut(node) {
                            n.transform.rotation = Quat::from_axis_angle(world_axis, delta)
                                * start.rotation.normalize();
                        }
                    }
                    GizmoHandle::Scale { .. } | GizmoHandle::ScaleUniform => {
                        let screen_centre = self
                            .camera
                            .camera
                            .project(gizmo.centre, self.viewport)
                            .unwrap_or(screen);
                        let distance = (screen - screen_centre).length().max(1.0);
                        let ratio = (distance / drag.gizmo_scale_distance).clamp(0.05, 20.0);
                        if let Some(n) = self.scene.get_mut(node) {
                            let mut scale = start.scale;
                            match handle {
                                GizmoHandle::Scale { axis } => {
                                    let i = axis.index();
                                    scale[i] = start.scale[i] * ratio;
                                }
                                _ => scale = start.scale * ratio,
                            }
                            scale = scale.clamp(Vec3::splat(0.02), Vec3::splat(40.0));
                            n.transform.scale = scale;
                        }
                    }
                }
            }
        }
    }

    fn end_drag(&mut self) {
        let Some(drag) = self.drag.take() else {
            return;
        };
        self.guides.clear();
        let after = self.scene.get(drag.node).map(|n| n.transform);
        if let Some(after) = after {
            if drag.moved && after != drag.before {
                self.undo.push(drag.node, drag.before);
                self.sync_declaration_from_node(drag.node, after);
            }
            if let Some(gizmo) = &mut self.gizmo {
                if gizmo.node == drag.node {
                    gizmo.centre = self
                        .scene
                        .world_position(drag.node, Some(self.camera.camera.position()))
                        .unwrap_or(gizmo.centre);
                    gizmo.orientation = after.rotation;
                }
            }
        }
    }

    fn sync_declaration_from_node(&mut self, node: NodeId, transform: Transform) {
        if let Some(layer_id) = self.layer_of_node(node) {
            if let Some(record) = self.layers.get_mut(&layer_id) {
                record.declaration.transform.position = transform.translation.to_array();
                record.declaration.transform.rotation = transform.rotation.to_array();
                record.declaration.transform.scale = transform.scale.to_array();
            }
        }
    }

    fn scale_window(&mut self, node: NodeId, factor: f32) {
        if !factor.is_finite() || factor <= 0.0 {
            return;
        }
        let result = if let Some(n) = self.scene.get_mut(node) {
            let before = n.transform;
            n.transform.scale =
                (n.transform.scale * factor).clamp(Vec3::splat(0.02), Vec3::splat(40.0));
            Some((before, n.transform))
        } else {
            None
        };
        if let Some((before, after)) = result {
            self.undo.push(node, before);
            self.sync_declaration_from_node(node, after);
            self.refresh_gizmo();
        }
    }

    fn spin_window(&mut self, node: NodeId, radians: f32) {
        if !radians.is_finite() {
            return;
        }
        let result = if let Some(n) = self.scene.get_mut(node) {
            let before = n.transform;
            n.transform.rotation =
                n.transform.rotation.normalize() * Quat::from_rotation_z(radians);
            Some((before, n.transform))
        } else {
            None
        };
        if let Some((before, after)) = result {
            self.undo.push(node, before);
            self.sync_declaration_from_node(node, after);
            self.refresh_gizmo();
        }
    }

    pub fn undo(&mut self) -> bool {
        let Some((node, before)) = self.undo.pop() else {
            return false;
        };
        let restored = if let Some(n) = self.scene.get_mut(node) {
            n.transform = before;
            true
        } else {
            false
        };
        if restored {
            self.sync_declaration_from_node(node, before);
            self.refresh_gizmo();
        }
        restored
    }

    // ---------------------------------------------------------------------
    // Diagnostics

    pub fn snapshot(&self) -> RuntimeSnapshot {
        RuntimeSnapshot {
            camera: self.camera.camera.pose(),
            mode: self.input.mode,
            workspace: self.workspace,
            layout: self.layout_name.clone(),
            focus: self.focus,
            selected: self.selected,
            windows: self
                .windows
                .iter()
                .map(|(id, meta)| {
                    let (position, visible) = self
                        .scene
                        .get(*id)
                        .map(|n| (n.transform.translation.to_array(), n.visible))
                        .unwrap_or(([0.0; 3], false));
                    WindowSnapshot {
                        node: *id,
                        title: meta.title.clone(),
                        app_id: meta.app_id.clone(),
                        kind: match meta.kind {
                            WindowKind::Surface2d => "2d".into(),
                            WindowKind::Layer3d(_) => "3d".into(),
                        },
                        workspace: meta.workspace,
                        position,
                        visible,
                        focused: self.focus == Some(*id),
                    }
                })
                .collect(),
            layers: self
                .layers
                .values()
                .map(|r| UiLayerSnapshot {
                    layer: r.id,
                    node: r.node,
                    name: r.declaration.name.clone(),
                    revision: r.revision,
                    visible: r.declaration.visible,
                    z_priority: r.declaration.z_priority,
                })
                .collect(),
        }
    }

    /// Flattened accessibility tree. Screen readers cannot consume a 3D
    /// transform hierarchy directly, so Tridim projects it to an ordered list
    /// with screen rectangles and depth. The AT-SPI bridge consumes this.
    pub fn accessibility_tree(&self) -> Vec<A11yEntry> {
        let camera = &self.camera.camera;
        let cam_pos = camera.position();
        let vp = camera.view_projection(self.viewport);
        let mut entries = Vec::new();
        for (id, meta) in &self.windows {
            let Some(node) = self.scene.get(*id) else {
                continue;
            };
            if !node.visible {
                continue;
            }
            let rect = self
                .scene
                .projected_rect(*id, vp, self.viewport.size(), Some(cam_pos))
                .map(|(lo, hi)| {
                    [
                        lo.x.round(),
                        lo.y.round(),
                        (hi.x - lo.x).max(1.0),
                        (hi.y - lo.y).max(1.0),
                    ]
                });
            let depth = self
                .scene
                .world_position(*id, Some(cam_pos))
                .map(|p| (p - cam_pos).length())
                .unwrap_or(f32::INFINITY);
            entries.push(A11yEntry {
                node: *id,
                role: match meta.kind {
                    WindowKind::Surface2d => "window".into(),
                    WindowKind::Layer3d(_) => "3d-layer".into(),
                },
                label: format!("{} — {}", meta.app_id, meta.title),
                focused: self.focus == Some(*id),
                app_id: meta.app_id.clone(),
                rect,
                depth,
            });
        }
        // Frontmost first is the most useful reading order. The focused item
        // always sorts first.
        entries.sort_by(|a, b| {
            b.focused.cmp(&a.focused).then(
                a.depth
                    .partial_cmp(&b.depth)
                    .unwrap_or(std::cmp::Ordering::Equal),
            )
        });
        entries
    }
}

#[derive(Clone, Debug)]
pub struct PickChoice {
    pub hits: Vec<Hit>,
    pub chosen: Option<Hit>,
    pub target: Option<Target>,
    pub ambiguous: bool,
    pub cycle_len: usize,
}

fn choose_hit(result: &PickResult, focus: Option<NodeId>, touch: bool) -> Option<usize> {
    if result.ordered.is_empty() {
        return None;
    }
    // Depth policy: highest z-priority (shell above windows), then nearest.
    let mut best = 0usize;
    for (i, h) in result.ordered.iter().enumerate() {
        let better = h.depth_bias > result.ordered[best].depth_bias
            || (h.depth_bias == result.ordered[best].depth_bias
                && h.distance < result.ordered[best].distance);
        if better {
            best = i;
        }
    }
    // Touch adds a focus-preserving tie-break only for genuinely ambiguous
    // stacks; it never lets a far-away focused window steal a clearly closer
    // target.
    if touch && result.ambiguous {
        if let Some(focus) = focus {
            if let Some(i) = result.ordered.iter().position(|h| h.node == focus) {
                let top = &result.ordered[best];
                if (result.ordered[i].distance - top.distance).abs() < 0.25
                    && top.depth_bias == result.ordered[i].depth_bias
                {
                    return Some(i);
                }
            }
        }
    }
    Some(best)
}

fn quat_from_array(q: [f32; 4]) -> Option<Quat> {
    let quat = Quat::from_xyzw(q[0], q[1], q[2], q[3]);
    if !quat.is_finite() || quat.length_squared() < 1e-8 {
        None
    } else {
        Some(quat.normalize())
    }
}

fn billboard_from(b: tridim_api::types::BillboardMode) -> Billboard {
    match b {
        tridim_api::types::BillboardMode::None => Billboard::None,
        tridim_api::types::BillboardMode::FaceCamera => Billboard::FaceCamera,
        tridim_api::types::BillboardMode::Cylindrical => Billboard::Cylindrical,
    }
}

fn effective_z(d: &LayerDeclaration) -> i32 {
    let mut z = d.z_priority;
    if d.flags.overlay {
        z = z.max(10_000);
    }
    if d.flags.fullscreen {
        z = z.max(9_000);
    }
    z
}

fn scene_bounds(scene: &tridim_api::types::SceneDescription) -> Aabb {
    fn node_bounds(node: &tridim_api::types::SceneNode) -> Aabb {
        let mut b = match &node.content {
            tridim_api::types::SceneContent::Mesh { geometry, .. } => match geometry {
                tridim_api::types::Geometry::Box { half_extents } => Aabb::new(
                    -Vec3::from_array(*half_extents),
                    Vec3::from_array(*half_extents),
                ),
                tridim_api::types::Geometry::Plane { width, height } => Aabb::new(
                    Vec3::new(-width * 0.5, -height * 0.5, 0.0),
                    Vec3::new(width * 0.5, height * 0.5, 0.0),
                ),
                tridim_api::types::Geometry::Sphere { radius, .. } => {
                    let r = *radius;
                    Aabb::new(Vec3::splat(-r), Vec3::splat(r))
                }
                tridim_api::types::Geometry::Mesh { positions, .. } => {
                    let mut min = Vec3::splat(f32::INFINITY);
                    let mut max = Vec3::splat(f32::NEG_INFINITY);
                    for p in positions {
                        let v = Vec3::from_array(*p);
                        min = min.min(v);
                        max = max.max(v);
                    }
                    if !min.is_finite() || !max.is_finite() {
                        Aabb::new(Vec3::splat(-0.5), Vec3::splat(0.5))
                    } else {
                        Aabb::new(min, max)
                    }
                }
            },
            tridim_api::types::SceneContent::Surface { width, height, .. } => Aabb::new(
                Vec3::new(-width * 0.5, -height * 0.5, 0.0),
                Vec3::new(width * 0.5, height * 0.5, 0.0),
            ),
            tridim_api::types::SceneContent::Group => {
                Aabb::new(Vec3::splat(f32::INFINITY), Vec3::splat(f32::NEG_INFINITY))
            }
        };
        let matrix = glam::Mat4::from_scale_rotation_translation(
            Vec3::from_array(node.transform.scale),
            Quat::from_xyzw(
                node.transform.rotation[0],
                node.transform.rotation[1],
                node.transform.rotation[2],
                node.transform.rotation[3],
            )
            .normalize(),
            Vec3::from_array(node.transform.translation),
        );
        if b.is_finite() {
            b = Aabb::new(
                matrix.transform_point3(b.min),
                matrix.transform_point3(b.max),
            );
        }
        for child in &node.children {
            let cb = node_bounds(child);
            if cb.is_finite() {
                b = b.union(cb);
            }
        }
        b
    }
    let mut result = Aabb::new(Vec3::splat(f32::INFINITY), Vec3::splat(f32::NEG_INFINITY));
    for node in &scene.nodes {
        let b = node_bounds(node);
        if b.is_finite() {
            result = result.union(b);
        }
    }
    if !result.is_finite() {
        Aabb::new(Vec3::splat(-0.5), Vec3::splat(0.5))
    } else {
        result
    }
}

fn event_time(event: &InputEvent) -> Option<u64> {
    match event {
        InputEvent::PointerMotion { time_ms, .. }
        | InputEvent::PointerButton { time_ms, .. }
        | InputEvent::PointerAxis { time_ms, .. } => Some(*time_ms),
        InputEvent::Touch { contact, .. } => Some(contact.time_ms),
        InputEvent::Tick { time_ms } => Some(*time_ms),
        _ => None,
    }
}

fn observed_metrics(contacts: &BTreeMap<u64, ObservedContact>) -> (Vec2, f32, f32) {
    if contacts.is_empty() {
        return (Vec2::ZERO, 0.0, 0.0);
    }
    let n = contacts.len() as f32;
    let centroid = contacts.values().fold(Vec2::ZERO, |acc, c| acc + c.current) / n;
    let spread = if contacts.len() >= 2 {
        contacts
            .values()
            .map(|c| (c.current - centroid).length())
            .sum::<f32>()
            / n
    } else {
        0.0
    };
    let angle = if contacts.len() >= 2 {
        let mut it = contacts.values();
        let a = it.next().unwrap().current;
        let b = it.next().unwrap().current;
        (b.y - a.y).atan2(b.x - a.x)
    } else {
        0.0
    };
    (centroid, spread, angle)
}

fn wrap_angle(mut a: f32) -> f32 {
    while a > std::f32::consts::PI {
        a -= std::f32::consts::TAU;
    }
    while a < -std::f32::consts::PI {
        a += std::f32::consts::TAU;
    }
    a
}

fn orthonormal_basis(normal: Vec3) -> (Vec3, Vec3) {
    let n = normal.normalize_or(Vec3::Y);
    let helper = if n.y.abs() > 0.9 { Vec3::X } else { Vec3::Y };
    let u = helper.cross(n).normalize_or(Vec3::X);
    let v = n.cross(u).normalize_or(Vec3::Z);
    (u, v)
}

fn ray_axis_parameter(ray: &tridim_core::Ray, point: Vec3, axis: Vec3) -> Option<f32> {
    let w0 = point - ray.origin;
    let a = ray.direction.dot(ray.direction);
    let b = ray.direction.dot(axis);
    let c = axis.dot(axis);
    let d = ray.direction.dot(w0);
    let e = axis.dot(w0);
    let denom = a * c - b * b;
    if denom.abs() < 1e-6 {
        return None;
    }
    Some((a * e - b * d) / denom)
}

#[cfg(test)]
mod tests {
    use super::*;
    use tridim_api::types::{
        Color, ContentSource, FocusReason, Geometry, LayerDeclaration, LayerEventKind, Material,
        SceneDescription, SceneNode,
    };

    fn vp() -> Viewport {
        Viewport::new(1600.0, 900.0, 1.0)
    }

    fn runtime() -> Runtime {
        Runtime::new(Config::default(), vp())
    }

    fn finish_camera_animation(rt: &mut Runtime) {
        for _ in 0..20 {
            rt.camera.update(0.1);
        }
        assert!(!rt.camera.is_animating());
    }

    fn scene_cube(name: &str, color: [f32; 3]) -> LayerDeclaration {
        let scene = SceneDescription {
            nodes: vec![SceneNode::mesh(
                "cube",
                Geometry::cube(0.4),
                Material::unlit(Color::rgb(color[0], color[1], color[2])),
            )],
            ..Default::default()
        };
        LayerDeclaration::new(name, ContentSource::scene(scene))
            .world_size([1.0, 1.0, 1.0])
            .transform(tridim_api::types::LayerTransform::at([0.0, 1.2, 0.0]).facing_camera())
    }

    fn window_top_screen(rt: &Runtime, node: NodeId) -> Vec2 {
        let cam = rt.camera.camera.position();
        let m = rt.scene.world_matrix(node, Some(cam)).unwrap();
        let surface = rt.scene.get(node).unwrap().kind.size().unwrap();
        let top = m.transform_point3(Vec3::new(0.0, surface.y * 0.5 - 0.03, 0.0));
        rt.camera
            .camera
            .project(top, rt.viewport)
            .expect("window top projected")
    }

    #[test]
    fn frame_windows_now_centres_a_fresh_layout() {
        let mut rt = runtime();
        let node = rt.add_window_2d("term", "Terminal", Vec2::new(1200.0, 800.0));
        rt.set_surface_texture(node, 1200, 800, Arc::new(vec![0u8; 1200 * 800 * 4]));

        // Arc-wall puts windows at eye height while the default camera targets
        // the origin; without framing, the plane sits above the viewport.
        let before = rt.camera.camera.target;
        rt.frame_windows_now();
        let after = rt.camera.camera.target;
        assert!(
            after.y > before.y + 0.5,
            "camera target not raised: {before:?} -> {after:?}"
        );

        let cam = rt.camera.camera.position();
        let centre = rt.scene.world_position(node, Some(cam)).unwrap();
        let screen = rt
            .camera
            .camera
            .project(centre, rt.viewport)
            .expect("window centre projects");
        assert!(
            screen.x > 300.0 && screen.x < 980.0 && screen.y > 200.0 && screen.y < 520.0,
            "window centre not framed: {screen:?}"
        );
    }

    #[test]
    fn child_surfaces_follow_the_parent_plane() {
        let mut rt = runtime();
        let parent = rt.add_window_2d("app", "Window", Vec2::new(320.0, 200.0));
        rt.set_surface_texture(parent, 320, 200, Arc::new(vec![0u8; 320 * 200 * 4]));
        let size = rt.scene.get(parent).unwrap().kind.size().unwrap();
        let scale = size.y / 200.0;
        let pivot = rt.scene.get(parent).unwrap().pivot();

        let child = rt
            .add_child_surface(parent, (10, 10), (80, 60), 0.004, "popup")
            .expect("child surface");
        let node = rt.scene.get(child).unwrap();
        assert_eq!(node.parent, Some(parent));
        let expected = pivot
            + Vec3::new(
                -size.x * 0.5 + 10.0 * scale + 40.0 * scale,
                size.y * 0.5 - 10.0 * scale - 30.0 * scale,
                0.004,
            );
        assert!(
            (node.transform.translation - expected).length() < 1.0e-4,
            "child at {:?}, expected {expected:?}",
            node.transform.translation
        );
        let NodeKind::Surface2d(surface) = &node.kind else {
            panic!("child is not a 2D surface");
        };
        assert!((surface.size.x - 80.0 * scale).abs() < 1.0e-4);
        assert!((surface.size.y - 60.0 * scale).abs() < 1.0e-4);

        // Replacing the parent texture with a higher-resolution one halves
        // metres-per-pixel; the same pixel offset then covers half the plane.
        rt.set_surface_texture(parent, 640, 400, Arc::new(vec![0u8; 640 * 400 * 4]));
        rt.place_child_surface(child, parent, (10, 10), (80, 60), 0.004);
        let NodeKind::Surface2d(surface) = &rt.scene.get(child).unwrap().kind else {
            panic!("child is not a 2D surface");
        };
        assert!((surface.size.x - 40.0 * scale).abs() < 1.0e-4);
        assert!((surface.size.y - 30.0 * scale).abs() < 1.0e-4);

        // Removing the parent removes the whole subtree.
        rt.remove_window_2d(parent);
        assert!(rt.scene.get(child).is_none());
    }

    #[test]
    fn adding_windows_produces_layout_and_focus() {
        let mut rt = runtime();
        let a = rt.add_window_2d("term", "Terminal", Vec2::new(1200.0, 800.0));
        let b = rt.add_window_2d("browser", "Browser", Vec2::new(1600.0, 900.0));
        assert_eq!(rt.windows.len(), 2);
        let pa = rt.scene.get(a).unwrap().transform.translation;
        let pb = rt.scene.get(b).unwrap().transform.translation;
        assert!((pa - pb).length() > 0.1);
        let effects = rt.focus_node(Some(a), FocusReason::Programmatic);
        assert!(matches!(effects[0], Effect::Focus { focused: true, .. }));
        assert_eq!(rt.snapshot().windows.len(), 2);
        assert_eq!(rt.accessibility_tree().len(), 2);
    }

    #[test]
    fn title_chrome_drag_moves_window_and_undo_restores() {
        let mut rt = runtime();
        let w = rt.add_window_2d("term", "Terminal", Vec2::new(1200.0, 800.0));
        // Frame the window so its title bar is comfortably inside the viewport.
        let centre = rt
            .scene
            .world_position(w, Some(rt.camera.camera.position()))
            .unwrap();
        rt.camera.camera.target = centre;
        rt.camera.camera.pitch = 0.0;
        rt.camera.camera.distance = 2.2;
        let before = rt.scene.get(w).unwrap().transform.translation;
        let top = window_top_screen(&rt, w);
        let t0 = 100;
        let target = rt.resolve_target(top, true);
        assert!(
            matches!(target, Target::WindowChrome { node } if node == w),
            "{target:?}"
        );
        let _d = rt.touch_down(1, top, t0, 1.0, 8.0);
        let _claim = rt.touch_move(1, top + Vec2::new(12.0, 0.0), t0 + 16);
        let moved = rt.touch_move(1, top + Vec2::new(90.0, 30.0), t0 + 32);
        assert!(
            moved
                .actions
                .iter()
                .any(|a| matches!(a, Action::WindowDragUpdate { .. })),
            "{:?}",
            moved.actions
        );
        let up = rt.touch_up(1, top + Vec2::new(90.0, 30.0), t0 + 48);
        assert!(up.effects.iter().any(|e| matches!(e, Effect::StateChanged)));
        let after = rt.scene.get(w).unwrap().transform.translation;
        assert!((after - before).length() > 0.02, "{before:?} -> {after:?}");
        assert!(rt.undo());
        assert!((rt.scene.get(w).unwrap().transform.translation - before).length() < 1e-5);
    }

    #[test]
    fn content_touch_is_routed_and_focused() {
        let mut rt = runtime();
        let w = rt.add_window_2d("term", "Terminal", Vec2::new(1200.0, 800.0));
        let centre = rt
            .scene
            .world_position(w, Some(rt.camera.camera.position()))
            .unwrap();
        let screen = rt.camera.camera.project(centre, rt.viewport).unwrap();
        let target = rt.resolve_target(screen, true);
        assert!(
            matches!(target, Target::WindowContent { node } if node == w),
            "{target:?}"
        );
        let down = rt.touch_down(1, screen, 10, 1.0, 8.0);
        assert!(!down.consumed);
        assert!(down.effects.iter().any(|e| matches!(e, Effect::Surface { node, event: SurfaceEvent::Touch { phase: ApiTouchPhase::Down, .. } } if *node == w)));
        assert_eq!(rt.focus, Some(w));
        let up = rt.touch_up(1, screen, 80);
        assert!(up.effects.iter().any(|e| matches!(
            e,
            Effect::Surface {
                event: SurfaceEvent::Touch {
                    phase: ApiTouchPhase::Up,
                    ..
                },
                ..
            }
        )));
    }

    #[test]
    fn background_drag_orbits_camera() {
        let mut rt = runtime();
        let start = Vec2::new(80.0, 120.0);
        let t = 0;
        let down = rt.touch_down(1, start, t, 1.0, 8.0);
        assert!(!down.consumed);
        let _claim = rt.touch_move(1, start + Vec2::new(30.0, 0.0), t + 16);
        let moved = rt.touch_move(1, start + Vec2::new(90.0, 0.0), t + 32);
        assert!(
            moved
                .actions
                .iter()
                .any(|a| matches!(a, Action::CameraOrbit { .. })),
            "{:?}",
            moved.actions
        );
        assert!(rt.camera.camera.yaw.abs() > 0.001);
        rt.touch_up(1, start + Vec2::new(90.0, 0.0), t + 48);
    }

    #[test]
    fn api_layer_gets_touch_and_focus_events() {
        let mut rt = runtime();
        let created = rt
            .add_layer(scene_cube("orbit", [0.2, 0.7, 1.0]), Some(7))
            .unwrap();
        let centre = rt
            .scene
            .world_position(created.node, Some(rt.camera.camera.position()))
            .unwrap();
        let screen = rt.camera.camera.project(centre, rt.viewport).unwrap();
        let target = rt.resolve_target(screen, true);
        assert!(
            matches!(target, Target::WindowContent { node } if node == created.node),
            "{target:?}"
        );
        let out = rt.touch_down(1, screen, 10, 1.0, 8.0);
        assert!(out
            .effects
            .iter()
            .any(|e| matches!(e, Effect::Focus { focused: true, .. })));
        assert!(out.effects.iter().any(|e| matches!(
            e,
            Effect::Layer { layer, event } if *layer == created.layer
                && matches!(event.kind, LayerEventKind::Touch(_))
        )));
        let out = rt.touch_up(1, screen, 90);
        assert!(out.effects.iter().any(|e| matches!(
            e,
            Effect::Layer { layer, event } if *layer == created.layer
                && matches!(event.kind, LayerEventKind::Touch(_))
        )));
        assert!(rt.layer_world_bounds(created.layer).is_some());
    }

    #[test]
    fn focus_preserving_touch_in_ambiguous_stack() {
        let mut rt = runtime();
        let lower = rt.add_window_2d("lower", "Lower", Vec2::new(1200.0, 800.0));
        let upper = rt.add_window_2d("upper", "Upper", Vec2::new(1200.0, 800.0));
        // Put both at almost the same pose.
        let lower_pos = rt.scene.get(lower).unwrap().transform.translation;
        if let Some(n) = rt.scene.get_mut(upper) {
            n.transform.translation = lower_pos;
        }
        let centre = rt
            .scene
            .world_position(lower, Some(rt.camera.camera.position()))
            .unwrap();
        let screen = rt.camera.camera.project(centre, rt.viewport).unwrap();
        let choice = rt.pick_at(screen, true, None);
        assert!(choice.cycle_len >= 2);
        let effects = rt.focus_node(Some(lower), FocusReason::Touch);
        assert!(!effects.is_empty());
        // The focused window is within the ambiguity band and keeps the target.
        let choice2 = rt.pick_at(screen, true, None);
        assert_eq!(choice2.chosen.unwrap().node, lower);
        // Explicit cycling exposes both windows regardless of focus. The
        // nearest hit is index 0; the focused one is the other index here.
        let cycle0 = rt.pick_at(screen, true, Some(0));
        let cycle1 = rt.pick_at(screen, true, Some(1));
        let mut seen = [cycle0.chosen.unwrap().node, cycle1.chosen.unwrap().node];
        seen.sort();
        let mut expected = [lower, upper];
        expected.sort();
        assert_eq!(seen, expected);
    }

    #[test]
    fn workspace_switch_hides_other_windows() {
        let mut rt = runtime();
        let a = rt.add_window_2d("a", "A", Vec2::new(800.0, 600.0));
        let b = rt.add_window_2d("b", "B", Vec2::new(800.0, 600.0));
        rt.windows.get_mut(&b).unwrap().workspace = 1;
        rt.switch_workspace(1);
        assert!(rt.scene.get(b).unwrap().visible);
        assert!(!rt.scene.get(a).unwrap().visible);
        assert_eq!(rt.workspace, 1);
    }

    #[test]
    fn layer_frame_fd_count_is_validated() {
        let mut rt = runtime();
        let created = rt
            .add_layer(scene_cube("x", [1.0, 0.2, 0.2]), None)
            .unwrap();
        let frame = DmabufFrame::rgba8888(128, 64, 512, 1);
        let err = rt.submit_frame(created.layer, frame, vec![]).unwrap_err();
        assert!(err.to_string().contains("descriptor says"), "{err}");
    }

    #[test]
    fn layer_gesture_observer_emits_pan_and_tap() {
        let mut rt = runtime();
        let created = rt
            .add_layer(scene_cube("gesture", [0.9, 0.6, 0.2]), None)
            .unwrap();
        let centre = rt
            .scene
            .world_position(created.node, Some(rt.camera.camera.position()))
            .unwrap();
        let screen = rt.camera.camera.project(centre, rt.viewport).unwrap();
        let down = rt.touch_down(1, screen, 10, 1.0, 8.0);
        assert!(down.effects.iter().any(|e| matches!(
            e,
            Effect::Layer { layer, event } if *layer == created.layer
                && matches!(event.kind, LayerEventKind::Touch(_))
        )));
        let mv1 = rt.touch_move(1, screen + Vec2::new(20.0, 0.0), 30);
        let mv2 = rt.touch_move(1, screen + Vec2::new(40.0, 0.0), 50);
        let has_pan = mv1.effects.iter().chain(mv2.effects.iter()).any(|e| matches!(
            e,
            Effect::Layer { event, .. } if matches!(&event.kind, LayerEventKind::Gesture(g) if g.gesture == tridim_api::types::GestureType::Pan)
        ));
        assert!(has_pan, "{mv1:?} {mv2:?}");
        let up = rt.touch_up(1, screen + Vec2::new(40.0, 0.0), 70);
        assert!(up.effects.iter().any(|e| matches!(
            e,
            Effect::Layer { event, .. } if matches!(&event.kind, LayerEventKind::Gesture(g) if g.gesture == tridim_api::types::GestureType::Pan && g.phase == tridim_api::types::GesturePhase::Ended)
        )));
    }

    #[test]
    fn gizmo_drag_translates_layer() {
        let mut rt = runtime();
        let created = rt
            .add_layer(scene_cube("gizmo", [0.4, 1.0, 0.4]), None)
            .unwrap();
        rt.focus_node(Some(created.node), FocusReason::Programmatic);
        rt.select_node(Some(created.node));
        let (axis, centre, size) = {
            let gizmo = rt.gizmo.as_ref().unwrap();
            (
                gizmo.axis_world(tridim_core::snap::Axis::X),
                gizmo.centre,
                gizmo.size,
            )
        };
        let tip = centre + axis * size;
        let screen = rt.camera.camera.project(tip, rt.viewport).unwrap();
        let target = rt.resolve_target(screen, true);
        assert!(
            matches!(target, Target::Gizmo { node, .. } if node == created.node),
            "{target:?}"
        );
        let _down = rt.touch_down(1, screen, 0, 1.0, 8.0);
        let before = rt.scene.get(created.node).unwrap().transform.translation;
        let _claim = rt.touch_move(1, screen + Vec2::new(10.0, 0.0), 16);
        let moved = rt.touch_move(1, screen + Vec2::new(50.0, 0.0), 32);
        assert!(
            moved
                .actions
                .iter()
                .any(|a| matches!(a, Action::GizmoDragUpdate { .. })),
            "{:?}",
            moved.actions
        );
        let after = rt.scene.get(created.node).unwrap().transform.translation;
        assert!((after - before).length() > 0.01, "{before:?} {after:?}");
    }

    #[test]
    fn clicking_window_chrome_selects_it_and_background_clears() {
        let mut rt = runtime();
        let node = rt.add_window_2d("term", "Terminal", Vec2::new(1200.0, 800.0));
        let centre = rt
            .scene
            .world_position(node, Some(rt.camera.camera.position()))
            .unwrap();
        rt.camera.camera.target = centre;
        rt.camera.camera.pitch = 0.0;
        rt.camera.camera.distance = 2.2;
        let top = window_top_screen(&rt, node);
        rt.pointer_button(PointerButton::Left, true, top, 0);
        rt.pointer_button(PointerButton::Left, false, top, 1);
        assert_eq!(rt.selected, Some(node), "title click should select");

        let background = Vec2::new(2.0, 2.0);
        rt.pointer_button(PointerButton::Left, true, background, 2);
        rt.pointer_button(PointerButton::Left, false, background, 3);
        assert_eq!(rt.selected, None, "background click should clear selection");
    }

    #[test]
    fn blender_view_presets_orient_without_changing_zoom() {
        let mut rt = runtime();
        rt.camera.camera.target = glam::Vec3::new(1.0, 1.0, 1.0);
        rt.camera.camera.distance = 4.0;
        rt.set_view(ViewPreset::Front);
        finish_camera_animation(&mut rt);
        let pose = rt.camera.camera.pose();
        assert!(pose.yaw.abs() < 1.0e-3, "{pose:?}");
        assert!(pose.pitch.abs() < 1.0e-3, "{pose:?}");
        assert!((pose.distance - 4.0).abs() < 1.0e-3);

        rt.set_view(ViewPreset::Top);
        finish_camera_animation(&mut rt);
        assert!((rt.camera.camera.pose().pitch - 89.0_f32.to_radians()).abs() < 1.0e-3);
        rt.set_view(ViewPreset::Right);
        finish_camera_animation(&mut rt);
        assert!((rt.camera.camera.pose().yaw - std::f32::consts::FRAC_PI_2).abs() < 1.0e-3);
    }

    #[test]
    fn frame_selected_centres_the_selected_window() {
        let mut rt = runtime();
        let node = rt.add_window_2d("term", "Terminal", Vec2::new(1200.0, 800.0));
        rt.camera.camera.distance = 8.0;
        rt.select_node(Some(node));
        rt.frame_selected();
        finish_camera_animation(&mut rt);
        let cam = rt.camera.camera.position();
        let aabb = rt.scene.world_aabb(node, Some(cam)).unwrap();
        let centre = aabb.center();
        let target = rt.camera.camera.target;
        assert!((target - centre).length() < 0.2, "{target:?} {centre:?}");
        assert!(rt.camera.camera.distance < 8.0);
    }
}
