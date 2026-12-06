//! Tridim headless reference compositor and software renderer.
pub mod ipc;
pub mod render;
pub mod runtime;

pub use ipc::{default_session_socket, HeadlessOptions, HeadlessServer, ServerError};
pub use render::{render, render_to_png, Image, RenderOptions};
pub use runtime::{
    A11yEntry, CreatedLayer, Effect, LayerRecord, PickChoice, Runtime, RuntimeError, RuntimeOutput,
    RuntimeSnapshot, ShellEvent, SurfaceEvent, SurfaceTexture, ViewPreset, WindowKind, WindowMeta,
    WindowSnapshot,
};
