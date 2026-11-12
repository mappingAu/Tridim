//! Headless IPC server exposing the 3D layer protocol.
//!
//! The server is transport-only: it authenticates peers, negotiates
//! capabilities, maps protocol DTOs to [`Runtime`] operations and routes
//! [`Effect`]s back to the owning client. A future Wayland backend will call
//! the same runtime methods from the compositor thread; the protocol server
//! can then live in a dedicated thread without changing this boundary.

use std::collections::{BTreeSet, HashMap};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::mpsc::{self, Sender};
use std::sync::{Arc, Mutex};
use std::thread::{self, JoinHandle};
use std::time::Duration;

use thiserror::Error;

use tridim_api::codec::{bind_session_socket, write_frame, Connection, TransportError};
use tridim_api::types::{
    ApiError, Capability, ClientMessage, ErrorCode, Hello, LayerId, Limits, ServerMessage,
    SessionId, Welcome, WorldConvention, PROTOCOL_MAJOR, PROTOCOL_MINOR,
};
use tridim_core::scene::NodeId;

use crate::runtime::{Effect, Runtime, RuntimeError};

#[derive(Clone, Debug)]
pub struct HeadlessOptions {
    pub allow_overlay: bool,
    pub allow_pointer_lock: bool,
    /// Test/demo hook: after a layer is created, synthesize one centre tap and
    /// deliver the resulting focus/touch events. Disabled by default.
    pub probe_layers: bool,
    /// Filesystem allow-list for model import. Relative paths are resolved
    /// against this directory and `..` is rejected.
    pub asset_dir: PathBuf,
}

impl Default for HeadlessOptions {
    fn default() -> Self {
        Self {
            allow_overlay: false,
            allow_pointer_lock: false,
            probe_layers: false,
            asset_dir: PathBuf::from("/usr/share/tridim/assets"),
        }
    }
}

