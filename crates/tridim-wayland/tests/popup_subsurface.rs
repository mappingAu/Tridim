//! Real-client test for TD-026: xdg_popup and wl_subsurface compositing.
//!
//! A real `wayland-client` process creates a toplevel, a synchronous
//! subsurface and an xdg_popup. The test asserts that all three reach the
//! Tridim scene as separate, correctly positioned planes, that the popup wins
//! the depth test over its parent and the subsurface, that input reaches the
//! popup, and that clicking outside dismisses it with `popup_done`.

use std::io::Write;
use std::os::fd::AsFd;
use std::os::unix::net::UnixStream;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use glam::Vec3;
use wayland_client::protocol::{
    wl_buffer, wl_compositor, wl_pointer, wl_registry, wl_seat, wl_shm, wl_shm_pool,
    wl_subcompositor, wl_subsurface, wl_surface,
};
use wayland_client::{delegate_noop, Connection, Dispatch, Proxy, QueueHandle, WEnum};
use wayland_protocols::xdg::shell::client::{
    xdg_popup, xdg_positioner, xdg_surface, xdg_toplevel, xdg_wm_base,
};

use tridim_compositor::Runtime;
use tridim_config::Config;
use tridim_core::camera::Viewport;
use tridim_core::scene::{NodeId, NodeKind};
use tridim_wayland::{WaylandHost, WaylandHostOptions};

const TOPLEVEL_SIZE: (i32, i32) = (320, 200);
const POPUP_SIZE: (i32, i32) = (80, 60);
const POPUP_POS: (i32, i32) = (10, 10);
const SUBSURFACE_SIZE: (i32, i32) = (64, 48);
const SUBSURFACE_POS: (i32, i32) = (40, 30);

/// The xdg_surface event has a different meaning for a popup than for a
/// toplevel; the user data tells the two apart.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Role {
    Toplevel,
    Popup,
}

struct Client {
    compositor: Option<wl_compositor::WlCompositor>,
    subcompositor: Option<wl_subcompositor::WlSubcompositor>,
    shm: Option<wl_shm::WlShm>,
    seat: Option<wl_seat::WlSeat>,
    pointer: Option<wl_pointer::WlPointer>,

    wm_base: Option<xdg_wm_base::XdgWmBase>,
    toplevel_surface: Option<wl_surface::WlSurface>,
    toplevel_xdg: Option<xdg_surface::XdgSurface>,
    toplevel: Option<xdg_toplevel::XdgToplevel>,

    popup_surface: Option<wl_surface::WlSurface>,
    popup_xdg: Option<xdg_surface::XdgSurface>,
    popup: Option<xdg_popup::XdgPopup>,
    popup_serial: Option<u32>,

    sub_surface: Option<wl_surface::WlSurface>,
    sub: Option<wl_subsurface::WlSubsurface>,

    ready: bool,
    popup_configured: bool,
    popup_done: bool,
    pointer_entered: Option<wl_surface::WlSurface>,

    pools: Vec<wl_shm_pool::WlShmPool>,
    buffers: Vec<wl_buffer::WlBuffer>,
}

impl Client {
    fn new() -> Self {
        Self {
            compositor: None,
            subcompositor: None,
            shm: None,
            seat: None,
            pointer: None,
            wm_base: None,
            toplevel_surface: None,
            toplevel_xdg: None,
            toplevel: None,
            popup_surface: None,
            popup_xdg: None,
            popup: None,
            popup_serial: None,
            sub_surface: None,
            sub: None,
            ready: false,
            popup_configured: false,
            popup_done: false,
            pointer_entered: None,
            pools: Vec::new(),
            buffers: Vec::new(),
        }
    }

