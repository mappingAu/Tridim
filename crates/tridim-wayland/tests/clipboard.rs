//! Real-client clipboard test (TD-004): two Wayland clients exchange a
//! selection through the Tridim host.
//!
//! Client A maps a toplevel, takes keyboard focus, creates a data source and
//! sets the clipboard. Client B maps, takes focus, receives the offer, asks for
//! `text/plain;charset=utf-8` and reads the bytes A writes. No compositor-side
//! storage is involved: this is the wl_data_device relay path that real
//! toolkits (foot, GTK, Qt) use.

use std::io::{Read, Write};
use std::os::fd::{AsFd, AsRawFd, FromRawFd, OwnedFd};
use std::os::unix::net::UnixStream;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use wayland_client::protocol::{
    wl_buffer, wl_compositor, wl_data_device, wl_data_device_manager, wl_data_offer,
    wl_data_source, wl_registry, wl_seat, wl_shm, wl_shm_pool, wl_surface,
};
use wayland_client::{
    delegate_noop, event_created_child, Connection, Dispatch, Proxy, QueueHandle,
};
use wayland_protocols::xdg::shell::client::{xdg_surface, xdg_toplevel, xdg_wm_base};

use tridim_compositor::Runtime;
use tridim_config::Config;
use tridim_core::camera::Viewport;
use tridim_core::scene::NodeId;
use tridim_wayland::{WaylandHost, WaylandHostOptions};

const MIME: &str = "text/plain;charset=utf-8";
const PAYLOAD: &str = "TRIDIM_CLIPBOARD_OK";

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Role {
    Source,
    Sink,
}

struct Peer {
    role: Role,
    compositor: Option<wl_compositor::WlCompositor>,
    shm: Option<wl_shm::WlShm>,
    seat: Option<wl_seat::WlSeat>,
    wm_base: Option<xdg_wm_base::XdgWmBase>,
    manager: Option<wl_data_device_manager::WlDataDeviceManager>,
    surface: Option<wl_surface::WlSurface>,
    xdg: Option<xdg_surface::XdgSurface>,
    toplevel: Option<xdg_toplevel::XdgToplevel>,
    buffer: Option<wl_buffer::WlBuffer>,
    pool: Option<wl_shm_pool::WlShmPool>,
    device: Option<wl_data_device::WlDataDevice>,
    source: Option<wl_data_source::WlDataSource>,
    offer: Option<wl_data_offer::WlDataOffer>,
    selected: Option<wl_data_offer::WlDataOffer>,
    mimes: Vec<String>,
    configured: bool,
    source_sent: bool,
}

impl Peer {
    fn new(role: Role) -> Self {
        Self {
            role,
            compositor: None,
            shm: None,
            seat: None,
            wm_base: None,
            manager: None,
            surface: None,
            xdg: None,
            toplevel: None,
            buffer: None,
            pool: None,
            device: None,
            source: None,
            offer: None,
            selected: None,
            mimes: Vec::new(),
            configured: false,
            source_sent: false,
        }
    }

    fn init(&mut self, qh: &QueueHandle<Self>) {
        if self.surface.is_some() {
            return;
        }
        let (Some(compositor), Some(wm_base), Some(shm), Some(seat), Some(manager)) = (
            self.compositor.clone(),
            self.wm_base.clone(),
            self.shm.clone(),
            self.seat.clone(),
            self.manager.clone(),
        ) else {
            return;
        };
        let surface = compositor.create_surface(qh, ());
        let xdg = wm_base.get_xdg_surface(&surface, qh, ());
        let toplevel = xdg.get_toplevel(qh, ());
        toplevel.set_title(
            match self.role {
                Role::Source => "clipboard source",
                Role::Sink => "clipboard sink",
            }
            .into(),
        );
        surface.commit();
        let (w, h, stride) = (160i32, 100i32, 160 * 4);
        let size = (stride * h) as usize;
        let mut file = tempfile::tempfile().unwrap();
        file.write_all(&vec![40u8; size]).unwrap();
        let pool = shm.create_pool(file.as_fd(), size as i32, qh, ());
        let buffer = pool.create_buffer(0, w, h, stride, wl_shm::Format::Xrgb8888, qh, ());
        self.device = Some(manager.get_data_device(&seat, qh, ()));
        self.surface = Some(surface);
        self.xdg = Some(xdg);
        self.toplevel = Some(toplevel);
        self.buffer = Some(buffer);
        self.pool = Some(pool);
    }

