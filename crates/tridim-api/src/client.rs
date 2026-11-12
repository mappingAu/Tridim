//! Synchronous Rust client for the Tridim 3D layer protocol.

use std::collections::{BTreeSet, VecDeque};
use std::os::fd::RawFd;
use std::path::Path;

use thiserror::Error;

use crate::codec::{Connection, TransportError};
use crate::types::{
    ApiError, CameraPose, Capability, ClientMessage, DmabufFrame, ErrorCode, Hello,
    LayerDeclaration, LayerEvent, LayerId, LayerTransform, RequestId, ServerMessage, SessionId,
    Version, Welcome, PROTOCOL_MAJOR, PROTOCOL_MINOR,
};

#[derive(Clone, Debug)]
pub struct ClientOptions {
    pub client_name: String,
    pub client_version: String,
    pub capabilities: BTreeSet<Capability>,
    pub instance_key: Option<String>,
}

impl Default for ClientOptions {
    fn default() -> Self {
        use Capability::*;
        Self {
            client_name: "tridim-client".into(),
            client_version: env!("CARGO_PKG_VERSION").into(),
            capabilities: [
                SceneDescription,
                Dmabuf,
                ModelImport,
                CameraPose,
                Hover,
                Touch,
                Gesture,
                DragAndDrop,
            ]
            .into_iter()
            .collect(),
            instance_key: None,
        }
    }
}

impl ClientOptions {
    pub fn named(name: impl Into<String>) -> Self {
        Self {
            client_name: name.into(),
            ..Self::default()
        }
    }

    pub fn capability(mut self, capability: Capability) -> Self {
        self.capabilities.insert(capability);
        self
    }
}

#[derive(Debug, Error)]
pub enum ClientError {
    #[error(transparent)]
    Transport(#[from] TransportError),
    #[error("server rejected the request: {0}")]
    Server(#[from] ApiError),
    #[error("protocol violation: {0}")]
    Protocol(String),
    #[error("requested capability {0:?} was not granted by the server")]
    CapabilityDenied(Capability),
    #[error("connection closed by server: {0}")]
    Closed(String),
}

pub struct Client {
    conn: Connection,
    welcome: Welcome,
    next_request: RequestId,
    pending: VecDeque<ServerMessage>,
}

impl std::fmt::Debug for Client {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Client")
            .field("welcome", &self.welcome)
            .finish_non_exhaustive()
    }
}

impl Client {
    /// Connects and performs the version/capability handshake.
    pub fn connect(path: impl AsRef<Path>, options: ClientOptions) -> Result<Self, ClientError> {
        let mut conn = Connection::connect(path)?;
        let hello = Hello {
            client_name: options.client_name,
            client_version: options.client_version,
            protocol: Version {
                major: PROTOCOL_MAJOR,
                minor: PROTOCOL_MINOR,
            },
            capabilities: options.capabilities,
            instance_key: options.instance_key,
        };
        conn.send_client(&ClientMessage::Hello(hello))?;
        let (message, _fds) = conn.recv_server()?;
        let welcome = match message {
            ServerMessage::Welcome(w) => w,
            ServerMessage::Error { error, .. } => return Err(ClientError::Server(error)),
            other => {
                return Err(ClientError::Protocol(format!(
                    "expected welcome, got {}",
                    message_kind(&other)
                )))
            }
        };
        if welcome.protocol.major != PROTOCOL_MAJOR {
            return Err(ClientError::Protocol(format!(
                "server protocol {} is incompatible with client {}",
                welcome.protocol,
                Version {
                    major: PROTOCOL_MAJOR,
                    minor: PROTOCOL_MINOR
                }
            )));
        }
        if welcome.protocol.minor > PROTOCOL_MINOR {
            // The server advertises a newer minor than we know. The protocol
            // is additive within a major, so this is safe; unknown fields are
            // ignored and capabilities reveal actual features.
        }
        Ok(Self {
            conn,
            welcome,
            next_request: 1,
            pending: VecDeque::new(),
        })
    }

    pub fn set_read_timeout(
        &self,
        timeout: Option<std::time::Duration>,
    ) -> Result<(), ClientError> {
        self.conn
            .set_read_timeout(timeout)
            .map_err(TransportError::Io)?;
        Ok(())
    }

    pub fn welcome(&self) -> &Welcome {
        &self.welcome
    }

