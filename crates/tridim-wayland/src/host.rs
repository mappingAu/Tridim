//! Minimal real-client Wayland host: xdg-shell, SHM buffers and seat input.
//!
//! Deliberately scoped to the protocol surfaces needed to make ordinary 2D
//! clients usable headlessly. It does not present pixels itself; it copies SHM
//! buffers into the Tridim scene, which the CPU renderer or a future nested/DRM
//! presenter draws. No linux-dmabuf global is advertised, so clients fall back
//! to wl_shm; this is slow but correct and gives the GPU path a clean seam.

use std::collections::HashMap;
use std::io;
use std::os::fd::AsRawFd;
use std::os::unix::fs::FileTypeExt;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, Receiver, Sender};
use std::sync::{Arc, Mutex};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use smithay::backend::input::{AxisSource, ButtonState, KeyState};
use smithay::output::{Mode, Output, PhysicalProperties, Scale, Subpixel};
use smithay::reexports::wayland_server::{
    backend::{ClientData, ClientId, DisconnectReason, ObjectId},
    protocol::{wl_buffer, wl_shm, wl_surface::WlSurface},
    Display, ListeningSocket, Resource,
};
use smithay::wayland::buffer::BufferHandler;
use smithay::wayland::compositor::{
    with_states, with_surface_tree_downward, BufferAssignment, CompositorClientState,
    CompositorHandler, CompositorState, SurfaceAttributes, TraversalAction,
};
use smithay::wayland::output::OutputHandler;
use smithay::wayland::shell::xdg::XdgToplevelSurfaceData;
use smithay::wayland::shell::xdg::{
    PopupSurface, PositionerState, ToplevelSurface, XdgShellHandler, XdgShellState,
};
use smithay::wayland::shm::{with_buffer_contents, ShmHandler, ShmState};
use smithay::{
    delegate_compositor, delegate_output, delegate_seat, delegate_shm, delegate_xdg_shell,
    input::{
        keyboard::{FilterResult, KeyboardHandle},
        pointer::{AxisFrame, ButtonEvent, MotionEvent as PointerMotionEvent, PointerHandle},
        touch::{DownEvent, MotionEvent as TouchMotionEvent, TouchHandle, UpEvent},
        Seat, SeatHandler, SeatState,
    },
    reexports::wayland_server::protocol::wl_seat,
    utils::{Logical, Point, Serial, Transform},
};

use tridim_compositor::Runtime;
use tridim_core::scene::NodeId;

use crate::error::WaylandError;

#[derive(Clone, Debug)]
pub struct WaylandHostOptions {
    /// Absolute socket path. Clients connect with `WAYLAND_DISPLAY=<path>`.
    pub socket_path: PathBuf,
    pub seat_name: String,
}

impl WaylandHostOptions {
    pub fn new(path: impl Into<PathBuf>) -> Self {
        Self {
            socket_path: path.into(),
            seat_name: "tridim-seat".into(),
        }
    }
}

/// External control handle. All methods are thread-safe and enqueue commands
/// for the Wayland event loop; they never block on the display.
pub struct WaylandHost {
    socket_path: PathBuf,
    stop: Arc<AtomicBool>,
    commands: Sender<HostCommand>,
    join: Option<JoinHandle<()>>,
}

impl std::fmt::Debug for WaylandHost {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("WaylandHost")
            .field("socket_path", &self.socket_path)
            .finish_non_exhaustive()
    }
}

#[derive(Debug)]
enum HostCommand {
    FocusNode(NodeId),
    Key { keycode: u32, pressed: bool },
    PointerMotion { x: f64, y: f64 },
    PointerButton { button: u32, pressed: bool },
    PointerAxis { horizontal: f64, vertical: f64 },
    TouchDown { slot: u32, x: f64, y: f64 },
    TouchMove { slot: u32, x: f64, y: f64 },
    TouchUp { slot: u32 },
}

