//! Real Wayland client frontend for Tridim.
//!
//! The host accepts ordinary xdg-shell/SHM clients and turns each toplevel
//! into a Tridim surface plane with a copied RGBA texture. It routes keyboard,
//! pointer and touch through Smithay's seat. This is the protocol half of
//! TD-001; a nested/DRM presenter consumes the same runtime.
pub mod error;
pub mod host;

pub use error::WaylandError;
pub use host::{WaylandHost, WaylandHostOptions};