    pub fn session(&self) -> &SessionId {
        &self.welcome.session
    }

    pub fn has(&self, capability: Capability) -> bool {
        self.welcome.capabilities.contains(&capability)
    }

    pub fn require(&self, capability: Capability) -> Result<(), ClientError> {
        if self.has(capability) {
            Ok(())
        } else {
            Err(ClientError::CapabilityDenied(capability))
        }
    }

    fn next_request(&mut self) -> RequestId {
        let id = self.next_request;
        self.next_request = self.next_request.wrapping_add(1).max(1);
        id
    }

    fn send(&mut self, message: ClientMessage) -> Result<(), ClientError> {
        self.conn.send_client(&message)?;
        Ok(())
    }

    /// Creates a layer and waits for the server's assignment.
    pub fn create_layer(&mut self, declaration: LayerDeclaration) -> Result<LayerId, ClientError> {
        let request_id = self.next_request();
        self.send(ClientMessage::CreateLayer {
            request_id,
            declaration,
        })?;
        let mut deferred = Vec::new();
        loop {
            let message = self.next_raw_message()?;
            match message {
                ServerMessage::LayerCreated {
                    request_id: reply,
                    layer,
                    ..
                } if reply == request_id => {
                    self.pending.extend(deferred);
                    return Ok(layer);
                }
                ServerMessage::Error {
                    request_id: Some(reply),
                    error,
                } if reply == request_id => {
                    self.pending.extend(deferred);
                    return Err(ClientError::Server(error));
                }
                ServerMessage::Error { error, .. } => {
                    self.pending.extend(deferred);
                    return Err(ClientError::Server(error));
                }
                other => deferred.push(other),
            }
        }
    }

    pub fn update_layer(
        &mut self,
        layer: LayerId,
        declaration: LayerDeclaration,
        expected_revision: Option<u64>,
    ) -> Result<(), ClientError> {
        self.send(ClientMessage::UpdateLayer {
            layer,
            declaration,
            expected_revision,
        })
    }

    pub fn update_scene(
        &mut self,
        layer: LayerId,
        scene: crate::types::SceneDescription,
    ) -> Result<(), ClientError> {
        self.send(ClientMessage::UpdateScene { layer, scene })
    }

    pub fn set_transform(
        &mut self,
        layer: LayerId,
        transform: LayerTransform,
    ) -> Result<(), ClientError> {
        self.send(ClientMessage::SetTransform { layer, transform })
    }

    pub fn set_visible(
        &mut self,
        layer: LayerId,
        visible: bool,
        opacity: f32,
    ) -> Result<(), ClientError> {
        self.send(ClientMessage::SetVisible {
            layer,
            visible,
            opacity,
        })
    }

    /// Submits a DMA-BUF frame. The caller owns `fds` and must keep them alive
    /// until this returns; the kernel duplicates them for the receiver.
    pub fn submit_frame(
        &mut self,
        layer: LayerId,
        frame: DmabufFrame,
        fds: &[RawFd],
    ) -> Result<(), ClientError> {
        self.require(Capability::Dmabuf)?;
        let message = ClientMessage::SubmitFrame { layer, frame };
        self.conn.send_with_fds(&message, fds)?;
        Ok(())
    }

    pub fn set_input_policy(
        &mut self,
        layer: LayerId,
        input: crate::types::InputPolicy,
    ) -> Result<(), ClientError> {
        self.send(ClientMessage::SetInputPolicy { layer, input })
    }

    pub fn destroy_layer(&mut self, layer: LayerId) -> Result<(), ClientError> {
        self.send(ClientMessage::DestroyLayer { layer })
    }

    /// Requests the current camera for a focused layer. Requires CameraPose.
    pub fn camera(&mut self, layer: LayerId) -> Result<CameraPose, ClientError> {
        self.require(Capability::CameraPose)?;
        let request_id = self.next_request();
        self.send(ClientMessage::GetCamera { request_id, layer })?;
        let mut deferred = Vec::new();
        loop {
            let message = self.next_raw_message()?;
            match message {
                ServerMessage::Camera {
                    request_id: reply,
                    pose,
                    ..
                } if reply == request_id => {
                    self.pending.extend(deferred);
                    return Ok(pose);
                }
                ServerMessage::Error {
                    request_id: Some(reply),
                    error,
                } if reply == request_id => {
                    self.pending.extend(deferred);
                    return Err(ClientError::Server(error));
                }
                other => deferred.push(other),
            }
        }
    }

