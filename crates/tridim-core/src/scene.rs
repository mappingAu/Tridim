//! Validated 3D transform hierarchy for windows, layers and shell widgets.
//!
//! Invariants are enforced at mutation time where practical and re-checked by
//! [`SceneGraph::validate`]. A cycle can therefore not be introduced through
//! the public API; deserialised graphs are validated before use.
//!
//! # Conventions
//!
//! * world units are metres, +Y is up, -Z is the camera's forward direction;
//! * a 2D window is a quad in its local XY plane, facing local +Z;
//! * `anchor` selects the pivot inside the content, `(0,0)` is top-left and
//!   `(0.5,0.5)` (the default) is the centre;
//! * `Transform::translation` positions the pivot, not the geometric centre;
//! * billboarding replaces the node's world orientation but preserves its
//!   world pivot position and scale. Billboarded nodes are expected to be
//!   root-level or children of unrotated groups; see `Billboard`.

use std::collections::{BTreeMap, BTreeSet, HashMap};

use glam::{Mat3, Mat4, Quat, Vec2, Vec3};
use serde::{Deserialize, Serialize};
use thiserror::Error;

use crate::math::Aabb;

/// Stable identifier, local to one compositor session.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(transparent)]
pub struct NodeId(pub u64);

impl std::fmt::Display for NodeId {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "n{}", self.0)
    }
}

/// Translation, rotation and scale. Scale may be negative for mirrored
/// surfaces but no component may be zero.
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
pub struct Transform {
    pub translation: Vec3,
    pub rotation: Quat,
    pub scale: Vec3,
}

impl Default for Transform {
    fn default() -> Self {
        Self {
            translation: Vec3::ZERO,
            rotation: Quat::IDENTITY,
            scale: Vec3::ONE,
        }
    }
}

impl Transform {
    pub fn from_translation(translation: Vec3) -> Self {
        Self {
            translation,
            ..Self::default()
        }
    }

    pub fn new(translation: Vec3, rotation: Quat, scale: Vec3) -> Self {
        let rotation = if rotation.length_squared() > 1.0e-12 {
            rotation.normalize()
        } else {
            Quat::IDENTITY
        };
        Self {
            translation,
            rotation,
            scale,
        }
    }

    pub fn yaw_pitch(yaw: f32, pitch: f32) -> Self {
        Self {
            rotation: Quat::from_rotation_y(yaw) * Quat::from_rotation_x(pitch),
            ..Self::default()
        }
    }

    pub fn is_finite(&self) -> bool {
        self.translation.is_finite()
            && self.rotation.is_finite()
            && self.scale.is_finite()
            && self.rotation.length_squared() > 1.0e-12
    }

    pub fn is_invertible(&self) -> bool {
        self.is_finite()
            && self.scale.x.abs() > 1.0e-5
            && self.scale.y.abs() > 1.0e-5
            && self.scale.z.abs() > 1.0e-5
    }

    pub fn matrix(&self) -> Mat4 {
        Mat4::from_scale_rotation_translation(
            self.scale,
            self.rotation.normalize(),
            self.translation,
        )
    }

    /// Interpolates translation/scale linearly and rotation with slerp.
    pub fn lerp(a: &Self, b: &Self, t: f32) -> Self {
        let t = t.clamp(0.0, 1.0);
        Self {
            translation: a.translation.lerp(b.translation, t),
            rotation: a.rotation.normalize().slerp(b.rotation.normalize(), t),
            scale: a.scale.lerp(b.scale, t),
        }
    }
}

/// Normalised pivot inside a surface. Constructed values are always in
/// `[0, 1]²`; deserialised anchors are checked by `validate`.
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
pub struct Anchor {
    x: f32,
    y: f32,
}

impl Anchor {
    pub const CENTER: Self = Self { x: 0.5, y: 0.5 };
    pub const TOP_LEFT: Self = Self { x: 0.0, y: 0.0 };
    pub const BOTTOM_CENTER: Self = Self { x: 0.5, y: 1.0 };