    fn set_selection(&mut self, qh: &QueueHandle<Self>) {
        let (Some(device), Some(manager)) = (self.device.clone(), self.manager.clone()) else {
            return;
        };
        let source = manager.create_data_source(qh, ());
        source.offer(MIME.to_string());
        source.offer("text/plain".to_string());
        device.set_selection(Some(&source), 0);
        self.source = Some(source);
    }
}

impl Dispatch<wl_registry::WlRegistry, ()> for Peer {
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
                "wl_data_device_manager" => state.manager = Some(registry.bind(name, 3, qh, ())),
                _ => {}
            }
            state.init(qh);
        }
    }
}

impl Dispatch<wl_compositor::WlCompositor, ()> for Peer {
    fn event(
        _: &mut Self,
        _: &wl_compositor::WlCompositor,
        _: <wl_compositor::WlCompositor as Proxy>::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
    }
}
delegate_noop!(Peer: ignore wl_surface::WlSurface);
delegate_noop!(Peer: ignore wl_shm::WlShm);
delegate_noop!(Peer: ignore wl_shm_pool::WlShmPool);
delegate_noop!(Peer: ignore wl_buffer::WlBuffer);
delegate_noop!(Peer: ignore wl_data_device_manager::WlDataDeviceManager);

impl Dispatch<wl_seat::WlSeat, ()> for Peer {
    fn event(
        _: &mut Self,
        _: &wl_seat::WlSeat,
        _: wl_seat::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
    }
}
impl Dispatch<xdg_wm_base::XdgWmBase, ()> for Peer {
    fn event(
        _: &mut Self,
        wm: &xdg_wm_base::XdgWmBase,
        event: xdg_wm_base::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        if let xdg_wm_base::Event::Ping { serial } = event {
            wm.pong(serial);
        }
    }
}
impl Dispatch<xdg_surface::XdgSurface, ()> for Peer {
    fn event(
        state: &mut Self,
        xdg: &xdg_surface::XdgSurface,
        event: xdg_surface::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        if let xdg_surface::Event::Configure { serial } = event {
            xdg.ack_configure(serial);
            state.configured = true;
            if let (Some(surface), Some(buffer)) = (&state.surface, &state.buffer) {
                surface.attach(Some(buffer), 0, 0);
                surface.commit();
            }
        }
    }
}
impl Dispatch<xdg_toplevel::XdgToplevel, ()> for Peer {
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

impl Dispatch<wl_data_device::WlDataDevice, ()> for Peer {
    fn event(
        state: &mut Self,
        _: &wl_data_device::WlDataDevice,
        event: wl_data_device::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        match event {
            wl_data_device::Event::DataOffer { id } => state.offer = Some(id),
            wl_data_device::Event::Selection { id } => state.selected = id,
            _ => {}
        }
    }