#[derive(Debug, Error)]
pub enum ServerError {
    #[error("socket error: {0}")]
    Io(#[from] std::io::Error),
    #[error("transport error: {0}")]
    Transport(#[from] TransportError),
    #[error("server has no address")]
    NoAddress,
}

struct Hub {
    tablet: Mutex<HashMap<LayerId, Sender<ServerMessage>>>,
}

impl Hub {
    fn new() -> Self {
        Self {
            tablet: Mutex::new(HashMap::new()),
        }
    }

    fn register(&self, layer: LayerId, tx: Sender<ServerMessage>) {
        self.tablet.lock().unwrap().insert(layer, tx);
    }

    fn unregister(&self, layer: LayerId) {
        self.tablet.lock().unwrap().remove(&layer);
    }

    fn send(&self, layer: LayerId, message: ServerMessage) {
        if let Some(tx) = self.tablet.lock().unwrap().get(&layer) {
            let _ = tx.send(message);
        }
    }
}

/// A running headless compositor socket. Dropping it stops accepting new
/// clients and removes the socket file. Existing client threads finish on
/// their own; the process exits when the last handle is dropped.
pub struct HeadlessServer {
    path: PathBuf,
    stop: Arc<AtomicBool>,
    accept_thread: Option<JoinHandle<()>>,
    rt: Arc<Mutex<Runtime>>,
}

impl HeadlessServer {
    pub fn start(
        runtime: Runtime,
        path: impl AsRef<Path>,
        options: HeadlessOptions,
    ) -> Result<Self, ServerError> {
        Self::start_shared(Arc::new(Mutex::new(runtime)), path, options)
    }

    /// Starts against an already shared runtime. The Wayland frontend and the
    /// 3D layer broker must operate on the same scene; this is the integration
    /// point used by `tridim run`.
    pub fn start_shared(
        rt: Arc<Mutex<Runtime>>,
        path: impl AsRef<Path>,
        options: HeadlessOptions,
    ) -> Result<Self, ServerError> {
        let path = path.as_ref().to_path_buf();
        let listener = bind_session_socket(&path)?;
        listener.set_nonblocking(true)?;
        let hub = Arc::new(Hub::new());
        let stop = Arc::new(AtomicBool::new(false));
        let client_counter = Arc::new(AtomicU64::new(1));
        let session = SessionId(format!("headless-{}", std::process::id()));
        let opts = options.clone();
        let accept_stop = stop.clone();
        let accept_rt = rt.clone();
        let accept_hub = hub.clone();
        let accept_count = client_counter.clone();
        let accept_session = session.clone();
        let accept_thread = thread::Builder::new()
            .name("tridim-ipc-accept".into())
            .spawn(move || {
                while !accept_stop.load(Ordering::Relaxed) {
                    match listener.accept() {
                        Ok((stream, _)) => {
                            let client_id = accept_count.fetch_add(1, Ordering::Relaxed);
                            let rt = accept_rt.clone();
                            let hub = accept_hub.clone();
                            let opts = opts.clone();
                            let session = accept_session.clone();
                            let _ = thread::Builder::new()
                                .name(format!("tridim-client-{client_id}"))
                                .spawn(move || {
                                    if let Ok(conn) = Connection::from_stream(stream) {
                                        let _ = handle_client(
                                            conn, client_id, &rt, &hub, &opts, session,
                                        );
                                    }
                                });
                        }
                        Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => {
                            thread::sleep(Duration::from_millis(10));
                        }
                        Err(_) => break,
                    }
                }
            })?;
        Ok(Self {
            path,
            stop,
            accept_thread: Some(accept_thread),
            rt,
        })
    }

    pub fn path(&self) -> &Path {
        &self.path
    }

    pub fn runtime(&self) -> Arc<Mutex<Runtime>> {
        self.rt.clone()
    }
}

impl Drop for HeadlessServer {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
        if let Some(handle) = self.accept_thread.take() {
            let _ = handle.join();
        }
        let _ = std::fs::remove_file(&self.path);
    }
}

fn handle_client(
    mut conn: Connection,
    client_id: u64,
    runtime: &Arc<Mutex<Runtime>>,
    hub: &Arc<Hub>,
    options: &HeadlessOptions,
    session: SessionId,
) -> Result<(), ServerError> {
    let (hello_msg, _fds) = conn.recv_client()?;
    let hello = match hello_msg {
        ClientMessage::Hello(hello) => hello,
        _ => {
            conn.send_server(&ServerMessage::Error {
                request_id: None,
                error: ApiError::new(ErrorCode::NotHello, "first message must be hello"),
            })?;
            return Ok(());
        }
    };
    if hello.protocol.major != PROTOCOL_MAJOR || hello.protocol.minor > PROTOCOL_MINOR {
        conn.send_server(&ServerMessage::Error {
            request_id: None,
            error: ApiError::new(
                ErrorCode::BadVersion,
                format!(
                    "client protocol {} is not compatible with server {}.{}",
                    hello.protocol, PROTOCOL_MAJOR, PROTOCOL_MINOR
                ),
            )
            .with_help("speak protocol 1.x with x <= 0"),
        })?;
        return Ok(());
    }
    let granted = negotiate(&hello, options);
    let peer = conn.peer();
    let welcome = Welcome {
        server_name: "tridim-headless".into(),
        server_version: env!("CARGO_PKG_VERSION").into(),
        protocol: tridim_api::types::Version {
            major: PROTOCOL_MAJOR,
            minor: PROTOCOL_MINOR,
        },
        capabilities: granted.clone(),
        session,
        peer_uid: peer.uid,
        peer_gid: peer.gid,
        peer_pid: peer.pid,
        world: WorldConvention::default(),
        limits: Limits::default(),
    };
    conn.send_server(&ServerMessage::Welcome(welcome))?;

    let (tx, rx) = mpsc::channel::<ServerMessage>();
    let write_stream = conn.raw().try_clone()?;
    let writer = thread::Builder::new()
        .name(format!("tridim-client-{client_id}-writer"))
        .spawn(move || {
            let mut stream = write_stream;
            while let Ok(message) = rx.recv() {
                let Ok(bytes) = serde_json::to_vec(&message) else {
                    break;
                };
                if write_frame(&mut stream, &bytes, &[]).is_err() {
                    break;
                }
            }
        })
        .ok();

    let mut owned: BTreeSet<LayerId> = BTreeSet::new();
    let result = loop {
        match conn.recv_client() {
            Ok((message, fds)) => {
                if let Err(e) = handle_message(
                    message, fds, client_id, runtime, hub, &tx, &granted, options, &mut owned,
                ) {
                    let _ = tx.send(ServerMessage::Error {
                        request_id: None,
                        error: e,
                    });
                }
            }
            Err(_) => break Ok(()),
        }
    };

    for layer in owned {
        hub.unregister(layer);
        if let Ok(mut rt) = runtime.lock() {
            let _ = rt.destroy_layer(layer);
        }
    }
    drop(tx);
    if let Some(writer) = writer {
        let _ = writer.join();
    }
    result
}

#[allow(clippy::too_many_arguments)]
fn handle_message(
    message: ClientMessage,
    fds: Vec<std::os::fd::OwnedFd>,
    client_id: u64,
    runtime: &Arc<Mutex<Runtime>>,
    hub: &Arc<Hub>,
    tx: &Sender<ServerMessage>,
    granted: &BTreeSet<Capability>,
    options: &HeadlessOptions,
    owned: &mut BTreeSet<LayerId>,
) -> Result<(), ApiError> {
    match message {
        ClientMessage::Hello(_) => Err(ApiError::new(
            ErrorCode::InvalidState,
            "hello may only be sent once",
        )),
        ClientMessage::CreateLayer {
            request_id,
            declaration,
        } => {
            validate_security(&declaration, granted, options)?;
            if matches!(
                declaration.content,
                tridim_api::types::ContentSource::Dmabuf(_)
            ) && !granted.contains(&Capability::Dmabuf)
            {
                return Err(ApiError::new(
                    ErrorCode::CapabilityDenied,
                    "dmabuf capability not granted",
                ));
            }
            let mut rt = runtime
                .lock()
                .map_err(|_| ApiError::new(ErrorCode::Internal, "runtime poisoned"))?;
            let mut created = rt
                .add_layer(declaration, Some(client_id))
                .map_err(runtime_error)?;
            // If the declaration carries an initial DMA-BUF, install its fds.
            let initial_frame =
                rt.layer(created.layer)
                    .and_then(|r| match &r.declaration.content {
                        tridim_api::types::ContentSource::Dmabuf(frame) => Some(frame.clone()),
                        _ => None,
                    });
            if let Some(frame) = initial_frame {
                if fds.len() != frame.fd_count as usize {
                    let _ = rt.destroy_layer(created.layer);
                    return Err(ApiError::new(
                        ErrorCode::DmabufRejected,
                        format!(
                            "initial frame expects {} fds, got {}",
                            frame.fd_count,
                            fds.len()
                        ),
                    ));
                }
                created.revision = rt
                    .submit_frame(created.layer, frame, fds)
                    .map_err(runtime_error)?;
            }
            drop(rt);
            owned.insert(created.layer);
            hub.register(created.layer, tx.clone());
            tx.send(ServerMessage::LayerCreated {
                request_id,
                layer: created.layer,
                revision: created.revision,
                world_bounds: created.world_bounds,
            })
            .ok();
            if options.probe_layers {
                let effects = probe_layer(runtime, created.layer);
                dispatch_effects(effects, hub);
            }
            Ok(())
        }
        ClientMessage::UpdateLayer {
            layer,
            declaration,
            expected_revision,
        } => {
            ensure_owned(owned, layer)?;
            validate_security(&declaration, granted, options)?;
            let mut rt = runtime
                .lock()
                .map_err(|_| ApiError::new(ErrorCode::Internal, "runtime poisoned"))?;
            if let Some(expected) = expected_revision {
                let current = rt.layer(layer).map(|r| r.revision).unwrap_or(0);
                if current != expected {
                    return Err(ApiError::new(
                        ErrorCode::RevisionConflict,
                        format!("layer revision is {current}, expected {expected}"),
                    )
                    .with_detail(serde_json::json!({ "current_revision": current })));
                }
            }
            let revision = rt.update_layer(layer, declaration).map_err(runtime_error)?;
            drop(rt);
            tx.send(ServerMessage::LayerUpdated { layer, revision })
                .ok();
            Ok(())
        }
        ClientMessage::SubmitFrame { layer, frame } => {
            ensure_owned(owned, layer)?;
            if !granted.contains(&Capability::Dmabuf) {
                return Err(ApiError::new(
                    ErrorCode::CapabilityDenied,
                    "dmabuf capability not granted",
                ));
            }
            if fds.len() != frame.fd_count as usize {
                return Err(ApiError::new(
                    ErrorCode::DmabufRejected,
                    format!(
                        "descriptor expects {} fds, got {}",
                        frame.fd_count,
                        fds.len()
                    ),
                ));
            }
            let mut rt = runtime
                .lock()
                .map_err(|_| ApiError::new(ErrorCode::Internal, "runtime poisoned"))?;
            let revision = rt.submit_frame(layer, frame, fds).map_err(runtime_error)?;
            drop(rt);
            tx.send(ServerMessage::LayerUpdated { layer, revision })
                .ok();
            Ok(())
        }
        ClientMessage::UpdateScene { layer, scene } => {
            ensure_owned(owned, layer)?;
            let mut rt = runtime
                .lock()
                .map_err(|_| ApiError::new(ErrorCode::Internal, "runtime poisoned"))?;
            let revision = rt.update_scene(layer, scene).map_err(runtime_error)?;
            drop(rt);
            tx.send(ServerMessage::LayerUpdated { layer, revision })
                .ok();
            Ok(())
        }
        ClientMessage::SetTransform { layer, transform } => {
            ensure_owned(owned, layer)?;
            let mut rt = runtime
                .lock()
                .map_err(|_| ApiError::new(ErrorCode::Internal, "runtime poisoned"))?;
            let revision = rt
                .set_layer_transform(layer, transform)
                .map_err(runtime_error)?;
            drop(rt);
            tx.send(ServerMessage::LayerUpdated { layer, revision })
                .ok();
            Ok(())
        }
        ClientMessage::SetVisible {
            layer,
            visible,
            opacity,
        } => {
            ensure_owned(owned, layer)?;
            let mut rt = runtime
                .lock()
                .map_err(|_| ApiError::new(ErrorCode::Internal, "runtime poisoned"))?;
            let revision = rt
                .set_layer_visible(layer, visible, opacity)
                .map_err(runtime_error)?;
            drop(rt);
            tx.send(ServerMessage::LayerUpdated { layer, revision })
                .ok();
            Ok(())
        }
        ClientMessage::SetInputPolicy { layer, input } => {
            ensure_owned(owned, layer)?;
            let mut rt = runtime
                .lock()
                .map_err(|_| ApiError::new(ErrorCode::Internal, "runtime poisoned"))?;
            if let Some(record) = rt.layers.get_mut(&layer) {
                record.declaration.input = input;
                record.revision += 1;
                let revision = record.revision;
                drop(rt);
                tx.send(ServerMessage::LayerUpdated { layer, revision })
                    .ok();
                Ok(())
            } else {
                Err(ApiError::new(ErrorCode::NotFound, "unknown layer"))
            }
        }
        ClientMessage::DestroyLayer { layer } => {
            ensure_owned(owned, layer)?;
            owned.remove(&layer);
            hub.unregister(layer);
            let mut rt = runtime
                .lock()
                .map_err(|_| ApiError::new(ErrorCode::Internal, "runtime poisoned"))?;
            rt.destroy_layer(layer).map_err(runtime_error)?;
            drop(rt);
            tx.send(ServerMessage::LayerDestroyed { layer }).ok();
            Ok(())
        }
        ClientMessage::GetCamera { request_id, layer } => {
            ensure_owned(owned, layer)?;
            if !granted.contains(&Capability::CameraPose) {
                return Err(ApiError::new(
                    ErrorCode::CapabilityDenied,
                    "camera pose capability not granted",
                ));
            }
            let rt = runtime
                .lock()
                .map_err(|_| ApiError::new(ErrorCode::Internal, "runtime poisoned"))?;
            let pose = rt.camera_state();
            let viewport = [0.0, 0.0, rt.viewport.width, rt.viewport.height];
            drop(rt);
            tx.send(ServerMessage::Camera {
                request_id,
                pose,
                viewport,
            })
            .ok();
            Ok(())
        }
        ClientMessage::DndResponse { layer, .. } => {
            ensure_owned(owned, layer)?;
            Ok(())
        }
        ClientMessage::ClipboardResponse { layer, .. } => {
            ensure_owned(owned, layer)?;
            Ok(())
        }
        ClientMessage::Ping { nonce } => {
            tx.send(ServerMessage::Pong { nonce }).ok();
            Ok(())
        }
        ClientMessage::Goodbye => Err(ApiError::new(ErrorCode::InvalidState, "goodbye")),
    }
}

fn ensure_owned(owned: &BTreeSet<LayerId>, layer: LayerId) -> Result<(), ApiError> {
    if owned.contains(&layer) {
        Ok(())
    } else {
        Err(ApiError::new(
            ErrorCode::NotFound,
            format!("layer {:?} is not owned by this client", layer),
        ))
    }
}

fn negotiate(hello: &Hello, options: &HeadlessOptions) -> BTreeSet<Capability> {
    let mut granted: BTreeSet<Capability> = hello
        .capabilities
        .intersection(&Capability::all())
        .copied()
        .collect();
    if !options.allow_overlay {
        granted.remove(&Capability::Overlay);
        granted.remove(&Capability::Fullscreen);
    }
    if !options.allow_pointer_lock {
        granted.remove(&Capability::PointerLock);
    }
    granted
}

fn validate_security(
    declaration: &tridim_api::types::LayerDeclaration,
    granted: &BTreeSet<Capability>,
    options: &HeadlessOptions,
) -> Result<(), ApiError> {
    if declaration.flags.overlay && !granted.contains(&Capability::Overlay) {
        return Err(ApiError::new(
            ErrorCode::OverlayDenied,
            "overlay layer requires the Overlay capability",
        ));
    }
    if declaration.flags.fullscreen && !granted.contains(&Capability::Fullscreen) {
        return Err(ApiError::new(
            ErrorCode::CapabilityDenied,
            "fullscreen layer requires the Fullscreen capability",
        ));
    }
    if declaration.flags.pointer_lock && !granted.contains(&Capability::PointerLock) {
        return Err(ApiError::new(
            ErrorCode::CapabilityDenied,
            "pointer lock requires the PointerLock capability",
        ));
    }
    if let tridim_api::types::ContentSource::Model(model) = &declaration.content {
        if !granted.contains(&Capability::ModelImport) {
            return Err(ApiError::new(
                ErrorCode::CapabilityDenied,
                "model import capability not granted",
            ));
        }
        let path = Path::new(&model.uri);
        if path.is_absolute()
            || path
                .components()
                .any(|c| matches!(c, std::path::Component::ParentDir))
        {
            return Err(ApiError::new(
                ErrorCode::ModelAccessDenied,
                "model uri must be relative and may not contain `..`",
            ));
        }
        let resolved = options.asset_dir.join(path);
        if !resolved.exists() {
            return Err(ApiError::new(
                ErrorCode::ModelAccessDenied,
                format!("asset not found in {}", options.asset_dir.display()),
            ));
        }
    }
    Ok(())
}

fn runtime_error(error: RuntimeError) -> ApiError {
    let code = match &error {
        RuntimeError::InvalidDeclaration(_) => ErrorCode::InvalidDeclaration,
        RuntimeError::UnknownLayer(_) | RuntimeError::UnknownNode(_) => ErrorCode::NotFound,
        RuntimeError::QuotaExceeded(_) => ErrorCode::QuotaExceeded,
        RuntimeError::Config(_) => ErrorCode::Internal,
    };
    ApiError::new(code, error.to_string())
}

fn probe_layer(runtime: &Arc<Mutex<Runtime>>, layer: LayerId) -> Vec<Effect> {
    let (node, screen, viewport) = {
        let rt = match runtime.lock() {
            Ok(rt) => rt,
            Err(_) => return Vec::new(),
        };
        let Some(record) = rt.layer(layer) else {
            return Vec::new();
        };
        let node: NodeId = record.node;
        let Some(centre) = rt
            .scene
            .world_position(node, Some(rt.camera.camera.position()))
        else {
            return Vec::new();
        };
        let Some(screen) = rt.camera.camera.project(centre, rt.viewport) else {
            return Vec::new();
        };
        (node, screen, rt.viewport)
    };
    let mut rt = match runtime.lock() {
        Ok(rt) => rt,
        Err(_) => return Vec::new(),
    };
    let mut effects = Vec::new();
    effects.extend(rt.touch_down(1, screen, 1_000, 1.0, 7.0).effects);
    effects.extend(rt.touch_up(1, screen, 1_080).effects);
    let _ = (node, viewport);
    effects
}

fn dispatch_effects(effects: Vec<Effect>, hub: &Arc<Hub>) {
    for effect in effects {
        if let Effect::Layer { layer, event } = effect {
            hub.send(layer, ServerMessage::Event { layer, event });
        }
    }
}

pub fn default_session_socket() -> PathBuf {
    let runtime_dir = std::env::var_os("XDG_RUNTIME_DIR")
        .map(PathBuf::from)
        .unwrap_or_else(std::env::temp_dir);
    runtime_dir.join(format!("tridim-{}.sock", std::process::id()))
}