impl WaylandHost {
    /// Starts the Wayland host. The socket is bound synchronously so callers
    /// can immediately launch clients against `socket_path()`.
    pub fn start(
        runtime: Arc<Mutex<Runtime>>,
        options: WaylandHostOptions,
    ) -> Result<Self, WaylandError> {
        let listener = bind_listener(&options.socket_path)?;
        set_nonblocking(listener.as_raw_fd())?;
        let stop = Arc::new(AtomicBool::new(false));
        let (ready_tx, ready_rx) = mpsc::sync_channel::<Result<(), WaylandError>>(1);
        let (cmd_tx, cmd_rx) = mpsc::channel();
        let socket_path = options.socket_path.clone();
        let stop_thread = stop.clone();
        let join = thread::Builder::new()
            .name("tridim-wayland".into())
            .spawn(move || {
                let result = run_event_loop(
                    runtime,
                    listener,
                    ready_tx,
                    stop_thread,
                    cmd_rx,
                    options.seat_name,
                );
                if let Err(e) = result {
                    tracing::error!(error = %e, "Wayland host stopped");
                }
            })
            .map_err(|e| WaylandError::Io(e.to_string()))?;
        match ready_rx.recv_timeout(Duration::from_secs(5)) {
            Ok(Ok(())) => {}
            Ok(Err(e)) => return Err(e),
            Err(_) => return Err(WaylandError::Io("Timed out starting Wayland host".into())),
        }
        Ok(Self {
            socket_path,
            stop,
            commands: cmd_tx,
            join: Some(join),
        })
    }

    pub fn socket_path(&self) -> &Path {
        &self.socket_path
    }

    /// Environment value a child/app should use. This is an absolute path,
    /// supported by wayland-client and modern libwayland.
    pub fn display_name(&self) -> String {
        self.socket_path.display().to_string()
    }

    pub fn focus_node(&self, node: NodeId) {
        let _ = self.commands.send(HostCommand::FocusNode(node));
    }

    pub fn key(&self, keycode: u32, pressed: bool) {
        let _ = self.commands.send(HostCommand::Key { keycode, pressed });
    }

    pub fn pointer_motion(&self, x: f64, y: f64) {
        let _ = self.commands.send(HostCommand::PointerMotion { x, y });
    }

    pub fn pointer_button(&self, button: u32, pressed: bool) {
        let _ = self
            .commands
            .send(HostCommand::PointerButton { button, pressed });
    }

    pub fn pointer_axis(&self, horizontal: f64, vertical: f64) {
        let _ = self.commands.send(HostCommand::PointerAxis {
            horizontal,
            vertical,
        });
    }

    pub fn touch_down(&self, slot: u32, x: f64, y: f64) {
        let _ = self.commands.send(HostCommand::TouchDown { slot, x, y });
    }

    pub fn touch_move(&self, slot: u32, x: f64, y: f64) {
        let _ = self.commands.send(HostCommand::TouchMove { slot, x, y });
    }

    pub fn touch_up(&self, slot: u32) {
        let _ = self.commands.send(HostCommand::TouchUp { slot });
    }

    pub fn focus_runtime(&self, runtime: &Arc<Mutex<Runtime>>, node: NodeId) {
        if let Ok(mut rt) = runtime.lock() {
            let _ = rt.focus_node(Some(node), tridim_api::types::FocusReason::Programmatic);
        }
        self.focus_node(node);
    }
}

impl Drop for WaylandHost {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::SeqCst);
        if let Some(join) = self.join.take() {
            let _ = join.join();
        }
    }
}

fn bind_listener(path: &Path) -> Result<ListeningSocket, WaylandError> {
    if let Ok(meta) = std::fs::symlink_metadata(path) {
        if meta.file_type().is_socket() {
            let _ = std::fs::remove_file(path);
        } else {
            return Err(WaylandError::Socket(format!(
                "{} exists and is not a socket",
                path.display()
            )));
        }
    }
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent).map_err(|e| WaylandError::Io(e.to_string()))?;
    }
    let listener = ListeningSocket::bind_absolute(path.to_path_buf())
        .map_err(|e| WaylandError::Socket(format!("{}: {e}", path.display())))?;
    // The socket is for the current user's apps only; runtime dirs are 0700,
    // but explicit 0600 avoids relying on the umask/containing directory.
    use std::os::unix::fs::PermissionsExt;
    if let Err(e) = std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o600)) {
        tracing::warn!(error = %e, "could not restrict Wayland socket permissions");
    }
    Ok(listener)
}

