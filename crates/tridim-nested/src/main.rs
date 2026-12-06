//! Experimental nested presenter: Tridim runs inside an existing desktop
//! window, hosts real xdg-shell/SHM clients through `tridim-wayland`, renders
//! the 3D scene with the CPU renderer and forwards input.
//!
//! This is the fastest path to a usable VM demo before the DRM backend exists.
//! It is GUI code and must be tested inside a VM/container, never on the host
//! display under test. In the current evaluation environment it is compile-
//! checked only (no virtual display server available).

use std::num::NonZeroU32;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use anyhow::{Context, Result};
use clap::Parser;
use winit::application::ApplicationHandler;
use winit::event::{ElementState, MouseButton, WindowEvent};
use winit::event_loop::{ActiveEventLoop, ControlFlow, EventLoop};
use winit::keyboard::{KeyCode, ModifiersState, PhysicalKey};
use winit::window::{Fullscreen, Window, WindowId};

use tridim_compositor::{render, Runtime, ViewPreset};
use tridim_config::Config;
use tridim_core::camera::Viewport;
use tridim_core::gizmo::GizmoMode;
use tridim_core::input::{Modifiers, Target, TouchContact, TouchPhase};
use tridim_core::picking::PickPolicy;
use tridim_wayland::{WaylandHost, WaylandHostOptions};

const RENDER_WIDTH: u32 = 1280;
const RENDER_HEIGHT: u32 = 720;
/// CPU cost grows quadratically; keep at most this width and preserve the
/// window aspect when the nested window is larger (fullscreen, HiDPI).
const MAX_RENDER_WIDTH: f32 = 1280.0;

#[derive(Parser, Debug)]
#[command(
    name = "tridim-nested",
    version,
    about = "Experimental nested Tridim presenter"
)]
struct Args {
    #[arg(long, value_name = "FILE")]
    config: Option<PathBuf>,
    #[arg(long, value_name = "PATH")]
    socket: Option<PathBuf>,
    /// Add synthetic 2D windows instead of relying entirely on real clients.
    #[arg(long, default_value_t = 1)]
    demo_windows: usize,
    /// Open fullscreen on the monitor with this name (e.g. `HDMI-A-1`). Wayland
    /// has no absolute window positioning, so fullscreen is how tests pin the
    /// presenter to a specific output such as a touchscreen.
    #[arg(long, value_name = "NAME")]
    output: Option<String>,
}

fn main() -> Result<()> {
    let args = Args::parse();
    let socket = args.socket.unwrap_or_else(default_wayland_socket);
    let config = match &args.config {
        Some(path) => {
            tridim_config::load(path).map_err(|e| anyhow::anyhow!("invalid config: {e}"))?
        }
        None => Config::default(),
    };
    let mut runtime = Runtime::new(
        config,
        Viewport::new(RENDER_WIDTH as f32, RENDER_HEIGHT as f32, 1.0),
    );
    if args.demo_windows > 0 {
        runtime.add_window_2d(
            "tridim",
            "Tridim nested presenter",
            glam::Vec2::new(960.0, 540.0),
        );
    }
    let runtime = Arc::new(Mutex::new(runtime));
    let host = WaylandHost::start(runtime.clone(), WaylandHostOptions::new(&socket))
        .with_context(|| format!("Wayland socket {}", socket.display()))?;
    println!("tridim-nested: WAYLAND_DISPLAY={}", host.display_name());
    println!("tridim-nested: launch a client with that environment variable");

    let event_loop = EventLoop::new()?;
    event_loop.set_control_flow(ControlFlow::Wait);
    let mut app = NestedApp {
        runtime,
        host,
        window: None,
        surface: None,
        cursor: (0.0, 0.0),
        forwarded: None,
        focused_app: None,
        app_drag: None,
        modifiers: ModifiersState::empty(),
        nav_drag: false,
        next_frame: Instant::now() + Duration::from_millis(16),
        input_start: Instant::now(),
        frame_failed: false,
        framed_initial: false,
        output: args.output,
    };
    event_loop.run_app(&mut app)?;
    Ok(())
}