    fn init_toplevel(&mut self, qh: &QueueHandle<Self>) {
        if self.toplevel_surface.is_some() {
            return;
        }
        let (Some(compositor), Some(wm_base)) = (self.compositor.clone(), self.wm_base.clone())
        else {
            return;
        };
        let surface = compositor.create_surface(qh, ());
        let xdg = wm_base.get_xdg_surface(&surface, qh, Role::Toplevel);
        let toplevel = xdg.get_toplevel(qh, ());
        toplevel.set_title("popup host".into());
        toplevel.set_app_id("org.tridim.PopupTest".into());
        surface.commit();
        self.toplevel_surface = Some(surface);
        self.toplevel_xdg = Some(xdg);
        self.toplevel = Some(toplevel);
    }

    /// Creates a `wl_subsurface` of the toplevel, positioned at a known
    /// offset and painted a solid colour.
    fn create_subsurface(&mut self, qh: &QueueHandle<Self>) {
        if self.sub_surface.is_some() {
            return;
        }
        let (Some(compositor), Some(subcompositor), Some(parent), Some(shm)) = (
            self.compositor.clone(),
            self.subcompositor.clone(),
            self.toplevel_surface.clone(),
            self.shm.clone(),
        ) else {
            return;
        };
        let surface = compositor.create_surface(qh, ());
        let sub = subcompositor.get_subsurface(&surface, &parent, qh, ());
        sub.set_position(SUBSURFACE_POS.0, SUBSURFACE_POS.1);
        if let Some(buffer) =
            self.solid_buffer(&shm, SUBSURFACE_SIZE.0, SUBSURFACE_SIZE.1, [0, 255, 0], qh)
        {
            surface.attach(Some(&buffer), 0, 0);
            surface.damage_buffer(0, 0, SUBSURFACE_SIZE.0, SUBSURFACE_SIZE.1);
        }
        surface.commit();
        // Subsurfaces are synchronous by default: the parent commit applies
        // the child's cached state.
        parent.commit();
        self.sub_surface = Some(surface);
        self.sub = Some(sub);
    }

    /// Creates an xdg_popup anchored inside the toplevel, positioned with a
    /// positioner. The buffer is attached in the configure handler, as the
    /// protocol requires.
    fn create_popup(&mut self, qh: &QueueHandle<Self>) {
        let (Some(compositor), Some(wm_base), Some(parent)) = (
            self.compositor.clone(),
            self.wm_base.clone(),
            self.toplevel_xdg.clone(),
        ) else {
            return;
        };
        let positioner = wm_base.create_positioner(qh, ());
        positioner.set_size(POPUP_SIZE.0, POPUP_SIZE.1);
        positioner.set_anchor_rect(POPUP_POS.0, POPUP_POS.1, 1, 1);
        positioner.set_anchor(xdg_positioner::Anchor::TopLeft);
        positioner.set_gravity(xdg_positioner::Gravity::BottomRight);

        let surface = compositor.create_surface(qh, ());
        let xdg = wm_base.get_xdg_surface(&surface, qh, Role::Popup);
        let popup = xdg.get_popup(Some(&parent), &positioner, qh, ());
        surface.commit();
        self.popup_surface = Some(surface);
        self.popup_xdg = Some(xdg);
        self.popup = Some(popup);
    }

    /// Repaints the popup with a new solid colour (a normal client frame).
    fn repaint_popup(&mut self, qh: &QueueHandle<Self>, rgb: [u8; 3]) {
        let (Some(surface), Some(shm)) = (self.popup_surface.clone(), self.shm.clone()) else {
            return;
        };
        if let Some(buffer) = self.solid_buffer(&shm, POPUP_SIZE.0, POPUP_SIZE.1, rgb, qh) {
            surface.attach(Some(&buffer), 0, 0);
            surface.damage_buffer(0, 0, POPUP_SIZE.0, POPUP_SIZE.1);
            surface.commit();
        }
    }

    /// Takes the explicit grab the way a menu does after its configure.
    fn grab_popup(&self) {
        if let (Some(popup), Some(seat), Some(serial)) =
            (&self.popup, &self.seat, self.popup_serial)
        {
            popup.grab(seat, serial);
        }
    }