fn set_nonblocking(fd: std::os::fd::RawFd) -> Result<(), WaylandError> {
    let flags = unsafe { libc::fcntl(fd, libc::F_GETFL) };
    if flags < 0 {
        return Err(WaylandError::Io(io::Error::last_os_error().to_string()));
    }
    if unsafe { libc::fcntl(fd, libc::F_SETFL, flags | libc::O_NONBLOCK) } < 0 {
        return Err(WaylandError::Io(io::Error::last_os_error().to_string()));
    }
    Ok(())
}

#[derive(Default)]
struct ClientState {
    compositor_state: CompositorClientState,
}

impl ClientData for ClientState {
    fn initialized(&self, _client_id: ClientId) {}
    fn disconnected(&self, _client_id: ClientId, _reason: DisconnectReason) {}
}

struct WindowSurface {
    node: NodeId,
    toplevel: ToplevelSurface,
    buffer: Option<wl_buffer::WlBuffer>,
}

struct WlState {
    runtime: Arc<Mutex<Runtime>>,
    compositor_state: CompositorState,
    xdg_shell_state: XdgShellState,
    shm_state: ShmState,
    seat_state: SeatState<Self>,
    _seat: Seat<Self>,
    _output: Output,
    pointer: PointerHandle<Self>,
    touch: TouchHandle<Self>,
    keyboard: Option<KeyboardHandle<Self>>,
    /// Keyed by wl_surface ObjectId.
    surfaces: HashMap<ObjectId, WindowSurface>,
    focused: Option<WlSurface>,
    pointer_location: Point<f64, Logical>,
    serial: u32,
}

impl WlState {
    fn new(
        runtime: Arc<Mutex<Runtime>>,
        dh: &smithay::reexports::wayland_server::DisplayHandle,
        seat_name: &str,
    ) -> Self {
        let compositor_state = CompositorState::new::<Self>(dh);
        let xdg_shell_state = XdgShellState::new::<Self>(dh);
        let shm_state =
            ShmState::new::<Self>(dh, vec![wl_shm::Format::Argb8888, wl_shm::Format::Xrgb8888]);
        let mut seat_state = SeatState::new();
        let mut seat = seat_state.new_wl_seat(dh, seat_name);
        let pointer = seat.add_pointer();
        let touch = seat.add_touch();
        let keyboard = seat.add_keyboard(Default::default(), 200, 25).ok();
        let output = Output::new(
            "tridim-wayland-0".into(),
            PhysicalProperties {
                size: (600, 340).into(),
                subpixel: Subpixel::Unknown,
                make: "Tridim".into(),
                model: "Nested output".into(),
            },
        );
        let _global = output.create_global::<Self>(dh);
        let mode = Mode {
            size: (1920, 1080).into(),
            refresh: 60_000,
        };
        output.set_preferred(mode);
        output.change_current_state(
            Some(mode),
            Some(Transform::Normal),
            Some(Scale::Integer(1)),
            Some((0, 0).into()),
        );
        Self {
            runtime,
            compositor_state,
            xdg_shell_state,
            shm_state,
            seat_state,
            _seat: seat,
            _output: output,
            pointer,
            touch,
            keyboard,
            surfaces: HashMap::new(),
            focused: None,
            pointer_location: Point::from((0.0, 0.0)),
            serial: 1,
        }
    }

    fn next_serial(&mut self) -> Serial {
        let s = Serial::from(self.serial);
        self.serial = self.serial.wrapping_add(1).max(1);
        s
    }

    fn toplevel_for(&self, surface: &WlSurface) -> Option<ToplevelSurface> {
        self.xdg_shell_state
            .toplevel_surfaces()
            .iter()
            .find(|t| t.wl_surface() == surface)
            .cloned()
    }

    fn surface_for_node(&self, node: NodeId) -> Option<WlSurface> {
        self.surfaces
            .values()
            .find(|w| w.node == node)
            .map(|w| w.toplevel.wl_surface().clone())
    }

    fn clear_input_focus(&mut self) {
        let serial = self.next_serial();
        if let Some(keyboard) = self.keyboard.clone() {
            keyboard.set_focus(self, None, serial);
        }
        let pointer = self.pointer.clone();
        pointer.motion(
            self,
            None,
            &PointerMotionEvent {
                location: self.pointer_location,
                serial,
                time: 0,
            },
        );
        self.focused = None;
    }

