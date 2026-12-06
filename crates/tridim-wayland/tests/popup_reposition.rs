//! Real-client regression test for xdg_popup repositioning and popup-of-popup
//! stacking.
//!
//! A real `wayland-client` process maps a toplevel and an xdg_popup anchored at
//! `(10, 10)`, then calls `xdg_popup.reposition` with a positioner that moves
//! the popup to `(60, 40)`. The test asserts that the *same* scene node moves
//! to the new offset while keeping its texture.
//!
//! It then opens a nested popup parented to the first popup's xdg_surface and
//! asserts that its scene node is a child of the first popup node and that the
//! popup depth offset stacks it in front of its parent (0.004 m per level).

use std::io::Write;
use std::os::fd::AsFd;
use std::os::unix::net::UnixStream;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use glam::Vec3;
use wayland_client::protocol::{
    wl_buffer, wl_compositor, wl_registry, wl_shm, wl_shm_pool, wl_surface,
};
use wayland_client::{delegate_noop, Connection, Dispatch, EventQueue, QueueHandle};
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
const POPUP_NEW_POS: (i32, i32) = (60, 40);
const NESTED_SIZE: (i32, i32) = (40, 30);
const NESTED_POS: (i32, i32) = (5, 5);

/// Matches `POPUP_DEPTH_M` in the host: the local +Z offset of one popup level.
const POPUP_DEPTH_M: f32 = 0.004;
/// Geometry is compared in metres; layout arithmetic stays well below this.
const EPSILON: f32 = 1.0e-3;

const REPOSITION_TOKEN: u32 = 0x5eed;

/// The xdg_surface event has a different meaning for each role; the user data
/// tells them apart.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Role {
    Toplevel,
    Popup,
    Nested,
}

struct Client {
    compositor: Option<wl_compositor::WlCompositor>,
    shm: Option<wl_shm::WlShm>,
    wm_base: Option<xdg_wm_base::XdgWmBase>,

    toplevel_surface: Option<wl_surface::WlSurface>,
    toplevel_xdg: Option<xdg_surface::XdgSurface>,
    toplevel: Option<xdg_toplevel::XdgToplevel>,

    popup_surface: Option<wl_surface::WlSurface>,
    popup_xdg: Option<xdg_surface::XdgSurface>,
    popup: Option<xdg_popup::XdgPopup>,

    nested_surface: Option<wl_surface::WlSurface>,
    nested_xdg: Option<xdg_surface::XdgSurface>,
    nested: Option<xdg_popup::XdgPopup>,

    ready: bool,
    popup_configured: bool,
    popup_configures: u32,
    popup_repositioned: bool,
    nested_configured: bool,

    pools: Vec<wl_shm_pool::WlShmPool>,
    buffers: Vec<wl_buffer::WlBuffer>,
}

impl Client {
    fn new() -> Self {
        Self {
            compositor: None,
            shm: None,
            wm_base: None,
            toplevel_surface: None,
            toplevel_xdg: None,
            toplevel: None,
            popup_surface: None,
            popup_xdg: None,
            popup: None,
            nested_surface: None,
            nested_xdg: None,
            nested: None,
            ready: false,
            popup_configured: false,
            popup_configures: 0,
            popup_repositioned: false,
            nested_configured: false,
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
        toplevel.set_title("popup reposition host".into());
        toplevel.set_app_id("org.tridim.PopupRepositionTest".into());
        surface.commit();
        self.toplevel_surface = Some(surface);
        self.toplevel_xdg = Some(xdg);
        self.toplevel = Some(toplevel);
    }

    /// Creates the first popup, anchored at `POPUP_POS` inside the toplevel.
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
        // Required for the surface to be repositionable (xdg_positioner v3).
        positioner.set_reactive();

        let surface = compositor.create_surface(qh, ());
        let xdg = wm_base.get_xdg_surface(&surface, qh, Role::Popup);
        let popup = xdg.get_popup(Some(&parent), &positioner, qh, Role::Popup);
        surface.commit();
        self.popup_surface = Some(surface);
        self.popup_xdg = Some(xdg);
        self.popup = Some(popup);
    }