    /// Allocates an ARGB8888 buffer filled with `rgb` (client-side BGRA order).
    fn solid_buffer(
        &mut self,
        shm: &wl_shm::WlShm,
        width: i32,
        height: i32,
        rgb: [u8; 3],
        qh: &QueueHandle<Self>,
    ) -> Option<wl_buffer::WlBuffer> {
        let stride = width * 4;
        let size = (stride * height) as usize;
        let mut file = tempfile::tempfile().ok()?;
        let mut pixels = Vec::with_capacity(size);
        for _ in 0..width * height {
            pixels.extend_from_slice(&[rgb[2], rgb[1], rgb[0], 255]);
        }
        file.write_all(&pixels).ok()?;
        file.flush().ok()?;
        let pool = shm.create_pool(file.as_fd(), size as i32, qh, ());
        let buffer = pool.create_buffer(0, width, height, stride, wl_shm::Format::Argb8888, qh, ());
        self.pools.push(pool);
        self.buffers.push(buffer.clone());
        Some(buffer)
    }
}

impl Dispatch<wl_registry::WlRegistry, ()> for Client {
    fn event(
        state: &mut Self,
        registry: &wl_registry::WlRegistry,
        event: wl_registry::Event,
        _: &(),
        _: &Connection,
        qh: &QueueHandle<Self>,
    ) {
        if let wl_registry::Event::Global {
            name, interface, ..
        } = event
        {
            match interface.as_str() {
                "wl_compositor" => state.compositor = Some(registry.bind(name, 4, qh, ())),
                "wl_subcompositor" => state.subcompositor = Some(registry.bind(name, 1, qh, ())),
                "wl_shm" => state.shm = Some(registry.bind(name, 1, qh, ())),
                "wl_seat" => state.seat = Some(registry.bind(name, 1, qh, ())),
                "xdg_wm_base" => state.wm_base = Some(registry.bind(name, 1, qh, ())),
                _ => {}
            }
            state.init_toplevel(qh);
        }
    }
}

impl Dispatch<wl_compositor::WlCompositor, ()> for Client {
    fn event(
        _: &mut Self,
        _: &wl_compositor::WlCompositor,
        _: <wl_compositor::WlCompositor as wayland_client::Proxy>::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
    }
}

impl Dispatch<wl_subcompositor::WlSubcompositor, ()> for Client {
    fn event(
        _: &mut Self,
        _: &wl_subcompositor::WlSubcompositor,
        _: <wl_subcompositor::WlSubcompositor as wayland_client::Proxy>::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
    }
}

delegate_noop!(Client: ignore wl_surface::WlSurface);
delegate_noop!(Client: ignore wl_subsurface::WlSubsurface);
delegate_noop!(Client: ignore wl_shm::WlShm);
delegate_noop!(Client: ignore wl_shm_pool::WlShmPool);
delegate_noop!(Client: ignore wl_buffer::WlBuffer);
delegate_noop!(Client: ignore xdg_positioner::XdgPositioner);

impl Dispatch<wl_seat::WlSeat, ()> for Client {
    fn event(
        state: &mut Self,
        seat: &wl_seat::WlSeat,
        event: wl_seat::Event,
        _: &(),
        _: &Connection,
        qh: &QueueHandle<Self>,
    ) {
        if let wl_seat::Event::Capabilities {
            capabilities: WEnum::Value(capabilities),
        } = event
        {
            if capabilities.contains(wl_seat::Capability::Pointer) && state.pointer.is_none() {
                state.pointer = Some(seat.get_pointer(qh, ()));
            }
        }
    }
}

impl Dispatch<xdg_wm_base::XdgWmBase, ()> for Client {
    fn event(
        _: &mut Self,
        wm_base: &xdg_wm_base::XdgWmBase,
        event: xdg_wm_base::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        if let xdg_wm_base::Event::Ping { serial } = event {
            wm_base.pong(serial);
        }
    }
}