    pub fn new(x: f32, y: f32) -> Result<Self, SceneError> {
        if !x.is_finite()
            || !y.is_finite()
            || !(0.0..=1.0).contains(&x)
            || !(0.0..=1.0).contains(&y)
        {
            return Err(SceneError::AnchorOutOfRange {
                x: if x.is_finite() { x } else { f32::NAN },
                y: if y.is_finite() { y } else { f32::NAN },
            });
        }
        Ok(Self { x, y })
    }

    pub fn x(self) -> f32 {
        self.x
    }

    pub fn y(self) -> f32 {
        self.y
    }

    pub fn is_valid(self) -> bool {
        (0.0..=1.0).contains(&self.x)
            && (0.0..=1.0).contains(&self.y)
            && self.x.is_finite()
            && self.y.is_finite()
    }
}

impl Default for Anchor {
    fn default() -> Self {
        Self::CENTER
    }
}

/// How a surface responds to camera motion.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Billboard {
    /// Fully author-controlled orientation.
    #[default]
    None,
    /// Rotate on all axes so the local +Z faces the camera.
    FaceCamera,
    /// Rotate only around world Y, keeping the surface upright.
    Cylindrical,
}

/// A 2D application window (or shell surface) embedded as a textured quad.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Surface2d {
    /// Physical content size in metres. Aspect ratio is preserved by the
    /// compositor when a client is resized.
    pub size: Vec2,
    /// Compositor-internal texture/buffer handle. Not exposed to other clients.
    pub buffer: u64,
    pub app_id: String,
    pub title: String,
    /// If false, touch is never delivered to the application.
    pub accepts_touch: bool,
    /// Whether the window has server-side decorations (the default for
    /// non-CSD clients).
    pub decorated: bool,
}

impl Surface2d {
    pub fn new(size: Vec2, app_id: impl Into<String>, title: impl Into<String>) -> Self {
        Self {
            size,
            buffer: 0,
            app_id: app_id.into(),
            title: title.into(),
            accepts_touch: true,
            decorated: true,
        }
    }

    pub fn half_extents(&self) -> Vec2 {
        self.size * 0.5
    }
}

/// A client-provided 3D layer. Geometry lives in the owning compositor's
/// content registry; the scene only keeps the bounds needed for culling,
/// picking and framing.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Layer3d {
    /// Half extents of the layer's local bounding box, metres.
    pub half_extents: Vec3,
    /// Stable client layer identifier (protocol-level).
    pub layer_id: u64,
    /// Human-readable name for diagnostics and accessibility.
    pub name: String,
}

/// A shell widget (panel, launcher, notification, lock-screen element).
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Widget {
    pub role: String,
    pub size: Vec2,
    /// Widgets may opt into 3D presentation and are then bounded by a box.
    pub depth: f32,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum NodeKind {
    Group,
    Surface2d(Surface2d),
    Layer3d(Layer3d),
    Widget(Widget),
}

impl NodeKind {
    pub fn is_renderable(&self) -> bool {
        !matches!(self, NodeKind::Group)
    }

    pub fn local_bounds(&self) -> (Vec3, Vec3) {
        match self {
            NodeKind::Group => (Vec3::ZERO, Vec3::ZERO),
            NodeKind::Surface2d(s) => (
                Vec3::new(-s.size.x * 0.5, -s.size.y * 0.5, 0.0),
                Vec3::new(s.size.x * 0.5, s.size.y * 0.5, 0.0),
            ),
            NodeKind::Layer3d(l) => (-l.half_extents, l.half_extents),
            NodeKind::Widget(w) => {
                let h = w.depth.max(0.001) * 0.5;
                (
                    Vec3::new(-w.size.x * 0.5, -w.size.y * 0.5, -h),
                    Vec3::new(w.size.x * 0.5, w.size.y * 0.5, h),
                )
            }
        }
    }

    pub fn size(&self) -> Option<Vec2> {
        match self {
            NodeKind::Surface2d(s) => Some(s.size),
            NodeKind::Widget(w) => Some(w.size),
            _ => None,
        }
    }

    pub fn display_name(&self) -> &str {
        match self {
            NodeKind::Group => "group",
            NodeKind::Surface2d(_) => "surface",
            NodeKind::Layer3d(_) => "layer",
            NodeKind::Widget(_) => "widget",
        }
    }
}

/// A scene node. Fields are public for ergonomic authoring, but structural
/// links (`parent`, `children`) should only be mutated through `SceneGraph`.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Node {
    pub id: NodeId,
    pub parent: Option<NodeId>,
    pub children: Vec<NodeId>,
    pub name: String,
    pub kind: NodeKind,
    pub transform: Transform,
    pub anchor: Anchor,
    pub billboard: Billboard,
    pub visible: bool,
    pub opacity: f32,
    /// Higher values win screen-space ties and are drawn later within the
    /// same depth bucket. Intended for shell UI, not for z-fighting windows.
    pub z_priority: i32,
    pub interactive: bool,
    /// Monotonic insertion sequence; makes sorting deterministic even when
    /// all geometric keys tie.
    pub order: u64,
}

