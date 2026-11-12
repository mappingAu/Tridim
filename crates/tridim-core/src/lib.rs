//! Tridim's platform-independent spatial window-manager core.
//!
//! The crate deliberately knows nothing about Wayland, DRM or a GPU. It owns
//! the parts that must be testable without a display:
//!
//! * a validated transform hierarchy for 3D surfaces and layers,
//! * an orbit camera with inertia, fly-to and overview framing,
//! * built-in 3D layouts, snapping and direct-manipulation helpers,
//! * screen-space ray picking with explicit depth-ambiguity policy,
//! * a unified pointer/touch/stylus gesture recognizer.
//!
//! Coordinates are right-handed, metres, +Y up, and planes face +Z in local
//! space. Screen space is pixels with a top-left origin. See `docs/` for the
//! normative conventions.

pub mod camera;
pub mod gizmo;
pub mod input;
pub mod layout;
pub mod math;
pub mod picking;
pub mod scene;
pub mod snap;

pub use camera::{Camera, CameraController, CameraPose, Easing, Viewport};
pub use input::{
    Action, GestureBinding, GestureKind, GestureMap, InputEngine, InputEvent, InputOutcome,
    InteractionMode, Modifiers, PointerButton, Target, TouchContact, TouchPhase,
};
pub use layout::{Layout, LayoutItem, Placement};
pub use math::{Ray, WORLD_UP};
pub use picking::{pick, Hit, PickPolicy, PickRequest, PickResult};
pub use scene::{
    Anchor, Billboard, Layer3d, Node, NodeId, NodeKind, SceneError, SceneGraph, Surface2d,
    Transform,
};
