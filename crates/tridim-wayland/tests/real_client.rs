//! Real xdg-shell/wl_shm client integration test for the Tridim Wayland host.

use std::io::Write;
use std::os::fd::AsFd;
use std::os::unix::net::UnixStream;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use wayland_client::protocol::{
    wl_buffer, wl_compositor, wl_keyboard, wl_pointer, wl_registry, wl_seat, wl_shm, wl_shm_pool,
    wl_surface, wl_touch,
};
use wayland_client::{delegate_noop, Connection, Dispatch, QueueHandle, WEnum};
use wayland_protocols::xdg::shell::client::{xdg_surface, xdg_toplevel, xdg_wm_base};

use tridim_compositor::Runtime;
use tridim_config::Config;
use tridim_core::camera::Viewport;
use tridim_wayland::{WaylandHost, WaylandHostOptions};

struct Client {
    running: bool,
    configured: bool,
    compositor: Option<wl_compositor::WlCompositor>,
    shm: Option<wl_shm::WlShm>,
    wm_base: Option<xdg_wm_base::XdgWmBase>,
    seat: Option<wl_seat::WlSeat>,
    surface: Option<wl_surface::WlSurface>,
    xdg_surface: Option<xdg_surface::XdgSurface>,
    toplevel: Option<xdg_toplevel::XdgToplevel>,
    buffer: Option<wl_buffer::WlBuffer>,
    pointer: Option<wl_pointer::WlPointer>,
    keyboard: Option<wl_keyboard::WlKeyboard>,
    touch: Option<wl_touch::WlTouch>,
    pointer_entered: bool,
    pointer_button: Option<u32>,
    key: Option<u32>,
    touch_down: bool,
}

impl Client {
    fn new() -> Self {
        Self {
            running: true,
            configured: false,
            compositor: None,
            shm: None,
            wm_base: None,
            seat: None,
            surface: None,
            xdg_surface: None,
            toplevel: None,
            buffer: None,
            pointer: None,
            keyboard: None,
            touch: None,
            pointer_entered: false,
            pointer_button: None,
            key: None,
            touch_down: false,
        }
    }

    fn init_surface(&mut self, qh: &QueueHandle<Self>) {
        if self.surface.is_some() {
            return;
        }
        let (Some(compositor), Some(wm_base), Some(shm)) =
            (&self.compositor, &self.wm_base, &self.shm)
        else {
            return;
        };
        let surface = compositor.create_surface(qh, ());
        let xdg_surface = wm_base.get_xdg_surface(&surface, qh, ());
        let toplevel = xdg_surface.get_toplevel(qh, ());
        toplevel.set_title("integration window".into());
        toplevel.set_app_id("org.tridim.Test".into());
        surface.commit();
        self.surface = Some(surface);
        self.xdg_surface = Some(xdg_surface);
        self.toplevel = Some(toplevel);

        let (w, h) = (320i32, 200i32);
        let stride = w * 4;
        let size = (stride * h) as usize;
        let mut file = tempfile::tempfile().unwrap();
        let mut pixels = Vec::with_capacity(size);
        for y in 0..h {
            for x in 0..w {
                let b = (x * 255 / w) as u8;
                let g = (y * 255 / h) as u8;
                pixels.extend_from_slice(&[b, g, 180, 255]);
            }
        }
        file.write_all(&pixels).unwrap();
        file.flush().unwrap();
        let pool = shm.create_pool(file.as_fd(), size as i32, qh, ());
        let buffer = pool.create_buffer(0, w, h, stride, wl_shm::Format::Argb8888, qh, ());
        self.buffer = Some(buffer);
    }