impl Node {
    fn new(id: NodeId, kind: NodeKind, name: String, order: u64) -> Self {
        Self {
            id,
            parent: None,
            children: Vec::new(),
            name,
            kind,
            transform: Transform::default(),
            anchor: Anchor::CENTER,
            billboard: Billboard::None,
            visible: true,
            opacity: 1.0,
            z_priority: 0,
            interactive: true,
            order,
        }
    }

    /// Local-space pivot produced by the anchor.
    pub fn pivot(&self) -> Vec3 {
        match &self.kind {
            NodeKind::Group => Vec3::ZERO,
            NodeKind::Surface2d(s) => Vec3::new(
                (self.anchor.x() - 0.5) * s.size.x,
                (0.5 - self.anchor.y()) * s.size.y,
                0.0,
            ),
            NodeKind::Layer3d(l) => Vec3::new(
                (self.anchor.x() - 0.5) * l.half_extents.x * 2.0,
                (0.5 - self.anchor.y()) * l.half_extents.y * 2.0,
                0.0,
            ),
            NodeKind::Widget(w) => Vec3::new(
                (self.anchor.x() - 0.5) * w.size.x,
                (0.5 - self.anchor.y()) * w.size.y,
                0.0,
            ),
        }
    }

    pub fn local_matrix(&self) -> Mat4 {
        Mat4::from_translation(self.transform.translation)
            * Mat4::from_quat(self.transform.rotation.normalize())
            * Mat4::from_scale(self.transform.scale)
            * Mat4::from_translation(-self.pivot())
    }

    /// Local corners of the content box, including the anchor pivot (which is
    /// zero-thickness for 2D content).
    pub fn local_corners(&self) -> [Vec3; 8] {
        let (min, max) = self.kind.local_bounds();
        [
            Vec3::new(min.x, min.y, min.z),
            Vec3::new(max.x, min.y, min.z),
            Vec3::new(min.x, max.y, min.z),
            Vec3::new(max.x, max.y, min.z),
            Vec3::new(min.x, min.y, max.z),
            Vec3::new(max.x, min.y, max.z),
            Vec3::new(min.x, max.y, max.z),
            Vec3::new(max.x, max.y, max.z),
        ]
    }
}