impl Dispatch<xdg_surface::XdgSurface, Role> for Client {
    fn event(
        state: &mut Self,
        xdg_surface: &xdg_surface::XdgSurface,
        event: xdg_surface::Event,
        role: &Role,
        _: &Connection,
        qh: &QueueHandle<Self>,
    ) {
        let xdg_surface::Event::Configure { serial } = event else {
            return;
        };
        xdg_surface.ack_configure(serial);
        match role {
            Role::Toplevel => {
                state.ready = true;
                if let (Some(surface), Some(shm)) =
                    (state.toplevel_surface.clone(), state.shm.clone())
                {
                    if let Some(buffer) =
                        state.solid_buffer(&shm, TOPLEVEL_SIZE.0, TOPLEVEL_SIZE.1, [40, 40, 40], qh)
                    {
                        surface.attach(Some(&buffer), 0, 0);
                        surface.damage_buffer(0, 0, TOPLEVEL_SIZE.0, TOPLEVEL_SIZE.1);
                        surface.commit();
                    }
                }
            }
            Role::Popup => {
                state.popup_serial = Some(serial);
                if let (Some(surface), Some(shm)) = (state.popup_surface.clone(), state.shm.clone())
                {
                    if let Some(buffer) =
                        state.solid_buffer(&shm, POPUP_SIZE.0, POPUP_SIZE.1, [255, 0, 0], qh)
                    {
                        surface.attach(Some(&buffer), 0, 0);
                        surface.damage_buffer(0, 0, POPUP_SIZE.0, POPUP_SIZE.1);
                        surface.commit();
                        state.popup_configured = true;
                    }
                }
            }
        }
    }
}

impl Dispatch<xdg_toplevel::XdgToplevel, ()> for Client {
    fn event(
        _: &mut Self,
        _: &xdg_toplevel::XdgToplevel,
        _: xdg_toplevel::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
    }
}

impl Dispatch<xdg_popup::XdgPopup, ()> for Client {
    fn event(
        state: &mut Self,
        _: &xdg_popup::XdgPopup,
        event: xdg_popup::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        match event {
            xdg_popup::Event::PopupDone => state.popup_done = true,
            xdg_popup::Event::Repositioned { .. } | xdg_popup::Event::Configure { .. } => {}
            _ => {}
        }
    }
}

impl Dispatch<wl_pointer::WlPointer, ()> for Client {
    fn event(
        state: &mut Self,
        _: &wl_pointer::WlPointer,
        event: wl_pointer::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        if let wl_pointer::Event::Enter { surface, .. } = event {
            state.pointer_entered = Some(surface);
        }
    }
}

fn surface_nodes(runtime: &Runtime) -> Vec<(NodeId, String)> {
    runtime
        .scene
        .nodes()
        .filter_map(|node| match &node.kind {
            NodeKind::Surface2d(_) => Some((node.id, node.name.clone())),
            _ => None,
        })
        .collect()
}

fn find_node(runtime: &Runtime, prefix: &str) -> Option<NodeId> {
    runtime
        .scene
        .nodes()
        .find(|node| node.name.starts_with(prefix))
        .map(|node| node.id)
}

fn solid_pixel(runtime: &Runtime, image: &tridim_compositor::Image, world: Vec3) -> [u8; 4] {
    let viewport = Viewport::new(320.0, 200.0, 1.0);
    let screen = runtime
        .camera
        .camera
        .project(world, viewport)
        .expect("sample inside the viewport");
    image.pixel(
        (screen.x.round() as i32).clamp(0, 319) as u32,
        (screen.y.round() as i32).clamp(0, 199) as u32,
    )
}