    fn set_focus(&mut self, surface: Option<WlSurface>) {
        if self.focused == surface {
            return;
        }
        self.focused = surface.clone();
        let serial = self.next_serial();
        if let Some(keyboard) = self.keyboard.clone() {
            keyboard.set_focus(self, surface.clone(), serial);
        }
        if let Some(surface) = surface {
            let (x, y) = (self.pointer_location.x, self.pointer_location.y);
            self.send_pointer_focus(&surface, x, y);
        }
    }

    fn send_pointer_focus(&mut self, surface: &WlSurface, x: f64, y: f64) {
        let serial = self.next_serial();
        let pointer = self.pointer.clone();
        pointer.motion(
            self,
            Some((surface.clone(), Point::from((0.0, 0.0)))),
            &PointerMotionEvent {
                location: Point::from((x, y)),
                serial,
                time: 0,
            },
        );
    }

    fn handle_commit(&mut self, surface: &WlSurface) {
        let Some(toplevel) = self.toplevel_for(surface) else {
            return;
        };
        // Take the newly attached buffer (if any), preserving the last one for
        // later commits that only change pixels in-place.
        let attached = with_states(surface, |states| {
            let mut guard = states.cached_state.get::<SurfaceAttributes>();
            let attrs = guard.current();
            attrs.buffer.take()
        });
        let mut removed = false;
        let new_buffer = match attached {
            Some(BufferAssignment::NewBuffer(buffer)) => Some(buffer),
            Some(BufferAssignment::Removed) => {
                removed = true;
                None
            }
            None => None,
        };
        let key = surface.id();
        let existing = self.surfaces.remove(&key);
        if removed {
            if let Some(existing) = existing {
                if let Some(old) = existing.buffer {
                    old.release();
                }
                if let Ok(mut rt) = self.runtime.lock() {
                    rt.remove_window_2d(existing.node);
                }
            }
            if self.focused.as_ref() == Some(surface) {
                self.set_focus(None);
            }
            return;
        }
        let buffer = match new_buffer.clone() {
            Some(buffer) => Some(buffer),
            None => existing.as_ref().and_then(|w| w.buffer.clone()),
        };
        let mut existing = existing;
        if let Some(newbuf) = new_buffer {
            if let Some(w) = existing.as_mut() {
                if let Some(old) = w.buffer.replace(newbuf) {
                    old.release();
                }
            }
        }
        let Some(buffer) = buffer else {
            if let Some(w) = existing {
                self.surfaces.insert(key, w);
            }
            return;
        };
        let Some(pixels) = copy_shm_buffer(&buffer) else {
            // Unsupported buffer (dmabuf or busy): retain mapping state and do
            // not destroy the window. A future GPU importer handles it.
            if let Some(w) = existing {
                self.surfaces.insert(key, w);
            }
            return;
        };
        let app_id = toplevel_metadata(&toplevel).0;
        let title = toplevel_metadata(&toplevel).1;
        let mut rt = match self.runtime.lock() {
            Ok(rt) => rt,
            Err(_) => return,
        };
        let node = existing.as_ref().map(|w| w.node);
        let node = match node {
            Some(node) => {
                if let Some(meta) = rt.windows.get_mut(&node) {
                    if meta.title != title {
                        meta.title = title.clone();
                    }
                    if meta.app_id != app_id {
                        meta.app_id = app_id.clone();
                    }
                }
                if let Some(n) = rt.scene.get_mut(node) {
                    if let tridim_core::scene::NodeKind::Surface2d(s) = &mut n.kind {
                        s.title = title.clone();
                        s.app_id = app_id.clone();
                    }
                }
                node
            }
            None => rt.add_window_2d(
                app_id.clone(),
                title.clone(),
                glam::Vec2::new(pixels.width as f32, pixels.height as f32),
            ),
        };
        rt.set_surface_texture(node, pixels.width, pixels.height, Arc::new(pixels.rgba));
        drop(rt);
        let focused_node = {
            let rt = self.runtime.lock().ok();
            rt.and_then(|rt| rt.focus)
        };
        let window = WindowSurface {
            node,
            toplevel,
            buffer: Some(buffer),
        };
        self.surfaces.insert(key, window);
        if self.focused.is_none() {
            self.set_focus(Some(surface.clone()));
        }
        if focused_node.is_none() {
            // The compositor focus model is independent of keyboard focus; a
            // newly mapped window becomes the WM focus until the user clicks.
            if let Ok(mut rt) = self.runtime.lock() {
                let _ = rt.focus_node(Some(node), tridim_api::types::FocusReason::Programmatic);
            }
        }
    }