#[derive(Debug, Error, Clone, PartialEq)]
pub enum SceneError {
    #[error("node {0} does not exist")]
    MissingNode(NodeId),
    #[error("parent {0} does not exist")]
    MissingParent(NodeId),
    #[error("child {0} does not exist")]
    MissingChild(NodeId),
    #[error("adding {child} under {parent} would create a cycle")]
    Cycle { parent: NodeId, child: NodeId },
    #[error("node {0} is already a child of another parent")]
    AlreadyParented(NodeId),
    #[error("node {node} has a non-finite or degenerate transform")]
    BadTransform { node: NodeId },
    #[error("node {node} has a non-invertible scale")]
    NonInvertible { node: NodeId },
    #[error("anchor ({x}, {y}) is outside [0,1]^2")]
    AnchorOutOfRange { x: f32, y: f32 },
    #[error("node {parent} lists {child} but {child} does not point back")]
    ChildParentMismatch { parent: NodeId, child: NodeId },
    #[error("node {0} is a root but is not listed in roots")]
    UnlistedRoot(NodeId),
    #[error("node {0} is listed as a child more than once")]
    DuplicateChild(NodeId),
    #[error("node {0} has no parent but is not a root")]
    Orphan(NodeId),
    #[error("opacity {0} is not in [0,1]")]
    OpacityOutOfRange(f32),
}

/// Owns the scene hierarchy. Deletion is subtree deletion; ids are never
/// reused within a session.
#[derive(Clone, Debug, Default)]
pub struct SceneGraph {
    nodes: BTreeMap<NodeId, Node>,
    roots: Vec<NodeId>,
    next_id: u64,
    next_order: u64,
}

impl SceneGraph {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn len(&self) -> usize {
        self.nodes.len()
    }

    pub fn is_empty(&self) -> bool {
        self.nodes.is_empty()
    }

    pub fn add_node(&mut self, kind: NodeKind, name: impl Into<String>) -> NodeId {
        let id = NodeId(self.next_id);
        self.next_id += 1;
        let order = self.next_order;
        self.next_order += 1;
        let node = Node::new(id, kind, name.into(), order);
        self.nodes.insert(id, node);
        self.roots.push(id);
        id
    }

    /// Adds a new node under `parent` in one step. Returns the child id.
    pub fn add_child(
        &mut self,
        parent: NodeId,
        kind: NodeKind,
        name: impl Into<String>,
    ) -> Result<NodeId, SceneError> {
        let child = self.add_node(kind, name);
        self.attach(parent, child)?;
        Ok(child)
    }

    pub fn get(&self, id: NodeId) -> Option<&Node> {
        self.nodes.get(&id)
    }

    pub fn get_mut(&mut self, id: NodeId) -> Option<&mut Node> {
        self.nodes.get_mut(&id)
    }

    pub fn roots(&self) -> &[NodeId] {
        &self.roots
    }

    pub fn nodes(&self) -> impl Iterator<Item = &Node> {
        self.nodes.values()
    }