    pub fn dnd_response(
        &mut self,
        layer: LayerId,
        accepted: bool,
        action: crate::types::DndAction,
    ) -> Result<(), ClientError> {
        self.send(ClientMessage::DndResponse {
            layer,
            accepted,
            action,
        })
    }

    pub fn ping(&mut self, nonce: u64) -> Result<(), ClientError> {
        self.send(ClientMessage::Ping { nonce })
    }

    fn next_raw_message(&mut self) -> Result<ServerMessage, ClientError> {
        if let Some(message) = self.pending.pop_front() {
            return Ok(message);
        }
        let (message, _fds) = self.conn.recv_server()?;
        match message {
            ServerMessage::Bye { reason } => Err(ClientError::Closed(reason)),
            other => Ok(other),
        }
    }

    /// Returns the next protocol message, including previously queued events.
    pub fn recv_message(&mut self) -> Result<ServerMessage, ClientError> {
        self.next_raw_message()
    }

    /// Convenience: next layer event, deferring unrelated acks without
    /// re-queueing them ahead of themselves.
    pub fn next_event(&mut self) -> Result<(LayerId, LayerEvent), ClientError> {
        let mut deferred = Vec::new();
        loop {
            match self.next_raw_message()? {
                ServerMessage::Event { layer, event } => {
                    self.pending.extend(deferred);
                    return Ok((layer, event));
                }
                ServerMessage::Error { error, .. } => {
                    self.pending.extend(deferred);
                    return Err(ClientError::Server(error));
                }
                other => deferred.push(other),
            }
        }
    }

    pub fn close(mut self) -> Result<(), ClientError> {
        let _ = self.send(ClientMessage::Goodbye);
        self.conn.shutdown().map_err(TransportError::Io)?;
        Ok(())
    }
}

fn message_kind(message: &ServerMessage) -> &'static str {
    match message {
        ServerMessage::Welcome(_) => "welcome",
        ServerMessage::LayerCreated { .. } => "layer_created",
        ServerMessage::LayerUpdated { .. } => "layer_updated",
        ServerMessage::LayerDestroyed { .. } => "layer_destroyed",
        ServerMessage::Event { .. } => "event",
        ServerMessage::Camera { .. } => "camera",
        ServerMessage::Pong { .. } => "pong",
        ServerMessage::Error { .. } => "error",
        ServerMessage::Bye { .. } => "bye",
    }
}