fn default_wayland_socket() -> PathBuf {
    let dir = std::env::var_os("XDG_RUNTIME_DIR")
        .map(PathBuf::from)
        .unwrap_or_else(std::env::temp_dir);
    dir.join("tridim-wayland.sock")
}

#[derive(Clone, Copy, Debug)]
enum ForwardKind {
    Pointer,
}

struct NestedApp {
    runtime: Arc<Mutex<Runtime>>,
    host: WaylandHost,
    window: Option<Arc<Window>>,
    surface: Option<softbuffer::Surface<Arc<Window>, Arc<Window>>>,
    cursor: (f64, f64),
    forwarded: Option<(u64, ForwardKind)>,
    focused_app: Option<u64>,
    app_drag: Option<(u64, bool)>,
    modifiers: ModifiersState,
    nav_drag: bool,
    input_start: Instant,
    next_frame: Instant,
    frame_failed: bool,
    /// The camera is snapped to frame the first window that appears, so the
    /// layout is not left half above the viewport.
    framed_initial: bool,
    output: Option<String>,
}

impl ApplicationHandler for NestedApp {
    fn resumed(&mut self, event_loop: &ActiveEventLoop) {
        if self.window.is_some() {
            return;
        }
        let mut attrs = Window::default_attributes()
            .with_title("Tridim nested — experimental")
            .with_inner_size(winit::dpi::LogicalSize::new(1280.0, 720.0));
        if let Some(name) = &self.output {
            let monitors: Vec<_> = event_loop.available_monitors().collect();
            let monitor = monitors.iter().find(|m| {
                m.name()
                    .is_some_and(|n| n.eq_ignore_ascii_case(name) || n.contains(name.as_str()))
            });
            match monitor {
                Some(monitor) => {
                    attrs =
                        attrs.with_fullscreen(Some(Fullscreen::Borderless(Some(monitor.clone()))));
                }
                None => {
                    let names: Vec<_> = monitors
                        .iter()
                        .map(|m| m.name().unwrap_or_else(|| "<unnamed>".into()))
                        .collect();
                    eprintln!("tridim-nested: output {name:?} not found; available: {names:?}");
                }
            }
        }
        let window = match event_loop.create_window(attrs) {
            Ok(w) => Arc::new(w),
            Err(e) => {
                eprintln!("tridim-nested: cannot create window: {e}");
                event_loop.exit();
                return;
            }
        };
        let context = match softbuffer::Context::new(window.clone()) {
            Ok(c) => c,
            Err(e) => {
                eprintln!("tridim-nested: cannot create softbuffer context: {e}");
                event_loop.exit();
                return;
            }
        };
        let surface = match softbuffer::Surface::new(&context, window.clone()) {
            Ok(s) => s,
            Err(e) => {
                eprintln!("tridim-nested: cannot create surface: {e}");
                event_loop.exit();
                return;
            }
        };
        if std::env::var_os("TRIDIM_INPUT_DEBUG").is_some() {
            eprintln!(
                "nested: window inner={:?} scale={} output={:?}",
                window.inner_size(),
                window.scale_factor(),
                self.output
            );
        }
        self.surface = Some(surface);
        self.window = Some(window);
        self.sync_viewport();
    }