    pub fn node_ids(&self) -> impl Iterator<Item = NodeId> + '_ {
        self.nodes.keys().copied()
    }

    pub fn is_ancestor(&self, ancestor: NodeId, node: NodeId) -> bool {
        let mut current = Some(node);
        while let Some(id) = current {
            if id == ancestor {
                return true;
            }
            current = self.nodes.get(&id).and_then(|n| n.parent);
        }
        false
    }

    /// Reparents an existing node, rejecting cycles.
    pub fn attach(&mut self, parent: NodeId, child: NodeId) -> Result<(), SceneError> {
        if !self.nodes.contains_key(&parent) {
            return Err(SceneError::MissingParent(parent));
        }
        if !self.nodes.contains_key(&child) {
            return Err(SceneError::MissingChild(child));
        }
        if parent == child || self.is_ancestor(child, parent) {
            return Err(SceneError::Cycle { parent, child });
        }
        let old_parent = self.nodes[&child].parent;
        if old_parent == Some(parent) {
            return Ok(());
        }
        if let Some(old) = old_parent {
            if let Some(node) = self.nodes.get_mut(&old) {
                node.children.retain(|c| *c != child);
            }
        } else {
            self.roots.retain(|c| *c != child);
        }
        self.nodes
            .get_mut(&parent)
            .expect("checked above")
            .children
            .push(child);
        self.nodes.get_mut(&child).expect("checked above").parent = Some(parent);
        Ok(())
    }

    /// Moves a node back to the root list.
    pub fn detach(&mut self, child: NodeId) -> Result<(), SceneError> {
        let node = self
            .nodes
            .get(&child)
            .ok_or(SceneError::MissingNode(child))?;
        if let Some(old) = node.parent {
            if let Some(parent) = self.nodes.get_mut(&old) {
                parent.children.retain(|c| *c != child);
            }
            self.nodes.get_mut(&child).expect("eixsts").parent = None;
            if !self.roots.contains(&child) {
                self.roots.push(child);
            }
        }
        Ok(())
    }

    /// Removes a node and all descendants. Any externally held ids become
    /// invalid; callers must treat `MissingNode` as "already gone".
    pub fn remove_subtree(&mut self, id: NodeId) -> Result<Vec<NodeId>, SceneError> {
        let node = self.nodes.get(&id).ok_or(SceneError::MissingNode(id))?;
        let parent = node.parent;
        let mut stack = vec![id];
        let mut removed = Vec::new();
        while let Some(current) = stack.pop() {
            if let Some(n) = self.nodes.remove(&current) {
                stack.extend(n.children.iter().copied());
                removed.push(current);
            }
        }
        if let Some(parent) = parent {
            if let Some(p) = self.nodes.get_mut(&parent) {
                p.children.retain(|c| *c != id);
            }
        } else {
            self.roots.retain(|c| *c != id);
        }
        Ok(removed)
    }

    /// World transform including optional billboard resolution relative to
    /// `camera_pos`.
    pub fn world_matrix(&self, id: NodeId, camera_pos: Option<Vec3>) -> Option<Mat4> {
        let mut cache = HashMap::new();
        self.world_matrix_cached(id, camera_pos, &mut cache)
    }

    fn world_matrix_cached(
        &self,
        id: NodeId,
        camera_pos: Option<Vec3>,
        cache: &mut HashMap<NodeId, Mat4>,
    ) -> Option<Mat4> {
        if let Some(m) = cache.get(&id) {
            return Some(*m);
        }
        let node = self.nodes.get(&id)?;
        let parent = match node.parent {
            Some(p) => self.world_matrix_cached(p, camera_pos, cache)?,
            None => Mat4::IDENTITY,
        };
        let m = if node.billboard != Billboard::None {
            match camera_pos {
                Some(camera) => {
                    let pivot_world = parent.transform_point3(node.transform.translation);
                    let rotation = billboard_rotation(
                        pivot_world,
                        camera,
                        node.billboard == Billboard::Cylindrical,
                    );
                    Mat4::from_translation(pivot_world)
                        * Mat4::from_quat(rotation)
                        * Mat4::from_scale(node.transform.scale)
                        * Mat4::from_translation(-node.pivot())
                }
                None => parent * node.local_matrix(),
            }
        } else {
            parent * node.local_matrix()
        };
        cache.insert(id, m);
        Some(m)
    }

    pub fn world_position(&self, id: NodeId, camera_pos: Option<Vec3>) -> Option<Vec3> {
        self.world_matrix(id, camera_pos)
            .map(|m| m.transform_point3(Vec3::ZERO))
    }

    /// World-space AABB of a node's own content; groups include descendants.
    pub fn world_aabb(&self, id: NodeId, camera_pos: Option<Vec3>) -> Option<Aabb> {
        let node = self.nodes.get(&id)?;
        let world = self.world_matrix(id, camera_pos)?;
        let mut aabb = if node.kind.is_renderable() {
            aabb_of_corners(&node.local_corners(), world)
        } else {
            Aabb::new(Vec3::splat(f32::INFINITY), Vec3::splat(f32::NEG_INFINITY))
        };
        for child in &node.children {
            if let Some(child_box) = self.world_aabb(*child, camera_pos) {
                aabb = aabb.union(child_box);
            }
        }
        aabb.is_finite().then_some(aabb)
    }

    /// Draw order: far-to-near with deterministic tie breaking. Hidden nodes
    /// are omitted. Only renderable nodes are returned.
    pub fn depth_sorted(&self, camera_pos: Vec3, view_dir: Vec3) -> Vec<NodeId> {
        let forward = view_dir.try_normalize().unwrap_or(Vec3::NEG_Z);
        let mut entries: Vec<(NodeId, f32, i32, u64)> = self
            .nodes
            .values()
            .filter(|n| n.visible && n.kind.is_renderable())
            .filter_map(|n| {
                let m = self.world_matrix(n.id, Some(camera_pos))?;
                let c = m.transform_point3(Vec3::ZERO);
                let depth = (c - camera_pos).dot(forward);
                (depth > 0.0).then_some((n.id, depth, n.z_priority, n.order))
            })
            .collect();
        // Farthest first. For identical depth, lower-priority shell UI is
        // painted first; insertion order breaks the remaining ties.
        entries.sort_by(|a, b| {
            b.1.partial_cmp(&a.1)
                .unwrap_or(std::cmp::Ordering::Equal)
                .then(a.2.cmp(&b.2))
                .then(a.3.cmp(&b.3))
        });
        entries.into_iter().map(|e| e.0).collect()
    }

    /// Structural and numeric invariant check. This is intentionally O(n)
    /// and is used by tests, config reload and debug builds.
    pub fn validate(&self) -> Result<(), Vec<SceneError>> {
        let mut errors = Vec::new();
        let mut listed_children: BTreeSet<NodeId> = BTreeSet::new();
        let mut roots_seen = BTreeSet::new();

        for id in &self.roots {
            if !roots_seen.insert(*id) {
                errors.push(SceneError::DuplicateChild(*id));
            }
            match self.nodes.get(id) {
                Some(n) if n.parent.is_some() => {
                    errors.push(SceneError::ChildParentMismatch {
                        parent: n.parent.unwrap(),
                        child: *id,
                    });
                }
                Some(_) => {}
                None => errors.push(SceneError::UnlistedRoot(*id)),
            }
        }

        for node in self.nodes.values() {
            if !node.anchor.is_valid() {
                errors.push(SceneError::AnchorOutOfRange {
                    x: node.anchor.x(),
                    y: node.anchor.y(),
                });
            }
            if !node.transform.is_finite() {
                errors.push(SceneError::BadTransform { node: node.id });
            } else if !node.transform.is_invertible() {
                errors.push(SceneError::NonInvertible { node: node.id });
            }
            if !(0.0..=1.0).contains(&node.opacity) || !node.opacity.is_finite() {
                errors.push(SceneError::OpacityOutOfRange(node.opacity));
            }
            match node.parent {
                None => {
                    if !self.roots.contains(&node.id) {
                        errors.push(SceneError::UnlistedRoot(node.id));
                    }
                }
                Some(parent_id) => match self.nodes.get(&parent_id) {
                    None => errors.push(SceneError::MissingParent(parent_id)),
                    Some(parent) => {
                        if !parent.children.contains(&node.id) {
                            errors.push(SceneError::ChildParentMismatch {
                                parent: parent_id,
                                child: node.id,
                            });
                        }
                    }
                },
            }
            for child in &node.children {
                if !listed_children.insert(*child) {
                    errors.push(SceneError::DuplicateChild(*child));
                }
                match self.nodes.get(child) {
                    None => errors.push(SceneError::MissingChild(*child)),
                    Some(c) if c.parent != Some(node.id) => {
                        errors.push(SceneError::ChildParentMismatch {
                            parent: node.id,
                            child: *child,
                        });
                    }
                    _ => {}
                }
            }
        }

        // Cycle detection independent of parent back-links.
        let mut color: HashMap<NodeId, u8> = HashMap::new();
        for id in self.nodes.keys().copied() {
            if let Err(cycle) = self.dfs_cycle(id, &mut color) {
                errors.push(SceneError::Cycle {
                    parent: cycle,
                    child: id,
                });
                break;
            }
        }
        if errors.is_empty() {
            Ok(())
        } else {
            errors.sort_by_key(|e| format!("{e}"));
            errors.dedup();
            Err(errors)
        }
    }

    fn dfs_cycle(&self, id: NodeId, color: &mut HashMap<NodeId, u8>) -> Result<(), NodeId> {
        match color.get(&id).copied().unwrap_or(0) {
            1 => return Err(id),
            2 => return Ok(()),
            _ => {}
        }
        color.insert(id, 1);
        if let Some(node) = self.nodes.get(&id) {
            for child in &node.children {
                self.dfs_cycle(*child, color)?;
            }
        }
        color.insert(id, 2);
        Ok(())
    }

    /// Screen-space rectangles for accessibility tooling.
    pub fn projected_rect(
        &self,
        id: NodeId,
        view_proj: Mat4,
        viewport: Vec2,
        camera_pos: Option<Vec3>,
    ) -> Option<(Vec2, Vec2)> {
        let node = self.nodes.get(&id)?;
        let (min, max) = node.kind.local_bounds();
        if (min - max).length_squared() < 1.0e-12 {
            return None;
        }
        let world = self.world_matrix(id, camera_pos)?;
        let corners = [
            Vec3::new(min.x, min.y, 0.0),
            Vec3::new(max.x, min.y, 0.0),
            Vec3::new(max.x, max.y, 0.0),
            Vec3::new(min.x, max.y, 0.0),
        ];
        let mut lo = Vec2::splat(f32::INFINITY);
        let mut hi = Vec2::splat(f32::NEG_INFINITY);
        for c in corners {
            let p = crate::math::project_point(world.transform_point3(c), view_proj, viewport)?;
            lo = lo.min(p);
            hi = hi.max(p);
        }
        Some((lo, hi))
    }
}