#[test]
fn real_popup_and_subsurface_are_composited_and_popup_dismissed() {
    let dir = tempfile::tempdir().unwrap();
    // Smithay writes the XKB keymap to a tempfile under XDG_RUNTIME_DIR.
    std::env::set_var("XDG_RUNTIME_DIR", dir.path());
    let socket = dir.path().join("wayland-popup.sock");
    let runtime = Arc::new(Mutex::new(Runtime::new(
        Config::default(),
        Viewport::new(1280.0, 720.0, 1.0),
    )));
    let host = WaylandHost::start(runtime.clone(), WaylandHostOptions::new(&socket)).unwrap();

    let stream = UnixStream::connect(host.socket_path()).unwrap();
    let conn = Connection::from_socket(stream).unwrap();
    let mut queue = conn.new_event_queue();
    let qh = queue.handle();
    conn.display().get_registry(&qh, ());
    let mut client = Client::new();

    let deadline = Instant::now() + Duration::from_secs(5);
    while Instant::now() < deadline && !client.ready {
        queue.blocking_dispatch(&mut client).unwrap();
    }
    assert!(client.ready, "toplevel did not receive configure");

    while Instant::now() < deadline {
        queue.roundtrip(&mut client).unwrap();
        if runtime.lock().unwrap().windows.len() == 1 {
            break;
        }
        std::thread::sleep(Duration::from_millis(10));
    }
    let toplevel_node = {
        let rt = runtime.lock().unwrap();
        assert_eq!(rt.windows.len(), 1, "host did not map the toplevel");
        *rt.windows.keys().next().unwrap()
    };

    client.create_subsurface(&qh);
    client.create_popup(&qh);

    let deadline = Instant::now() + Duration::from_secs(5);
    while Instant::now() < deadline {
        queue.roundtrip(&mut client).unwrap();
        let mapped = surface_nodes(&runtime.lock().unwrap()).len();
        if client.popup_configured && mapped == 3 {
            break;
        }
        std::thread::sleep(Duration::from_millis(10));
    }
    assert!(client.popup_configured, "popup did not receive configure");
    {
        let rt = runtime.lock().unwrap();
        assert_eq!(
            surface_nodes(&rt).len(),
            3,
            "expected toplevel, popup and subsurface planes: {:?}",
            surface_nodes(&rt)
        );
    }
    client.grab_popup();

    // Geometry: popup and subsurface are children of the toplevel node and sit
    // at the positioner/subsurface offsets converted to metres.
    {
        let rt = runtime.lock().unwrap();
        let popup_node = find_node(&rt, "popup ").expect("popup scene node");
        let sub_node = find_node(&rt, "subsurface ").expect("subsurface scene node");
        let toplevel = rt.scene.get(toplevel_node).unwrap();
        let size = toplevel.kind.size().unwrap();
        let texture = rt.surface_texture(toplevel_node).expect("toplevel texture");
        let sx = size.x / texture.width as f32;
        let sy = size.y / texture.height as f32;
        let pivot = toplevel.pivot();

        let popup = rt.scene.get(popup_node).unwrap();
        assert_eq!(popup.parent, Some(toplevel_node));
        let expected_popup = pivot
            + Vec3::new(
                -size.x * 0.5 + POPUP_POS.0 as f32 * sx + POPUP_SIZE.0 as f32 * sx * 0.5,
                size.y * 0.5 - POPUP_POS.1 as f32 * sy - POPUP_SIZE.1 as f32 * sy * 0.5,
                0.004,
            );
        assert!(
            (popup.transform.translation - expected_popup).length() < 1.0e-3,
            "popup at {:?}, expected {:?}",
            popup.transform.translation,
            expected_popup
        );

        let sub = rt.scene.get(sub_node).unwrap();
        assert_eq!(sub.parent, Some(toplevel_node));
        let expected_sub = pivot
            + Vec3::new(
                -size.x * 0.5 + SUBSURFACE_POS.0 as f32 * sx + SUBSURFACE_SIZE.0 as f32 * sx * 0.5,
                size.y * 0.5 - SUBSURFACE_POS.1 as f32 * sy - SUBSURFACE_SIZE.1 as f32 * sy * 0.5,
                0.002,
            );
        assert!(
            (sub.transform.translation - expected_sub).length() < 1.0e-3,
            "subsurface at {:?}, expected {:?}",
            sub.transform.translation,
            expected_sub
        );

        let popup_texture = rt.surface_texture(popup_node).unwrap();
        assert_eq!(
            (popup_texture.width, popup_texture.height),
            (POPUP_SIZE.0 as u32, POPUP_SIZE.1 as u32)
        );
        assert_eq!(&popup_texture.rgba[0..4], &[255, 0, 0, 255], "popup pixels");
        let sub_texture = rt.surface_texture(sub_node).unwrap();
        assert_eq!(
            &sub_texture.rgba[0..4],
            &[0, 255, 0, 255],
            "subsurface pixels"
        );
    }

    // Render through the software compositor: the popup wins the depth test
    // over the parent, and the subsurface and background are visible where the
    // popup does not cover them.
    {
        let mut rt = runtime.lock().unwrap();
        let centre = rt
            .scene
            .world_position(toplevel_node, Some(rt.camera.camera.position()))
            .unwrap();
        rt.camera.camera.target = centre;
        rt.camera.camera.pitch = 0.0;
        rt.camera.camera.distance = 2.2;
        let camera_pos = rt.camera.camera.position();
        let image = tridim_compositor::render(
            &rt,
            320,
            200,
            tridim_compositor::RenderOptions {
                supersample: 1,
                draw_shell: false,
                draw_gizmo: false,
            },
        );
        let popup_node = find_node(&rt, "popup ").unwrap();
        let sub_node = find_node(&rt, "subsurface ").unwrap();
        let popup_world = rt.scene.world_matrix(popup_node, Some(camera_pos)).unwrap();
        let sub_world = rt.scene.world_matrix(sub_node, Some(camera_pos)).unwrap();
        let toplevel_world = rt
            .scene
            .world_matrix(toplevel_node, Some(camera_pos))
            .unwrap();
        let toplevel = rt.scene.get(toplevel_node).unwrap();
        let size = toplevel.kind.size().unwrap();
        let texture = rt.surface_texture(toplevel_node).unwrap();
        let sx = size.x / texture.width as f32;
        let sy = size.y / texture.height as f32;

        // A point inside the popup but outside the subsurface.
        let popup_point = popup_world.transform_point3(Vec3::new(
            (15.0 - (POPUP_POS.0 + POPUP_SIZE.0 / 2) as f32) * sx,
            ((POPUP_POS.1 + POPUP_SIZE.1 / 2) as f32 - 15.0) * sy,
            0.0,
        ));
        let popup_px = solid_pixel(&rt, &image, popup_point);
        assert!(
            popup_px[0] > 200 && popup_px[1] < 40 && popup_px[2] < 40,
            "popup not composited above the window: {popup_px:?}"
        );

        // A point inside the subsurface, outside both popup and window text.
        let sub_point = sub_world.transform_point3(Vec3::new(
            (95.0 - (SUBSURFACE_POS.0 + SUBSURFACE_SIZE.0 / 2) as f32) * sx,
            ((SUBSURFACE_POS.1 + SUBSURFACE_SIZE.1 / 2) as f32 - 74.0) * sy,
            0.0,
        ));
        let sub_px = solid_pixel(&rt, &image, sub_point);
        assert!(
            sub_px[1] > 200 && sub_px[0] < 40 && sub_px[2] < 40,
            "subsurface not composited: {sub_px:?}"
        );

        // The window background remains visible outside both children.
        let bg_point = toplevel_world.transform_point3(Vec3::new(90.0 * sx, -50.0 * sy, 0.0));
        let bg_px = solid_pixel(&rt, &image, bg_point);
        assert!(
            (bg_px[0] as i32 - 40).abs() <= 6
                && (bg_px[1] as i32 - 40).abs() <= 6
                && (bg_px[2] as i32 - 40).abs() <= 6,
            "window background not composited: {bg_px:?}"
        );
    }

    // Repainting the popup must update the same scene node: a per-frame commit
    // that recreated the plane would leak nodes and lose input routing.
    {
        let before = find_node(&runtime.lock().unwrap(), "popup ").expect("popup node");
        client.repaint_popup(&qh, [255, 0, 255]);
        let deadline = Instant::now() + Duration::from_secs(3);
        let mut repainted = false;
        while Instant::now() < deadline {
            queue.roundtrip(&mut client).unwrap();
            repainted = {
                let rt = runtime.lock().unwrap();
                rt.surface_texture(before)
                    .is_some_and(|t| t.rgba.starts_with(&[255, 0, 255, 255]))
            };
            if repainted {
                break;
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        assert!(repainted, "popup repaint did not update the texture");
        let rt = runtime.lock().unwrap();
        assert_eq!(
            surface_nodes(&rt).len(),
            3,
            "a popup repaint created extra planes"
        );
        assert_eq!(
            find_node(&rt, "popup ").unwrap(),
            before,
            "a popup repaint replaced its scene node"
        );
    }

    // Input: focusing the popup plane routes pointer motion to the popup
    // surface, not to the toplevel.
    {
        let deadline = Instant::now() + Duration::from_secs(2);
        while Instant::now() < deadline && client.pointer.is_none() {
            queue.roundtrip(&mut client).unwrap();
        }
        assert!(client.pointer.is_some(), "wl_pointer not bound");
        // The server must have created the pointer resource before the focus
        // command, otherwise it is created after the enter event.
        queue.roundtrip(&mut client).unwrap();
        std::thread::sleep(Duration::from_millis(30));

        let rt = runtime.lock().unwrap();
        let popup_node = find_node(&rt, "popup ").unwrap();
        drop(rt);
        host.focus_node(popup_node);
        std::thread::sleep(Duration::from_millis(100));
        host.pointer_motion(5.0, 5.0);
        let deadline = Instant::now() + Duration::from_secs(2);
        while Instant::now() < deadline && client.pointer_entered.is_none() {
            queue.roundtrip(&mut client).unwrap();
        }
        let entered = client
            .pointer_entered
            .as_ref()
            .expect("pointer enter on the popup");
        assert_eq!(
            entered.id(),
            client.popup_surface.as_ref().unwrap().id(),
            "pointer enter went to the wrong surface"
        );
    }

    // Clicking outside the popup (a focus change to the window) dismisses it:
    // the client receives popup_done and the popup plane leaves the scene, the
    // subsurface stays.
    {
        let rt = runtime.lock().unwrap();
        let popup_node = find_node(&rt, "popup ").unwrap();
        let sub_node = find_node(&rt, "subsurface ").unwrap();
        drop(rt);
        host.focus_node(toplevel_node);
        let deadline = Instant::now() + Duration::from_secs(3);
        while Instant::now() < deadline && !client.popup_done {
            queue.roundtrip(&mut client).unwrap();
            std::thread::sleep(Duration::from_millis(10));
        }
        assert!(client.popup_done, "popup_done not delivered");
        std::thread::sleep(Duration::from_millis(50));
        let rt = runtime.lock().unwrap();
        assert!(
            rt.scene.get(popup_node).is_none(),
            "popup plane was not removed on dismissal"
        );
        assert!(
            rt.scene.get(sub_node).is_some(),
            "subsurface was removed with the popup"
        );
    }

    // Background clicks use the explicit dismiss command; a client may open a
    // fresh popup afterwards (another menu), which must map again.
    {
        client.popup_done = false;
        client.popup_configured = false;
        client.create_popup(&qh);
        let deadline = Instant::now() + Duration::from_secs(5);
        while Instant::now() < deadline {
            queue.roundtrip(&mut client).unwrap();
            let popups = {
                let rt = runtime.lock().unwrap();
                surface_nodes(&rt).len()
            };
            if client.popup_configured && popups == 3 {
                break;
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        assert!(client.popup_configured, "second popup did not map");
        host.dismiss_popups();
        let deadline = Instant::now() + Duration::from_secs(3);
        while Instant::now() < deadline && !client.popup_done {
            queue.roundtrip(&mut client).unwrap();
            std::thread::sleep(Duration::from_millis(10));
        }
        assert!(
            client.popup_done,
            "explicit dismiss did not send popup_done"
        );
        std::thread::sleep(Duration::from_millis(50));
        let rt = runtime.lock().unwrap();
        assert_eq!(
            surface_nodes(&rt).len(),
            2,
            "explicit dismiss left the second popup mapped"
        );
    }

    drop(host);
}
