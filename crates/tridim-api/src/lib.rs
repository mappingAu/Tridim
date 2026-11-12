//! Tridim's stable 3D layer API: protocol types, Unix-socket transport and a
//! synchronous Rust client. The normative prose specification lives in
//! `docs/02-api-spec.md`; this crate is the executable definition.

pub mod client;
pub mod codec;
pub mod types;

pub use client::{Client, ClientError, ClientOptions};
pub use codec::{
    bind_session_socket, peer_credentials, read_frame, write_frame, Connection, PeerCredentials,
    TransportError,
};
pub use types::*;