/// Builds the rotation that makes local +Z point at `camera`.
fn billboard_rotation(position: Vec3, camera: Vec3, cylindrical: bool) -> Quat {
    let mut dir = camera - position;
    if cylindrical {
        dir.y = 0.0;
    }
    let dir = match dir.try_normalize() {
        Some(d) => d,
        None => return Quat::IDENTITY,
    };
    let reference_up = if dir.cross(Vec3::Y).length_squared() < 1.0e-6 {
        Vec3::Z
    } else {
        Vec3::Y
    };
    let right = reference_up.cross(dir).normalize();
    let up = dir.cross(right).normalize();
    let m = Mat3::from_cols(right, up, dir);
    Quat::from_mat3(&m)
}

fn aabb_of_corners(corners: &[Vec3; 8], world: Mat4) -> Aabb {
    let mut min = Vec3::splat(f32::INFINITY);
    let mut max = Vec3::splat(f32::NEG_INFINITY);
    for c in corners {
        let p = world.transform_point3(*c);
        min = min.min(p);
        max = max.max(p);
    }
    Aabb::new(min, max)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::f32::consts::FRAC_PI_2;

    fn quad(size: Vec2, app: &str) -> NodeKind {
        NodeKind::Surface2d(Surface2d::new(size, app, app))
    }

    #[test]
    fn parent_child_and_cycle_rules() {
        let mut g = SceneGraph::new();
        let a = g.add_node(NodeKind::Group, "a");
        let b = g.add_child(a, NodeKind::Group, "b").unwrap();
        let c = g.add_child(b, NodeKind::Group, "c").unwrap();
        assert!(g.attach(c, a).is_err());
        // Re-parenting c under its existing ancestor a is not a cycle.
        g.attach(a, c).unwrap();
        g.validate().unwrap();
        // c was re-parented to a, so removing b removes only b.
        let removed = g.remove_subtree(b).unwrap();
        assert_eq!(removed.len(), 1);
        assert_eq!(g.len(), 2);
        assert!(g.get(c).is_some());
        g.validate().unwrap();
        g.remove_subtree(a).unwrap();
        assert!(g.is_empty());
    }

    #[test]
    fn world_transform_of_children() {
        let mut g = SceneGraph::new();
        let root = g.add_node(NodeKind::Group, "root");
        g.get_mut(root).unwrap().transform = Transform::from_translation(Vec3::new(1.0, 0.0, 0.0));
        let child = g
            .add_child(root, quad(Vec2::new(2.0, 1.0), "term"), "win")
            .unwrap();
        g.get_mut(child).unwrap().transform = Transform::from_translation(Vec3::new(0.0, 0.5, 0.0));
        let p = g.world_position(child, None).unwrap();
        assert_eq!(p, Vec3::new(1.0, 0.5, 0.0));
        let world = g.world_matrix(child, None).unwrap();
        assert_eq!(
            world.transform_point3(Vec3::new(-1.0, 0.5, 0.0)),
            Vec3::new(0.0, 1.0, 0.0)
        );
    }

    #[test]
    fn anchor_moves_pivot_not_geometry() {
        let mut g = SceneGraph::new();
        let id = g.add_node(quad(Vec2::new(2.0, 1.0), "x"), "w");
        let n = g.get_mut(id).unwrap();
        n.anchor = Anchor::TOP_LEFT;
        n.transform = Transform::from_translation(Vec3::new(3.0, 2.0, 0.0));
        let m = g.world_matrix(id, None).unwrap();
        // The top-left corner of the quad is the node origin.
        assert_eq!(
            m.transform_point3(Vec3::new(-1.0, 0.5, 0.0)),
            Vec3::new(3.0, 2.0, 0.0)
        );
        assert_eq!(m.transform_point3(Vec3::ZERO), Vec3::new(4.0, 1.5, 0.0));
    }

    #[test]
    fn billboard_faces_camera() {
        let mut g = SceneGraph::new();
        let id = g.add_node(quad(Vec2::new(1.0, 1.0), "x"), "w");
        g.get_mut(id).unwrap().billboard = Billboard::Cylindrical;
        g.get_mut(id).unwrap().transform = Transform::from_translation(Vec3::new(0.0, 0.0, 0.0));
        let camera = Vec3::new(0.0, 0.0, 3.0);
        let m = g.world_matrix(id, Some(camera)).unwrap();
        assert!((m.transform_vector3(Vec3::Z) - Vec3::Z).length() < 1e-5);
        let camera2 = Vec3::new(3.0, 2.0, 3.0);
        let m2 = g.world_matrix(id, Some(camera2)).unwrap();
        // Cylindrical uprights ignore the Y difference, but face the camera in XZ.
        let n = m2.transform_vector3(Vec3::Z);
        assert!((n.y).abs() < 1e-5);
        assert!((n.x - 0.707).abs() < 0.01);
    }

    #[test]
    fn depth_sort_is_deterministic() {
        let mut g = SceneGraph::new();
        for i in 0..20 {
            let id = g.add_node(quad(Vec2::ONE, "x"), format!("w{i}"));
            g.get_mut(id).unwrap().transform.translation.z = -(i as f32);
        }
        let a = g.depth_sorted(Vec3::new(0.0, 0.0, 2.0), Vec3::NEG_Z);
        let b = g.depth_sorted(Vec3::new(0.0, 0.0, 2.0), Vec3::NEG_Z);
        assert_eq!(a, b);
        assert_eq!(a.len(), 20);
    }

    #[test]
    fn invalid_anchor_is_rejected_at_construction() {
        assert!(Anchor::new(-0.1, 0.5).is_err());
        assert!(Anchor::new(f32::NAN, 0.5).is_err());
        assert!(Anchor::new(1.0, 1.0).is_ok());
    }

    #[test]
    fn rotation_quarter_turn() {
        let mut g = SceneGraph::new();
        let id = g.add_node(quad(Vec2::new(2.0, 1.0), "x"), "w");
        g.get_mut(id).unwrap().transform =
            Transform::new(Vec3::ZERO, Quat::from_rotation_y(FRAC_PI_2), Vec3::ONE);
        let m = g.world_matrix(id, None).unwrap();
        assert!(
            (m.transform_point3(Vec3::new(1.0, 0.0, 0.0)) - Vec3::new(0.0, 0.0, -1.0)).length()
                < 1e-5
        );
    }
}