    fn send_frame_callbacks(&mut self) {
        let time = 0u32;
        let surfaces: Vec<WlSurface> = self
            .surfaces
            .values()
            .map(|w| w.toplevel.wl_surface().clone())
            .collect();
        for surface in surfaces {
            send_frames(&surface, time);
        }
    }

    fn apply_command(&mut self, command: HostCommand) {
        match command {
            HostCommand::FocusNode(node) => {
                if let Some(surface) = self.surface_for_node(node) {
                    // Force a fresh focus cycle: clients may have bound their
                    // keyboard/pointer after the initial map, in which case a
                    // no-op set_focus would leave them without an enter event.
                    self.clear_input_focus();
                    self.set_focus(Some(surface));
                }
            }
            HostCommand::Key { keycode, pressed } => {
                let keyboard = self.keyboard.clone();
                if let (Some(keyboard), Some(_surface)) = (keyboard, &self.focused) {
                    let serial = self.next_serial();
                    let r = keyboard.input::<(), _>(
                        self,
                        keycode.into(),
                        if pressed {
                            KeyState::Pressed
                        } else {
                            KeyState::Released
                        },
                        serial,
                        0,
                        |_, _, _| FilterResult::Forward,
                    );
                    let _ = r;
                }
            }
            HostCommand::PointerMotion { x, y } => {
                self.pointer_location = Point::from((x, y));
                if let Some(surface) = self.focused.clone() {
                    self.send_pointer_focus(&surface, x, y);
                }
            }
            HostCommand::PointerButton { button, pressed } => {
                let serial = self.next_serial();
                let pointer = self.pointer.clone();
                pointer.button(
                    self,
                    &ButtonEvent {
                        serial,
                        time: 0,
                        button,
                        state: if pressed {
                            ButtonState::Pressed
                        } else {
                            ButtonState::Released
                        },
                    },
                );
            }
            HostCommand::PointerAxis {
                horizontal,
                vertical,
            } => {
                let pointer = self.pointer.clone();
                let mut frame = AxisFrame::new(0).source(AxisSource::Wheel);
                frame.axis = (horizontal, vertical);
                frame.v120 = Some((
                    (horizontal * 120.0).round() as i32,
                    (vertical * 120.0).round() as i32,
                ));
                pointer.axis(self, frame);
            }
            HostCommand::TouchDown { slot, x, y } => {
                if let Some(surface) = self.focused.clone() {
                    let serial = self.next_serial();
                    let touch = self.touch.clone();
                    touch.down(
                        self,
                        Some((surface, Point::from((0.0, 0.0)))),
                        &DownEvent {
                            slot: smithay::backend::input::TouchSlot::from(Some(slot)),
                            location: Point::from((x, y)),
                            serial,
                            time: 0,
                        },
                    );
                    touch.frame(self);
                }
            }
            HostCommand::TouchMove { slot, x, y } => {
                if let Some(surface) = self.focused.clone() {
                    let touch = self.touch.clone();
                    touch.motion(
                        self,
                        Some((surface, Point::from((0.0, 0.0)))),
                        &TouchMotionEvent {
                            slot: smithay::backend::input::TouchSlot::from(Some(slot)),
                            location: Point::from((x, y)),
                            time: 0,
                        },
                    );
                    touch.frame(self);
                }
            }
            HostCommand::TouchUp { slot } => {
                let serial = self.next_serial();
                let touch = self.touch.clone();
                touch.up(
                    self,
                    &UpEvent {
                        slot: smithay::backend::input::TouchSlot::from(Some(slot)),
                        serial,
                        time: 0,
                    },
                );
                touch.frame(self);
            }
        }
    }
}

impl CompositorHandler for WlState {
    fn compositor_state(&mut self) -> &mut CompositorState {
        &mut self.compositor_state
    }