/// Helper used by servers to construct a protocol error with the right code.
pub fn error(code: ErrorCode, message: impl Into<String>) -> ServerMessage {
    ServerMessage::Error {
        request_id: None,
        error: ApiError::new(code, message),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::codec::bind_session_socket;
    use crate::types::{
        Color, ContentSource, DmabufFrame, Geometry, LayerEvent, LayerEventKind, Material,
        SceneContent, SceneDescription, SceneNode, ServerMessage, Welcome, WorldConvention,
    };
    use std::os::fd::AsRawFd;
    use std::sync::mpsc;
    use std::thread;
    use std::time::Duration;

    fn welcome(caps: BTreeSet<Capability>) -> Welcome {
        Welcome {
            server_name: "tridim-test".into(),
            server_version: "0.1.0".into(),
            protocol: Version {
                major: PROTOCOL_MAJOR,
                minor: PROTOCOL_MINOR,
            },
            capabilities: caps,
            session: SessionId("test-session".into()),
            peer_uid: 1000,
            peer_gid: 1000,
            peer_pid: 1234,
            world: WorldConvention::default(),
            limits: Default::default(),
        }
    }

    fn scene() -> SceneDescription {
        SceneDescription {
            nodes: vec![SceneNode::mesh(
                "cube",
                Geometry::cube(0.4),
                Material::unlit(Color::rgb(0.2, 0.6, 1.0)),
            )],
            ..Default::default()
        }
    }

    #[test]
    fn handshake_create_event_destroy() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("session.sock");
        let listener = bind_session_socket(&path).unwrap();
        let (tx, rx) = mpsc::channel();
        let server = thread::spawn(move || {
            let mut conn = Connection::accept(&listener).unwrap();
            let (msg, _) = conn.recv_client().unwrap();
            assert!(matches!(msg, ClientMessage::Hello(_)));
            conn.send_server(&ServerMessage::Welcome(welcome(Capability::all())))
                .unwrap();
            let (msg, _) = conn.recv_client().unwrap();
            match msg {
                ClientMessage::CreateLayer {
                    request_id,
                    declaration,
                } => {
                    assert_eq!(declaration.name, "cube");
                    conn.send_server(&ServerMessage::LayerCreated {
                        request_id,
                        layer: LayerId(7),
                        revision: 1,
                        world_bounds: [-0.2, -0.2, -0.2, 0.2, 0.2, 0.2],
                    })
                    .unwrap();
                    conn.send_server(&ServerMessage::Event {
                        layer: LayerId(7),
                        event: LayerEvent {
                            sequence: 1,
                            time_us: 42,
                            kind: LayerEventKind::Focus {
                                focused: true,
                                reason: crate::types::FocusReason::Pointer,
                            },
                        },
                    })
                    .unwrap();
                }
                other => panic!("unexpected {other:?}"),
            }
            let (msg, _) = conn.recv_client().unwrap();
            assert!(matches!(
                msg,
                ClientMessage::DestroyLayer { layer: LayerId(7) }
            ));
            tx.send(()).unwrap();
        });

        let mut client = Client::connect(
            &path,
            ClientOptions::named("integration-test").capability(Capability::Dmabuf),
        )
        .unwrap();
        assert_eq!(client.session().0, "test-session");
        let layer = client
            .create_layer(LayerDeclaration::new("cube", ContentSource::Scene(scene())))
            .unwrap();
        assert_eq!(layer, LayerId(7));
        let (event_layer, event) = client.next_event().unwrap();
        assert_eq!(event_layer, layer);
        assert!(matches!(event.kind, LayerEventKind::Focus { .. }));
        client.destroy_layer(layer).unwrap();
        rx.recv_timeout(Duration::from_secs(2)).unwrap();
        server.join().unwrap();
    }

    #[test]
    fn submit_frame_passes_fds() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("session.sock");
        let listener = bind_session_socket(&path).unwrap();
        let server = thread::spawn(move || {
            let mut conn = Connection::accept(&listener).unwrap();
            let _ = conn.recv_client().unwrap();
            conn.send_server(&ServerMessage::Welcome(welcome(Capability::all())))
                .unwrap();
            let (msg, fds) = conn.recv_client().unwrap();
            assert!(matches!(msg, ClientMessage::SubmitFrame { .. }));
            assert_eq!(fds.len(), 1);
        });
        let mut client = Client::connect(&path, ClientOptions::default()).unwrap();
        let file = tempfile::tempfile().unwrap();
        let frame = DmabufFrame::rgba8888(64, 64, 256, 1);
        client
            .submit_frame(LayerId(1), frame, &[file.as_raw_fd()])
            .unwrap();
        server.join().unwrap();
    }

    #[test]
    fn incompatible_server_version_is_rejected() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("session.sock");
        let listener = bind_session_socket(&path).unwrap();
        let server = thread::spawn(move || {
            let mut conn = Connection::accept(&listener).unwrap();
            let _ = conn.recv_client().unwrap();
            let mut w = welcome(Capability::all());
            w.protocol.major = 2;
            conn.send_server(&ServerMessage::Welcome(w)).unwrap();
        });
        let err = Client::connect(&path, ClientOptions::default()).unwrap_err();
        assert!(err.to_string().contains("incompatible"), "{err}");
        server.join().unwrap();
    }

    #[test]
    fn scene_content_round_trips_json() {
        let layer = LayerDeclaration::new(
            "s",
            ContentSource::Scene(SceneDescription {
                nodes: vec![SceneNode::new(
                    "group",
                    SceneContent::Mesh {
                        geometry: Geometry::cube(0.2),
                        material: Material::pbr(Color::rgb(1.0, 0.4, 0.1)),
                    },
                )],
                ..Default::default()
            }),
        );
        let msg = ClientMessage::CreateLayer {
            request_id: 1,
            declaration: layer,
        };
        let json = serde_json::to_string(&msg).unwrap();
        let back: ClientMessage = serde_json::from_str(&json).unwrap();
        assert_eq!(msg, back);
    }
}