    fn attach_buffer(&self) {
        if let (Some(surface), Some(buffer)) = (&self.surface, &self.buffer) {
            surface.attach(Some(buffer), 0, 0);
            surface.damage_buffer(0, 0, 320, 200);
            surface.commit();
        }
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
                "wl_seat" => state.seat = Some(registry.bind(name, 1, qh, ())),
                "xdg_wm_base" => state.wm_base = Some(registry.bind(name, 1, qh, ())),
                _ => {}
            }
            state.init_surface(qh);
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
            if capabilities.contains(wl_seat::Capability::Keyboard) && state.keyboard.is_none() {
                state.keyboard = Some(seat.get_keyboard(qh, ()));
            }
            if capabilities.contains(wl_seat::Capability::Touch) && state.touch.is_none() {
                state.touch = Some(seat.get_touch(qh, ()));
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

impl Dispatch<xdg_surface::XdgSurface, ()> for Client {
    fn event(
        state: &mut Self,
        xdg_surface: &xdg_surface::XdgSurface,
        event: xdg_surface::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        if let xdg_surface::Event::Configure { serial } = event {
            xdg_surface.ack_configure(serial);
            state.configured = true;
            state.attach_buffer();
        }
    }
}

impl Dispatch<xdg_toplevel::XdgToplevel, ()> for Client {
    fn event(
        state: &mut Self,
        _: &xdg_toplevel::XdgToplevel,
        event: xdg_toplevel::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        if let xdg_toplevel::Event::Close = event {
            state.running = false;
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
        match event {
            wl_pointer::Event::Enter { .. } => state.pointer_entered = true,
            wl_pointer::Event::Button { button, .. } => state.pointer_button = Some(button),
            _ => {}
        }
    }
}

impl Dispatch<wl_keyboard::WlKeyboard, ()> for Client {
    fn event(
        state: &mut Self,
        _: &wl_keyboard::WlKeyboard,
        event: wl_keyboard::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        if let wl_keyboard::Event::Key { key, .. } = event {
            state.key = Some(key);
        }
    }
}

impl Dispatch<wl_touch::WlTouch, ()> for Client {
    fn event(
        state: &mut Self,
        _: &wl_touch::WlTouch,
        event: wl_touch::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        if let wl_touch::Event::Down { .. } = event {
            state.touch_down = true;
        }
    }
}

#[test]
fn real_xdg_client_maps_buffer_and_receives_input() {
    let dir = tempfile::tempdir().unwrap();
    // Smithay writes the XKB keymap to a tempfile in XDG_RUNTIME_DIR (unless
    // the client supports sealed memfds). The evaluation sandbox's real
    // /run/user/1000 is read-only, so point it at the writable test dir.
    std::env::set_var("XDG_RUNTIME_DIR", dir.path());
    let socket = dir.path().join("wayland-tridim.sock");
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

    let deadline = Instant::now() + Duration::from_secs(3);
    while Instant::now() < deadline && (!client.configured || client.buffer.is_none()) {
        queue.blocking_dispatch(&mut client).unwrap();
    }
    assert!(client.configured, "did not receive configure");
    while Instant::now() < deadline {
        queue.roundtrip(&mut client).unwrap();
        if !runtime.lock().unwrap().windows.is_empty() {
            break;
        }
        std::thread::sleep(Duration::from_millis(10));
    }
    let node = {
        let rt = runtime.lock().unwrap();
        assert_eq!(rt.windows.len(), 1, "host did not map the real client");
        let (node, meta) = rt.windows.iter().next().unwrap();
        assert_eq!(meta.app_id, "org.tridim.Test");
        assert_eq!(meta.title, "integration window");
        let texture = rt.surface_texture(*node).expect("texture copied");
        assert_eq!((texture.width, texture.height), (320, 200));
        assert_eq!(&texture.rgba[0..3], &[180, 0, 0]);
        *node
    };

    // Render the mapped client texture through Tridim's software compositor.
    let image = {
        let mut rt = runtime.lock().unwrap();
        let centre = rt
            .scene
            .world_position(node, Some(rt.camera.camera.position()))
            .unwrap();
        rt.camera.camera.target = centre;
        rt.camera.camera.pitch = 0.0;
        rt.camera.camera.distance = 2.2;
        tridim_compositor::render(
            &rt,
            320,
            200,
            tridim_compositor::RenderOptions {
                supersample: 1,
                draw_shell: false,
                draw_gizmo: false,
            },
        )
    };
    if let Some(path) = std::env::var_os("TRIDIM_WAYLAND_SCREENSHOT") {
        image.write_png(path).expect("write real-client screenshot");
    }
    let px = image.pixel(160, 100);
    assert!(
        (px[0] as i32 - 180).abs() <= 4
            && (px[1] as i32 - 127).abs() <= 6
            && (px[2] as i32 - 127).abs() <= 6,
        "real client pixels not composited: {px:?}"
    );

    // Make sure seat devices were bound.
    while (client.pointer.is_none() || client.keyboard.is_none()) && Instant::now() < deadline {
        queue.roundtrip(&mut client).unwrap();
    }
    assert!(client.pointer.is_some(), "wl_pointer not bound");
    assert!(client.keyboard.is_some(), "wl_keyboard not bound");
    // Make sure the server has processed get_keyboard/get_pointer before the
    // focus command, otherwise they are created after the enter event.
    queue.roundtrip(&mut client).unwrap();
    std::thread::sleep(Duration::from_millis(30));

    host.focus_node(node);
    std::thread::sleep(Duration::from_millis(150));
    host.focus_node(node);
    std::thread::sleep(Duration::from_millis(50));
    host.pointer_motion(10.0, 10.0);
    host.pointer_button(0x110, true);
    host.pointer_button(0x110, false);
    host.key(30, true);
    host.key(30, false);
    host.touch_down(1, 20.0, 20.0);
    host.touch_move(1, 24.0, 22.0);
    host.touch_up(1);

    let deadline = Instant::now() + Duration::from_secs(2);
    while Instant::now() < deadline {
        queue.roundtrip(&mut client).unwrap();
        if client.pointer_button.is_some() && client.key.is_some() {
            break;
        }
        std::thread::sleep(Duration::from_millis(10));
    }
    assert!(client.pointer_entered, "pointer enter not delivered");
    assert_eq!(
        client.pointer_button,
        Some(0x110),
        "pointer button not delivered"
    );
    // wl_keyboard.key carries the evdev code: forwarding evdev 30 (KEY_A)
    // arrives as 30. Clients add 8 to get the XKB keycode (38) and decode 'a';
    // an off-by-8 here made every key decode as the wrong character.
    assert_eq!(client.key, Some(30), "keyboard key not delivered");

    drop(host);
}