    fn client_compositor_state<'a>(
        &self,
        client: &'a smithay::reexports::wayland_server::Client,
    ) -> &'a CompositorClientState {
        &client
            .get_data::<ClientState>()
            .expect("client has state")
            .compositor_state
    }

    fn commit(&mut self, surface: &WlSurface) {
        self.handle_commit(surface);
    }
}

impl XdgShellHandler for WlState {
    fn xdg_shell_state(&mut self) -> &mut XdgShellState {
        &mut self.xdg_shell_state
    }

    fn new_toplevel(&mut self, surface: ToplevelSurface) {
        surface.with_pending_state(|state| {
            state.states.set(smithay::reexports::wayland_protocols::xdg::shell::server::xdg_toplevel::State::Activated);
        });
        surface.send_configure();
    }

    fn new_popup(&mut self, _surface: PopupSurface, _positioner: PositionerState) {}

    fn grab(&mut self, _surface: PopupSurface, _seat: wl_seat::WlSeat, _serial: Serial) {}

    fn reposition_request(
        &mut self,
        _surface: PopupSurface,
        _positioner: PositionerState,
        _token: u32,
    ) {
    }

    fn title_changed(&mut self, surface: ToplevelSurface) {
        self.refresh_metadata(&surface);
    }

    fn app_id_changed(&mut self, surface: ToplevelSurface) {
        self.refresh_metadata(&surface);
    }

    fn toplevel_destroyed(&mut self, surface: ToplevelSurface) {
        let wl = surface.wl_surface().clone();
        let key = wl.id();
        if let Some(w) = self.surfaces.remove(&key) {
            if let Some(buffer) = w.buffer {
                buffer.release();
            }
            if let Ok(mut rt) = self.runtime.lock() {
                rt.remove_window_2d(w.node);
            }
        }
        if self.focused.as_ref() == Some(&wl) {
            self.set_focus(None);
        }
    }
}

impl BufferHandler for WlState {
    fn buffer_destroyed(&mut self, _buffer: &wl_buffer::WlBuffer) {}
}

impl WlState {
    fn refresh_metadata(&mut self, toplevel: &ToplevelSurface) {
        let (app_id, title) = toplevel_metadata(toplevel);
        let key = toplevel.wl_surface().id();
        let Some(window) = self.surfaces.get(&key) else {
            return;
        };
        if let Ok(mut rt) = self.runtime.lock() {
            if let Some(meta) = rt.windows.get_mut(&window.node) {
                meta.app_id = app_id.clone();
                meta.title = title.clone();
            }
            if let Some(n) = rt.scene.get_mut(window.node) {
                if let tridim_core::scene::NodeKind::Surface2d(s) = &mut n.kind {
                    s.app_id = app_id;
                    s.title = title;
                }
            }
        }
    }
}

impl ShmHandler for WlState {
    fn shm_state(&self) -> &ShmState {
        &self.shm_state
    }
}

impl SeatHandler for WlState {
    type KeyboardFocus = WlSurface;
    type PointerFocus = WlSurface;
    type TouchFocus = WlSurface;

    fn seat_state(&mut self) -> &mut SeatState<Self> {
        &mut self.seat_state
    }

    fn focus_changed(&mut self, _seat: &Seat<Self>, _focused: Option<&WlSurface>) {}

    fn cursor_image(
        &mut self,
        _seat: &Seat<Self>,
        _image: smithay::input::pointer::CursorImageStatus,
    ) {
    }
}

impl OutputHandler for WlState {}

delegate_compositor!(WlState);
delegate_xdg_shell!(WlState);
delegate_shm!(WlState);
delegate_seat!(WlState);
delegate_output!(WlState);

#[derive(Clone, Debug)]
struct Pixels {
    width: u32,
    height: u32,
    rgba: Vec<u8>,
}

fn toplevel_metadata(toplevel: &ToplevelSurface) -> (String, String) {
    with_states(toplevel.wl_surface(), |states| {
        let guard = states
            .data_map
            .get::<XdgToplevelSurfaceData>()
            .expect("xdg toplevel data")
            .lock()
            .unwrap();
        let app_id = guard.app_id.clone().unwrap_or_else(|| "wayland".into());
        let title = guard.title.clone().unwrap_or_else(|| app_id.clone());
        (app_id, title)
    })
}