    event_created_child!(Peer, wl_data_device::WlDataDevice, [
        0 => (wl_data_offer::WlDataOffer, ()),
    ]);
}

impl Dispatch<wl_data_source::WlDataSource, ()> for Peer {
    fn event(
        state: &mut Self,
        _: &wl_data_source::WlDataSource,
        event: wl_data_source::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        if let wl_data_source::Event::Send { mime_type, fd } = event {
            let mut file = std::fs::File::from(fd);
            if mime_type == MIME || mime_type == "text/plain" {
                let _ = file.write_all(PAYLOAD.as_bytes());
                state.source_sent = true;
            }
        }
    }
}

impl Dispatch<wl_data_offer::WlDataOffer, ()> for Peer {
    fn event(
        state: &mut Self,
        _: &wl_data_offer::WlDataOffer,
        event: wl_data_offer::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        if let wl_data_offer::Event::Offer { mime_type } = event {
            state.mimes.push(mime_type);
        }
    }
}

#[test]
fn two_clients_exchange_clipboard_text() {
    let dir = tempfile::tempdir().unwrap();
    std::env::set_var("XDG_RUNTIME_DIR", dir.path());
    let socket = dir.path().join("wayland-clipboard.sock");
    let runtime = Arc::new(Mutex::new(Runtime::new(
        Config::default(),
        Viewport::new(1280.0, 720.0, 1.0),
    )));
    let host = WaylandHost::start(runtime.clone(), WaylandHostOptions::new(&socket)).unwrap();

    // Two independent Wayland connections and event queues.
    let (mut source, mut source_queue, source_conn) = connect_peer(&host, Role::Source);
    let _source_node = map_and_focus(&host, &runtime, &mut source, &mut source_queue);
    source.set_selection(&source_queue.handle());
    source_queue.roundtrip(&mut source).unwrap();

    let (mut sink, mut sink_queue, sink_conn) = connect_peer(&host, Role::Sink);
    let sink_node = map_and_focus(&host, &runtime, &mut sink, &mut sink_queue);
    host.focus_node(sink_node);
    std::thread::sleep(Duration::from_millis(150));

    let deadline = Instant::now() + Duration::from_secs(5);
    while Instant::now() < deadline && sink.selected.is_none() {
        source_queue.roundtrip(&mut source).unwrap();
        sink_queue.roundtrip(&mut sink).unwrap();
        std::thread::sleep(Duration::from_millis(10));
    }
    assert!(
        sink.selected.is_some(),
        "sink received no selection offer: mimes={:?}",
        sink.mimes
    );
    assert!(
        sink.mimes.iter().any(|m| m == MIME),
        "offer lacks {MIME}: {:?}",
        sink.mimes
    );

    let mut fds = [0i32; 2];
    assert_eq!(unsafe { libc::pipe(fds.as_mut_ptr()) }, 0);
    let mut read_end = unsafe { std::fs::File::from_raw_fd(fds[0]) };
    let write_end = unsafe { OwnedFd::from_raw_fd(fds[1]) };
    sink.selected
        .as_ref()
        .unwrap()
        .receive(MIME.to_string(), write_end.as_fd());
    drop(write_end);
    let flags = unsafe { libc::fcntl(read_end.as_raw_fd(), libc::F_GETFL) };
    assert!(flags >= 0);
    assert!(
        unsafe {
            libc::fcntl(
                read_end.as_raw_fd(),
                libc::F_SETFL,
                flags | libc::O_NONBLOCK,
            )
        } >= 0
    );

    let deadline = Instant::now() + Duration::from_secs(5);
    let mut buf = Vec::new();
    while Instant::now() < deadline && buf.is_empty() {
        source_queue.roundtrip(&mut source).unwrap();
        sink_queue.roundtrip(&mut sink).unwrap();
        let mut chunk = [0u8; 64];
        match read_end.read(&mut chunk) {
            Ok(0) => break,
            Ok(n) => buf.extend_from_slice(&chunk[..n]),
            Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => {}
            Err(e) => panic!("read failed: {e}"),
        }
        std::thread::sleep(Duration::from_millis(10));
    }
    assert!(source.source_sent, "source never received a send request");
    assert_eq!(String::from_utf8_lossy(&buf), PAYLOAD);

    drop(host);
    drop(source_conn);
    drop(sink_conn);
}

fn connect_peer(
    host: &WaylandHost,
    role: Role,
) -> (Peer, wayland_client::EventQueue<Peer>, Connection) {
    let stream = UnixStream::connect(host.socket_path()).unwrap();
    let conn = Connection::from_socket(stream).unwrap();
    let queue = conn.new_event_queue();
    let qh = queue.handle();
    conn.display().get_registry(&qh, ());
    (Peer::new(role), queue, conn)
}

fn map_and_focus(
    host: &WaylandHost,
    runtime: &Arc<Mutex<Runtime>>,
    peer: &mut Peer,
    queue: &mut wayland_client::EventQueue<Peer>,
) -> NodeId {
    let deadline = Instant::now() + Duration::from_secs(3);
    while Instant::now() < deadline && !peer.configured {
        queue.roundtrip(peer).unwrap();
        // The registry global arrives only after a roundtrip; init() runs then.
    }
    assert!(
        peer.configured,
        "client did not configure (role {:?})",
        peer.role
    );
    while Instant::now() < deadline {
        queue.roundtrip(peer).unwrap();
        if !runtime.lock().unwrap().windows.is_empty() {
            break;
        }
        std::thread::sleep(Duration::from_millis(10));
    }
    let node = *runtime.lock().unwrap().windows.keys().last().unwrap();
    host.focus_node(node);
    node
}