    fn window_event(&mut self, event_loop: &ActiveEventLoop, _id: WindowId, event: WindowEvent) {
        match event {
            WindowEvent::CloseRequested => event_loop.exit(),
            WindowEvent::Resized(_) => self.sync_viewport(),
            WindowEvent::ScaleFactorChanged { .. } => self.sync_viewport(),
            WindowEvent::CursorMoved { position, .. } => {
                self.cursor = (position.x, position.y);
                self.on_cursor(self.cursor, false);
            }
            WindowEvent::MouseInput { state, button, .. } => {
                self.on_button(button, state == ElementState::Pressed);
            }
            WindowEvent::MouseWheel { delta, .. } => {
                let (dx, dy) = match delta {
                    winit::event::MouseScrollDelta::LineDelta(x, y) => (x as f64, y as f64),
                    winit::event::MouseScrollDelta::PixelDelta(p) => (p.x / 40.0, p.y / 40.0),
                };
                let app_focused = self.runtime.lock().ok().is_some_and(|rt| {
                    rt.focus
                        .is_some_and(|node| rt.surface_texture(node).is_some())
                });
                let navigate = self.modifiers.shift_key() || self.modifiers.control_key();
                if app_focused && !navigate {
                    self.host.pointer_axis(dx, dy);
                } else if let Ok(mut rt) = self.runtime.lock() {
                    let _ = rt.pointer_axis(
                        glam::Vec2::new(self.cursor.0 as f32, self.cursor.1 as f32),
                        glam::Vec2::new(dx as f32, dy as f32),
                        tridim_core::input::AxisSource::Wheel,
                        0,
                    );
                }
            }
            WindowEvent::ModifiersChanged(mods) => {
                self.modifiers = mods.state();
                if let Ok(mut rt) = self.runtime.lock() {
                    rt.modifiers(core_modifiers(self.modifiers));
                }
            }
            WindowEvent::KeyboardInput { event, .. } => {
                self.on_key(&event);
            }
            WindowEvent::Touch(touch) => {
                self.on_touch(touch);
            }
            WindowEvent::RedrawRequested => {
                self.draw();
            }
            _ => {}
        }
    }

    fn about_to_wait(&mut self, event_loop: &ActiveEventLoop) {
        if !self.framed_initial {
            if let Ok(mut rt) = self.runtime.lock() {
                if !rt.windows.is_empty() {
                    rt.frame_windows_now();
                    self.framed_initial = true;
                }
            }
        }
        let now = Instant::now();
        if now >= self.next_frame {
            self.next_frame = now + Duration::from_millis(16);
            if let Some(window) = &self.window {
                window.request_redraw();
            }
        }
        event_loop.set_control_flow(ControlFlow::WaitUntil(self.next_frame));
    }
}

impl NestedApp {
    /// Keeps the logical viewport in sync with the window. Wayland/winit report
    /// physical sizes; scene and input coordinates stay in logical pixels so
    /// fractional scaling does not change layout or touch targets.
    fn sync_viewport(&mut self) {
        let Some(window) = self.window.as_ref() else {
            return;
        };
        let size = window.inner_size();
        if size.width == 0 || size.height == 0 {
            return;
        }
        let scale = window.scale_factor() as f32;
        let logical = Viewport::new(size.width as f32 / scale, size.height as f32 / scale, scale);
        if let Ok(mut rt) = self.runtime.lock() {
            rt.viewport = logical;
            if std::env::var_os("TRIDIM_INPUT_DEBUG").is_some() {
                eprintln!(
                    "nested: viewport {:.0}x{:.0} scale={:.2} physical={}x{}",
                    logical.width, logical.height, logical.scale, size.width, size.height
                );
            }
        }
    }

    fn screen(&self, pos: (f64, f64)) -> Option<glam::Vec2> {
        let window = self.window.as_ref()?;
        let rt = self.runtime.lock().ok()?;
        to_viewport(pos, window.inner_size(), rt.viewport)
    }

    fn target_at(&self, screen: glam::Vec2) -> Option<(Target, glam::Vec2)> {
        let rt = self.runtime.lock().ok()?;
        let mut req = tridim_core::picking::PickRequest::mouse(screen, rt.viewport);
        req.policy = PickPolicy::Frontmost;
        let result = tridim_core::picking::pick(&rt.scene, &rt.camera.camera, &req);
        let hit = result.ordered.first()?;
        let target = match &rt.scene.get(hit.node)?.kind {
            tridim_core::scene::NodeKind::Surface2d(surface) => {
                // Mirror runtime's server-side title band: only the top ~8 cm
                // is chrome. Everything else must reach the client.
                if hit.local.y >= surface.size.y * 0.5 - 0.08 {
                    Target::WindowChrome { node: hit.node }
                } else {
                    Target::WindowContent { node: hit.node }
                }
            }
            tridim_core::scene::NodeKind::Layer3d(_) => Target::WindowContent { node: hit.node },
            _ => Target::Background,
        };
        Some((target, hit.uv))
    }