fn copy_shm_buffer(buffer: &wl_buffer::WlBuffer) -> Option<Pixels> {
    with_buffer_contents(buffer, |ptr, len, data| {
        if data.width <= 0 || data.height <= 0 || data.stride <= 0 {
            return None;
        }
        let width = data.width as u32;
        let height = data.height as u32;
        let stride = data.stride as usize;
        let needed = stride
            .checked_mul(height as usize)
            .and_then(|n| n.checked_add(data.offset.max(0) as usize))?;
        if needed > len || data.offset < 0 {
            return None;
        }
        let format = data.format;
        if format != wl_shm::Format::Argb8888 && format != wl_shm::Format::Xrgb8888 {
            return None;
        }
        let mut rgba = Vec::with_capacity((width * height * 4) as usize);
        for row in 0..height {
            let start = data.offset as usize + row as usize * stride;
            let src = unsafe { std::slice::from_raw_parts(ptr.add(start), width as usize * 4) };
            for px in src.chunks_exact(4) {
                let b = px[0];
                let g = px[1];
                let r = px[2];
                let a = if format == wl_shm::Format::Xrgb8888 {
                    255
                } else {
                    px[3]
                };
                rgba.extend_from_slice(&[r, g, b, a]);
            }
        }
        Some(Pixels {
            width,
            height,
            rgba,
        })
    })
    .ok()
    .flatten()
}

fn send_frames(surface: &WlSurface, time: u32) {
    with_surface_tree_downward(
        surface,
        (),
        |_, _, _| TraversalAction::DoChildren(()),
        |_, states, _| {
            let mut guard = states.cached_state.get::<SurfaceAttributes>();
            for callback in guard.current().frame_callbacks.drain(..) {
                callback.done(time);
            }
        },
        |_, _, _| true,
    );
}

fn run_event_loop(
    runtime: Arc<Mutex<Runtime>>,
    listener: ListeningSocket,
    ready: mpsc::SyncSender<Result<(), WaylandError>>,
    stop: Arc<AtomicBool>,
    commands: Receiver<HostCommand>,
    seat_name: String,
) -> Result<(), WaylandError> {
    let mut display: Display<WlState> =
        Display::new().map_err(|e| WaylandError::Display(format!("{e}")))?;
    let mut dh = display.handle();
    let mut state = WlState::new(runtime, &dh, &seat_name);
    let _ = ready.send(Ok(()));
    let socket_fd = listener.as_raw_fd();
    let display_fd = display.backend().poll_fd().as_raw_fd();
    let mut last_frame = Instant::now();
    while !stop.load(Ordering::Relaxed) {
        while let Ok(cmd) = commands.try_recv() {
            state.apply_command(cmd);
        }
        display
            .dispatch_clients(&mut state)
            .map_err(|e| WaylandError::Display(format!("{e}")))?;
        display
            .flush_clients()
            .map_err(|e| WaylandError::Display(format!("{e}")))?;
        // Accept all waiting clients.
        loop {
            match listener.accept() {
                Ok(Some(stream)) => {
                    let data = Arc::new(ClientState::default());
                    if let Err(e) = dh.insert_client(stream, data) {
                        tracing::warn!(error = %e, "failed to insert Wayland client");
                    }
                }
                Ok(None) => break,
                Err(e) if e.kind() == io::ErrorKind::WouldBlock => break,
                Err(e) => {
                    tracing::warn!(error = %e, "Wayland accept failed");
                    break;
                }
            }
        }
        if last_frame.elapsed() >= Duration::from_millis(16) {
            state.send_frame_callbacks();
            last_frame = Instant::now();
        }
        // Sleep until the display socket is readable, the listener has a
        // pending connection, or the 8 ms frame deadline expires.
        let mut fds = [
            libc::pollfd {
                fd: display_fd,
                events: libc::POLLIN,
                revents: 0,
            },
            libc::pollfd {
                fd: socket_fd,
                events: libc::POLLIN,
                revents: 0,
            },
        ];
        unsafe {
            libc::poll(fds.as_mut_ptr(), 2, 8);
        }
    }
    Ok(())
}