    /// Move the first popup to `POPUP_NEW_POS` via `xdg_popup.reposition`.
    fn reposition_popup(&self, qh: &QueueHandle<Self>) {
        let (Some(wm_base), Some(popup)) = (self.wm_base.clone(), self.popup.clone()) else {
            return;
        };
        let positioner = wm_base.create_positioner(qh, ());
        positioner.set_size(POPUP_SIZE.0, POPUP_SIZE.1);
        positioner.set_anchor_rect(POPUP_NEW_POS.0, POPUP_NEW_POS.1, 1, 1);
        positioner.set_anchor(xdg_positioner::Anchor::TopLeft);
        positioner.set_gravity(xdg_positioner::Gravity::BottomRight);
        positioner.set_reactive();
        popup.reposition(&positioner, REPOSITION_TOKEN);
    }

    /// Creates a second popup parented to the first popup's xdg_surface.
    fn create_nested_popup(&mut self, qh: &QueueHandle<Self>) {
        let (Some(compositor), Some(wm_base), Some(parent)) = (
            self.compositor.clone(),
            self.wm_base.clone(),
            self.popup_xdg.clone(),
        ) else {
            return;
        };
        let positioner = wm_base.create_positioner(qh, ());
        positioner.set_size(NESTED_SIZE.0, NESTED_SIZE.1);
        positioner.set_anchor_rect(NESTED_POS.0, NESTED_POS.1, 1, 1);
        positioner.set_anchor(xdg_positioner::Anchor::TopLeft);
        positioner.set_gravity(xdg_positioner::Gravity::BottomRight);
        positioner.set_reactive();

        let surface = compositor.create_surface(qh, ());
        let xdg = wm_base.get_xdg_surface(&surface, qh, Role::Nested);
        let popup = xdg.get_popup(Some(&parent), &positioner, qh, Role::Nested);
        surface.commit();
        self.nested_surface = Some(surface);
        self.nested_xdg = Some(xdg);
        self.nested = Some(popup);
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
                "wl_shm" => state.shm = Some(registry.bind(name, 1, qh, ())),
                // xdg_popup.reposition needs xdg_wm_base version 3.
                "xdg_wm_base" => state.wm_base = Some(registry.bind(name, 3, qh, ())),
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

delegate_noop!(Client: ignore wl_surface::WlSurface);
delegate_noop!(Client: ignore wl_shm::WlShm);
delegate_noop!(Client: ignore wl_shm_pool::WlShmPool);
delegate_noop!(Client: ignore wl_buffer::WlBuffer);
delegate_noop!(Client: ignore xdg_positioner::XdgPositioner);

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
        // Ack before committing: xdg-shell only applies the (re)configured
        // geometry once the client acknowledges the matching serial.
        xdg_surface.ack_configure(serial);
        let (surface, size, rgb) = match role {
            Role::Toplevel => (state.toplevel_surface.clone(), TOPLEVEL_SIZE, [40, 40, 40]),
            Role::Popup => {
                state.popup_configures += 1;
                (state.popup_surface.clone(), POPUP_SIZE, [255, 0, 0])
            }
            Role::Nested => (state.nested_surface.clone(), NESTED_SIZE, [0, 255, 0]),
        };
        let (Some(surface), Some(shm)) = (surface, state.shm.clone()) else {
            return;
        };
        let Some(buffer) = state.solid_buffer(&shm, size.0, size.1, rgb, qh) else {
            return;
        };
        surface.attach(Some(&buffer), 0, 0);
        surface.damage_buffer(0, 0, size.0, size.1);
        surface.commit();
        match role {
            Role::Toplevel => state.ready = true,
            Role::Popup => state.popup_configured = true,
            Role::Nested => state.nested_configured = true,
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

impl Dispatch<xdg_popup::XdgPopup, Role> for Client {
    fn event(
        state: &mut Self,
        _: &xdg_popup::XdgPopup,
        event: xdg_popup::Event,
        role: &Role,
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        match event {
            xdg_popup::Event::Repositioned { token } => {
                if *role == Role::Popup && token == REPOSITION_TOKEN {
                    state.popup_repositioned = true;
                }
            }
            xdg_popup::Event::Configure { .. } | xdg_popup::Event::PopupDone => {}
            _ => {}
        }
    }
}

fn surface_nodes(runtime: &Runtime) -> Vec<NodeId> {
    runtime
        .scene
        .nodes()
        .filter(|node| matches!(&node.kind, NodeKind::Surface2d(_)))
        .map(|node| node.id)
        .collect()
}

/// The translation the host's child-surface placement produces for a popup
/// sitting at `offset` in its parent's buffer pixels, mirroring
/// `Runtime::place_child_surface` (which derives metres from the parent plane
/// size and buffer size).
fn expected_child_translation(
    runtime: &Runtime,
    parent: NodeId,
    offset: (i32, i32),
    size: (i32, i32),
    depth_m: f32,
) -> Vec3 {
    let parent_node = runtime.scene.get(parent).expect("parent scene node");
    let parent_size = parent_node.kind.size().expect("parent plane size");
    let texture = runtime
        .surface_texture(parent)
        .expect("parent surface texture");
    let sx = parent_size.x / texture.width as f32;
    let sy = parent_size.y / texture.height as f32;
    let pivot = parent_node.pivot();
    pivot
        + Vec3::new(
            -parent_size.x * 0.5 + offset.0 as f32 * sx + size.0 as f32 * sx * 0.5,
            parent_size.y * 0.5 - offset.1 as f32 * sy - size.1 as f32 * sy * 0.5,
            depth_m,
        )
}

/// Dispatches events until `predicate` holds or the timeout expires.
fn pump_until(
    queue: &mut EventQueue<Client>,
    client: &mut Client,
    runtime: &Arc<Mutex<Runtime>>,
    timeout: Duration,
    mut predicate: impl FnMut(&Client, &Runtime) -> bool,
) -> bool {
    let deadline = Instant::now() + timeout;
    loop {
        queue.roundtrip(client).unwrap();
        {
            let rt = runtime.lock().unwrap();
            if predicate(client, &rt) {
                return true;
            }
        }
        if Instant::now() >= deadline {
            return false;
        }
        std::thread::sleep(Duration::from_millis(10));
    }
}

#[test]
fn popup_reposition_moves_scene_node_and_nested_popup_stacks_above_it() {
    let dir = tempfile::tempdir().unwrap();
    // Smithay writes the XKB keymap to a tempfile under XDG_RUNTIME_DIR.
    std::env::set_var("XDG_RUNTIME_DIR", dir.path());
    let socket = dir.path().join("wayland-popup-reposition.sock");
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

    // -- Map the toplevel. --------------------------------------------------
    assert!(
        pump_until(
            &mut queue,
            &mut client,
            &runtime,
            Duration::from_secs(5),
            |client, _| client.ready,
        ),
        "toplevel did not receive configure"
    );
    assert!(
        pump_until(
            &mut queue,
            &mut client,
            &runtime,
            Duration::from_secs(5),
            |_, rt| rt.windows.len() == 1,
        ),
        "host did not map the toplevel"
    );
    let toplevel_node = *runtime.lock().unwrap().windows.keys().next().unwrap();

    // -- Map the popup at its initial position. -----------------------------
    client.create_popup(&qh);
    assert!(
        pump_until(
            &mut queue,
            &mut client,
            &runtime,
            Duration::from_secs(5),
            |client, rt| client.popup_configured && surface_nodes(rt).len() == 2,
        ),
        "popup did not map at its initial position"
    );
    let popup_node = {
        let rt = runtime.lock().unwrap();
        let nodes = surface_nodes(&rt);
        assert_eq!(
            nodes.len(),
            2,
            "expected toplevel and popup planes: {nodes:?}"
        );
        *nodes
            .iter()
            .find(|id| **id != toplevel_node)
            .expect("popup scene node")
    };
    {
        let rt = runtime.lock().unwrap();
        let expected =
            expected_child_translation(&rt, toplevel_node, POPUP_POS, POPUP_SIZE, POPUP_DEPTH_M);
        let popup = rt.scene.get(popup_node).expect("popup scene node");
        assert_eq!(
            popup.parent,
            Some(toplevel_node),
            "initial popup is not a child of the toplevel"
        );
        assert!(
            (popup.transform.translation - expected).length() < EPSILON,
            "initial popup at {:?}, expected {expected:?}",
            popup.transform.translation
        );
    }

    // -- Scenario A: xdg_popup.reposition moves the same scene node. --------
    let configures_before = client.popup_configures;
    client.reposition_popup(&qh);
    assert!(
        pump_until(
            &mut queue,
            &mut client,
            &runtime,
            Duration::from_secs(5),
            |client, _| client.popup_repositioned && client.popup_configures > configures_before,
        ),
        "popup did not receive repositioned + configure after xdg_popup.reposition"
    );
    let expected_repositioned = expected_child_translation(
        &runtime.lock().unwrap(),
        toplevel_node,
        POPUP_NEW_POS,
        POPUP_SIZE,
        POPUP_DEPTH_M,
    );
    assert!(
        pump_until(
            &mut queue,
            &mut client,
            &runtime,
            Duration::from_secs(5),
            |_, rt| {
                rt.scene.get(popup_node).is_some_and(|node| {
                    (node.transform.translation - expected_repositioned).length() < EPSILON
                })
            },
        ),
        "popup scene node did not move to the repositioned offset"
    );
    {
        let rt = runtime.lock().unwrap();
        // The reposition commit must update the existing plane, not replace it.
        assert_eq!(
            surface_nodes(&rt).len(),
            2,
            "reposition recreated or removed scene planes: {:?}",
            surface_nodes(&rt)
        );
        let popup = rt
            .scene
            .get(popup_node)
            .expect("reposition removed the popup scene node");
        assert_eq!(
            popup.parent,
            Some(toplevel_node),
            "popup lost its toplevel parent after repositioning"
        );
        assert!(
            (popup.transform.translation - expected_repositioned).length() < EPSILON,
            "popup at {:?} after reposition, expected {expected_repositioned:?}",
            popup.transform.translation
        );
        let texture = rt
            .surface_texture(popup_node)
            .expect("popup texture was lost on reposition");
        assert_eq!(
            (texture.width, texture.height),
            (POPUP_SIZE.0 as u32, POPUP_SIZE.1 as u32),
            "popup texture size changed on reposition"
        );
        assert_eq!(
            &texture.rgba[0..4],
            &[255, 0, 0, 255],
            "popup pixels were not retained through reposition"
        );
    }

    // -- Scenario B: a popup parented to the first popup stacks above it. ---
    client.create_nested_popup(&qh);
    assert!(
        pump_until(
            &mut queue,
            &mut client,
            &runtime,
            Duration::from_secs(5),
            |client, rt| client.nested_configured && surface_nodes(rt).len() == 3,
        ),
        "nested popup did not map"
    );
    let nested_node = {
        let rt = runtime.lock().unwrap();
        let nodes = surface_nodes(&rt);
        assert_eq!(
            nodes.len(),
            3,
            "expected toplevel, popup and nested popup planes: {nodes:?}"
        );
        *nodes
            .iter()
            .find(|id| **id != toplevel_node && **id != popup_node)
            .expect("nested popup scene node")
    };
    {
        let rt = runtime.lock().unwrap();
        let nested = rt.scene.get(nested_node).expect("nested popup node");
        // A popup of a popup is a scene child of its parent popup's node, so it
        // follows the first popup when it moves.
        assert_eq!(
            nested.parent,
            Some(popup_node),
            "nested popup is not parented to the first popup's scene node"
        );
        let expected =
            expected_child_translation(&rt, popup_node, NESTED_POS, NESTED_SIZE, POPUP_DEPTH_M);
        assert!(
            (nested.transform.translation - expected).length() < EPSILON,
            "nested popup at {:?}, expected {expected:?}",
            nested.transform.translation
        );

        // The local +Z offset puts it in front of its parent popup; world depth
        // accumulates one popup step per nesting level.
        assert!(
            (nested.transform.translation.z - POPUP_DEPTH_M).abs() < 1.0e-6,
            "nested popup local depth is {:?}, expected {POPUP_DEPTH_M}",
            nested.transform.translation.z
        );
        let popup_world_z = rt
            .scene
            .world_position(popup_node, None)
            .expect("popup world position")
            .z;
        let nested_world_z = rt
            .scene
            .world_position(nested_node, None)
            .expect("nested popup world position")
            .z;
        assert!(
            nested_world_z > popup_world_z,
            "nested popup world depth {nested_world_z} is not above the popup depth {popup_world_z}"
        );
        assert!(
            (nested_world_z - popup_world_z - POPUP_DEPTH_M).abs() < EPSILON,
            "nested popup stacks at {:?} above its parent, expected {POPUP_DEPTH_M}",
            nested_world_z - popup_world_z
        );

        let texture = rt
            .surface_texture(nested_node)
            .expect("nested popup texture");
        assert_eq!(
            (texture.width, texture.height),
            (NESTED_SIZE.0 as u32, NESTED_SIZE.1 as u32),
            "nested popup texture size does not match its buffer"
        );
        assert_eq!(
            &texture.rgba[0..4],
            &[0, 255, 0, 255],
            "nested popup pixels"
        );
    }

    drop(host);
}