    fn now_ms(&self) -> u64 {
        self.input_start.elapsed().as_millis() as u64
    }

    fn on_cursor(&mut self, pos: (f64, f64), pressed: bool) {
        let Some(screen) = self.screen(pos) else {
            return;
        };
        if self.nav_drag {
            if let Ok(mut rt) = self.runtime.lock() {
                let _ = rt.pointer_motion(screen, self.now_ms());
            }
            self.forwarded = None;
            return;
        }
        let target = self.target_at(screen);
        if let Some((Target::WindowContent { node }, uv)) = target {
            if let Ok(mut rt) = self.runtime.lock() {
                let dims = rt.surface_texture(node).map(|t| (t.width, t.height));
                if let Some((w, h)) = dims {
                    let local = (uv.x as f64 * w as f64, uv.y as f64 * h as f64);
                    if self.focused_app != Some(node.0) {
                        let _ = rt.focus_node(Some(node), tridim_api::types::FocusReason::Pointer);
                        self.host.focus_node(node);
                        self.focused_app = Some(node.0);
                    }
                    self.host.pointer_motion(local.0, local.1);
                    self.forwarded = Some((node.0, ForwardKind::Pointer));
                    self.app_drag = Some((node.0, pressed));
                }
            }
        } else {
            self.forwarded = None;
            if let Ok(mut rt) = self.runtime.lock() {
                let _ = rt.pointer_motion(screen, 0);
            }
        }
    }

    fn on_button(&mut self, button: MouseButton, pressed: bool) {
        if button == MouseButton::Left {
            self.on_left(pressed);
            return;
        }
        if button == MouseButton::Middle {
            let Some(screen) = self.screen(self.cursor) else {
                return;
            };
            self.nav_drag = pressed;
            if let Ok(mut rt) = self.runtime.lock() {
                let _ = rt.pointer_button(
                    tridim_core::input::PointerButton::Middle,
                    pressed,
                    screen,
                    self.now_ms(),
                );
            }
            return;
        }
        let app_focused = self.runtime.lock().ok().is_some_and(|rt| {
            rt.focus
                .is_some_and(|node| rt.surface_texture(node).is_some())
        });
        if app_focused {
            let code = match button {
                MouseButton::Right => 0x111,
                MouseButton::Middle => 0x112,
                MouseButton::Back => 0x113,
                MouseButton::Forward => 0x114,
                MouseButton::Left => 0x110,
                MouseButton::Other(_) => return,
            };
            self.host.pointer_button(code, pressed);
        }
    }

    fn on_left(&mut self, pressed: bool) {
        let Some(screen) = self.screen(self.cursor) else {
            return;
        };
        if let Some((Target::WindowContent { node }, uv)) = self.target_at(screen) {
            if let Ok(mut rt) = self.runtime.lock() {
                if let Some(tex) = rt.surface_texture(node) {
                    let local = (
                        uv.x as f64 * tex.width as f64,
                        uv.y as f64 * tex.height as f64,
                    );
                    if self.focused_app != Some(node.0) {
                        let _ = rt.focus_node(Some(node), tridim_api::types::FocusReason::Pointer);
                        self.host.focus_node(node);
                        self.focused_app = Some(node.0);
                    }
                    self.host.pointer_motion(local.0, local.1);
                    self.host.pointer_button(0x110, pressed);
                    self.forwarded = Some((node.0, ForwardKind::Pointer));
                    self.app_drag = Some((node.0, pressed));
                }
            }
        } else {
            if pressed {
                // A click on empty space dismisses open menus/popups.
                self.host.dismiss_popups();
            }
            if let Ok(mut rt) = self.runtime.lock() {
                let _ = rt.pointer_button(
                    tridim_core::input::PointerButton::Left,
                    pressed,
                    screen,
                    self.now_ms(),
                );
            }
        }
    }

    fn on_touch(&mut self, touch: winit::event::Touch) {
        use winit::event::TouchPhase as WPhase;
        let (x, y) = (touch.location.x, touch.location.y);
        let screen = self.screen((x, y));
        let Some(screen) = screen else { return };
        let resolved = self.target_at(screen).map(|(t, _)| t);
        let phase = match touch.phase {
            WPhase::Started => TouchPhase::Down,
            WPhase::Moved => TouchPhase::Move,
            WPhase::Ended => TouchPhase::Up,
            WPhase::Cancelled => TouchPhase::Cancel,
        };
        if std::env::var_os("TRIDIM_INPUT_DEBUG").is_some() {
            eprintln!(
                "nested: touch phase={phase:?} loc=({x:.1},{y:.1}) screen={screen:?} target={resolved:?} inner={:?}",
                self.window.as_ref().map(|w| w.inner_size())
            );
        }
        if let Some(Target::WindowContent { node }) = resolved {
            let dims = self
                .runtime
                .lock()
                .ok()
                .and_then(|rt| rt.surface_texture(node).map(|t| (t.width, t.height)));
            if let Some((w, h)) = dims {
                if let Some((_, uv)) = self.target_at(screen) {
                    let lx = uv.x as f64 * w as f64;
                    let ly = uv.y as f64 * h as f64;
                    if self.focused_app != Some(node.0) {
                        if let Ok(mut rt) = self.runtime.lock() {
                            let _ =
                                rt.focus_node(Some(node), tridim_api::types::FocusReason::Touch);
                        }
                        self.host.focus_node(node);
                        self.focused_app = Some(node.0);
                    }
                    match phase {
                        TouchPhase::Down => self.host.touch_down(touch.id as u32, lx, ly),
                        TouchPhase::Move => self.host.touch_move(touch.id as u32, lx, ly),
                        TouchPhase::Up | TouchPhase::Cancel => self.host.touch_up(touch.id as u32),
                    }
                    return;
                }
            }
        }
        if phase == TouchPhase::Down {
            // A touch on empty space dismisses open menus/popups.
            self.host.dismiss_popups();
        }
        if let Ok(mut rt) = self.runtime.lock() {
            let contact = TouchContact {
                id: touch.id,
                pos: screen,
                phase,
                time_ms: self.now_ms(),
                pressure: touch.force.map(|f| f.normalized() as f32).unwrap_or(1.0),
                major_mm: 8.0,
                pen: false,
            };
            let _ = rt.dispatch(tridim_core::input::InputEvent::Touch {
                contact,
                target: resolved.unwrap_or(Target::Background),
            });
        }
    }

    fn on_key(&mut self, event: &winit::event::KeyEvent) {
        if event.repeat {
            return;
        }
        let pressed = event.state == ElementState::Pressed;
        let logical = event.logical_key.as_ref();
        let super_down = self.modifiers.super_key();
        if super_down {
            match logical {
                winit::keyboard::Key::Named(winit::keyboard::NamedKey::Space) if pressed => {
                    if let Ok(mut rt) = self.runtime.lock() {
                        rt.input.toggle_mode();
                    }
                    return;
                }
                winit::keyboard::Key::Named(winit::keyboard::NamedKey::Tab) if pressed => {
                    if let Ok(mut rt) = self.runtime.lock() {
                        rt.overview();
                    }
                    return;
                }
                _ => {}
            }
        }
        let app_focused = self.runtime.lock().ok().is_some_and(|rt| {
            rt.focus
                .is_some_and(|node| rt.surface_texture(node).is_some())
        });
        if pressed && !app_focused {
            if let PhysicalKey::Code(code) = event.physical_key {
                if let Some(command) = navigation_command(code, self.modifiers) {
                    self.apply_navigation(command);
                    return;
                }
            }
        }
        if let PhysicalKey::Code(code) = event.physical_key {
            if let Some(evdev) = evdev_key(code) {
                if app_focused {
                    self.host.key(evdev, pressed);
                }
            }
        }
    }

    fn apply_navigation(&mut self, command: NavCommand) {
        if std::env::var_os("TRIDIM_INPUT_DEBUG").is_some() {
            eprintln!("nested: nav {command:?}");
        }
        let Ok(mut rt) = self.runtime.lock() else {
            return;
        };
        match command {
            NavCommand::View(preset) => rt.set_view(preset),
            NavCommand::FrameAll => rt.frame_all(),
            NavCommand::FrameSelected => {
                rt.select_focused();
                rt.frame_selected();
            }
            NavCommand::Gizmo(mode) => {
                rt.select_focused();
                rt.set_gizmo_mode(mode);
            }
            NavCommand::ToggleMode => {
                let mode = rt.input.toggle_mode();
                if mode == tridim_core::input::InteractionMode::Navigate {
                    rt.select_node(None);
                }
            }
            NavCommand::Clear => rt.select_node(None),
        }
    }

    fn draw(&mut self) {
        if self.frame_failed {
            return;
        }
        let (Some(window), Some(surface)) = (self.window.as_ref(), self.surface.as_mut()) else {
            return;
        };
        let size = window.inner_size();
        if size.width == 0 || size.height == 0 {
            return;
        }
        let image = {
            let Ok(rt) = self.runtime.lock() else { return };
            let (rw, rh) = render_extent(rt.viewport);
            render(
                &rt,
                rw,
                rh,
                tridim_compositor::RenderOptions {
                    supersample: 1,
                    draw_shell: true,
                    draw_gizmo: true,
                },
            )
        };
        let width = NonZeroU32::new(size.width).unwrap();
        let height = NonZeroU32::new(size.height).unwrap();
        if surface.resize(width, height).is_err() {
            return;
        }
        let Ok(mut buffer) = surface.buffer_mut() else {
            return;
        };
        for y in 0..size.height {
            let sy = (y as u64 * image.height as u64 / size.height as u64) as u32;
            for x in 0..size.width {
                let sx = (x as u64 * image.width as u64 / size.width as u64) as u32;
                let i = ((sy.min(image.height - 1) * image.width + sx.min(image.width - 1)) * 4)
                    as usize;
                let r = image.pixels[i] as u32;
                let g = image.pixels[i + 1] as u32;
                let b = image.pixels[i + 2] as u32;
                buffer[(y * size.width + x) as usize] = (r << 16) | (g << 8) | b;
            }
        }
        if buffer.present().is_err() {
            self.frame_failed = true;
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum NavCommand {
    View(ViewPreset),
    FrameAll,
    FrameSelected,
    Gizmo(GizmoMode),
    ToggleMode,
    Clear,
}

/// Blender-style navigation shortcuts. They only run when no application has
/// keyboard focus, so typing in a terminal still produces normal characters;
/// Super+Space/Tab remain global.
fn navigation_command(code: KeyCode, mods: ModifiersState) -> Option<NavCommand> {
    let ctrl = mods.control_key();
    Some(match code {
        KeyCode::Numpad1 => NavCommand::View(if ctrl {
            ViewPreset::Back
        } else {
            ViewPreset::Front
        }),
        KeyCode::Numpad3 => NavCommand::View(if ctrl {
            ViewPreset::Left
        } else {
            ViewPreset::Right
        }),
        KeyCode::Numpad7 => NavCommand::View(if ctrl {
            ViewPreset::Bottom
        } else {
            ViewPreset::Top
        }),
        KeyCode::Home => NavCommand::FrameAll,
        KeyCode::NumpadDecimal | KeyCode::KeyF => NavCommand::FrameSelected,
        KeyCode::KeyG => NavCommand::Gizmo(GizmoMode::Translate),
        KeyCode::KeyR => NavCommand::Gizmo(GizmoMode::Rotate),
        KeyCode::KeyS => NavCommand::Gizmo(GizmoMode::Scale),
        KeyCode::Tab => NavCommand::ToggleMode,
        KeyCode::Escape => NavCommand::Clear,
        _ => return None,
    })
}

fn core_modifiers(mods: ModifiersState) -> Modifiers {
    Modifiers {
        alt: mods.alt_key(),
        ctrl: mods.control_key(),
        shift: mods.shift_key(),
        logo: mods.super_key(),
    }
}

/// Maps a physical window position into the logical scene viewport. The
/// physical/logical split is what makes 1.25x fractional scaling keep touch
/// targets aligned with the rendered scene.
fn to_viewport(
    pos: (f64, f64),
    physical: winit::dpi::PhysicalSize<u32>,
    vp: Viewport,
) -> Option<glam::Vec2> {
    if physical.width == 0 || physical.height == 0 || vp.width <= 0.0 || vp.height <= 0.0 {
        return None;
    }
    Some(glam::Vec2::new(
        (pos.0 / physical.width as f64) as f32 * vp.width,
        (pos.1 / physical.height as f64) as f32 * vp.height,
    ))
}

/// Chooses the CPU render size: cap the width, keep the viewport aspect.
fn render_extent(vp: Viewport) -> (u32, u32) {
    let rw = vp.width.clamp(16.0, MAX_RENDER_WIDTH) as u32;
    let rh = (vp.height * rw as f32 / vp.width).max(16.0) as u32;
    (rw, rh)
}

fn evdev_key(code: KeyCode) -> Option<u32> {
    Some(match code {
        KeyCode::Escape => 1,
        KeyCode::Digit1 => 2,
        KeyCode::Digit2 => 3,
        KeyCode::Digit3 => 4,
        KeyCode::Digit4 => 5,
        KeyCode::Digit5 => 6,
        KeyCode::Digit6 => 7,
        KeyCode::Digit7 => 8,
        KeyCode::Digit8 => 9,
        KeyCode::Digit9 => 10,
        KeyCode::Digit0 => 11,
        KeyCode::Minus => 12,
        KeyCode::Equal => 13,
        KeyCode::Backspace => 14,
        KeyCode::Tab => 15,
        KeyCode::KeyQ => 16,
        KeyCode::KeyW => 17,
        KeyCode::KeyE => 18,
        KeyCode::KeyR => 19,
        KeyCode::KeyT => 20,
        KeyCode::KeyY => 21,
        KeyCode::KeyU => 22,
        KeyCode::KeyI => 23,
        KeyCode::KeyO => 24,
        KeyCode::KeyP => 25,
        KeyCode::BracketLeft => 26,
        KeyCode::BracketRight => 27,
        KeyCode::Enter => 28,
        KeyCode::ControlLeft => 29,
        KeyCode::KeyA => 30,
        KeyCode::KeyS => 31,
        KeyCode::KeyD => 32,
        KeyCode::KeyF => 33,
        KeyCode::KeyG => 34,
        KeyCode::KeyH => 35,
        KeyCode::KeyJ => 36,
        KeyCode::KeyK => 37,
        KeyCode::KeyL => 38,
        KeyCode::Semicolon => 39,
        KeyCode::Quote => 40,
        KeyCode::Backquote => 41,
        KeyCode::ShiftLeft => 42,
        KeyCode::Backslash => 43,
        KeyCode::KeyZ => 44,
        KeyCode::KeyX => 45,
        KeyCode::KeyC => 46,
        KeyCode::KeyV => 47,
        KeyCode::KeyB => 48,
        KeyCode::KeyN => 49,
        KeyCode::KeyM => 50,
        KeyCode::Comma => 51,
        KeyCode::Period => 52,
        KeyCode::Slash => 53,
        KeyCode::ShiftRight => 54,
        KeyCode::NumpadMultiply => 55,
        KeyCode::AltLeft => 56,
        KeyCode::Space => 57,
        KeyCode::CapsLock => 58,
        KeyCode::F1 => 59,
        KeyCode::F2 => 60,
        KeyCode::F3 => 61,
        KeyCode::F4 => 62,
        KeyCode::F5 => 63,
        KeyCode::F6 => 64,
        KeyCode::F7 => 65,
        KeyCode::F8 => 66,
        KeyCode::F9 => 67,
        KeyCode::F10 => 68,
        KeyCode::NumLock => 69,
        KeyCode::ScrollLock => 70,
        KeyCode::Numpad7 => 71,
        KeyCode::Home => 102,
        KeyCode::ArrowUp => 103,
        KeyCode::PageUp => 104,
        KeyCode::ArrowLeft => 105,
        KeyCode::ArrowRight => 106,
        KeyCode::End => 107,
        KeyCode::ArrowDown => 108,
        KeyCode::PageDown => 109,
        KeyCode::Insert => 110,
        KeyCode::Delete => 111,
        KeyCode::AltRight => 100,
        KeyCode::ControlRight => 97,
        KeyCode::SuperLeft => 125,
        KeyCode::SuperRight => 126,
        _ => return None,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn linux_evdev_mapping_covers_common_keys() {
        assert_eq!(evdev_key(KeyCode::KeyA), Some(30));
        assert_eq!(evdev_key(KeyCode::Space), Some(57));
        assert_eq!(evdev_key(KeyCode::Enter), Some(28));
        assert_eq!(evdev_key(KeyCode::SuperLeft), Some(125));
        assert_eq!(evdev_key(KeyCode::F12), None);
    }
    #[test]
    fn blender_navigation_shortcuts() {
        let plain = ModifiersState::empty();
        assert_eq!(
            navigation_command(KeyCode::Numpad1, plain),
            Some(NavCommand::View(ViewPreset::Front))
        );
        assert_eq!(
            navigation_command(KeyCode::Numpad3, plain),
            Some(NavCommand::View(ViewPreset::Right))
        );
        assert_eq!(
            navigation_command(KeyCode::Numpad7, plain),
            Some(NavCommand::View(ViewPreset::Top))
        );
        assert_eq!(
            navigation_command(KeyCode::Numpad1, ModifiersState::CONTROL),
            Some(NavCommand::View(ViewPreset::Back))
        );
        assert_eq!(
            navigation_command(KeyCode::NumpadDecimal, plain),
            Some(NavCommand::FrameSelected)
        );
        assert_eq!(
            navigation_command(KeyCode::KeyG, plain),
            Some(NavCommand::Gizmo(GizmoMode::Translate))
        );
        assert_eq!(
            navigation_command(KeyCode::KeyR, plain),
            Some(NavCommand::Gizmo(GizmoMode::Rotate))
        );
        assert_eq!(
            navigation_command(KeyCode::KeyS, plain),
            Some(NavCommand::Gizmo(GizmoMode::Scale))
        );
        assert_eq!(
            navigation_command(KeyCode::Home, plain),
            Some(NavCommand::FrameAll)
        );
        assert_eq!(
            navigation_command(KeyCode::Tab, plain),
            Some(NavCommand::ToggleMode)
        );
        assert_eq!(
            navigation_command(KeyCode::Escape, plain),
            Some(NavCommand::Clear)
        );
        assert_eq!(navigation_command(KeyCode::KeyA, plain), None);
    }

    #[test]
    fn fractional_scale_touch_maps_into_logical_viewport() {
        // HDMI touchscreen: 1920x1200 physical at scale 1.25 -> 1536x960.
        let vp = Viewport::new(1536.0, 960.0, 1.25);
        let physical = winit::dpi::PhysicalSize::new(1920, 1200);
        let mapped = to_viewport((960.0, 600.0), physical, vp).unwrap();
        assert!((mapped.x - 768.0).abs() < 0.01);
        assert!((mapped.y - 480.0).abs() < 0.01);
        assert_eq!(render_extent(vp), (1280, 800));
    }

    #[test]
    fn unscaled_window_renders_at_native_size_and_zero_sizes_are_ignored() {
        let vp = Viewport::new(1280.0, 720.0, 1.0);
        assert_eq!(render_extent(vp), (1280, 720));
        let empty = winit::dpi::PhysicalSize::new(0, 0);
        assert!(to_viewport((10.0, 10.0), empty, vp).is_none());
    }
}
