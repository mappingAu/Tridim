//! End-to-end test over a real Unix socket: submit a 3D layer, let the headless
//! compositor probe it with a synthetic touch, and assert focus/touch events
//! come back through the protocol.

use std::time::Duration;

use tridim_api::types::{
    Capability, Color, ContentSource, FocusReason, Geometry, LayerEventKind, LayerTransform,
    Material, SceneDescription, SceneNode,
};
use tridim_api::{Client, ClientError, ClientOptions, TransportError};
use tridim_compositor::{HeadlessOptions, HeadlessServer, Runtime};
use tridim_config::Config;
use tridim_core::camera::Viewport;

fn scene_cube() -> SceneDescription {
    SceneDescription {
        nodes: vec![SceneNode::mesh(
            "cube",
            Geometry::cube(0.5),
            Material::unlit(Color::rgb(0.2, 0.7, 1.0)),
        )],
        ..Default::default()
    }
}

#[test]
fn create_layer_probe_events_destroy() {
    let dir = tempfile::tempdir().unwrap();
    let socket = dir.path().join("tridim.sock");
    let runtime = Runtime::new(Config::default(), Viewport::new(1600.0, 900.0, 1.0));
    let server = HeadlessServer::start(
        runtime,
        &socket,
        HeadlessOptions {
            probe_layers: true,
            ..Default::default()
        },
    )
    .unwrap();

    let options = ClientOptions::named("e2e")
        .capability(Capability::CameraPose)
        .capability(Capability::Hover)
        .capability(Capability::Touch)
        .capability(Capability::Gesture);
    let mut client = Client::connect(server.path(), options).unwrap();
    client
        .set_read_timeout(Some(Duration::from_secs(3)))
        .unwrap();
    assert_eq!(client.welcome().peer_uid, unsafe { libc::getuid() });

    let declaration =
        tridim_api::types::LayerDeclaration::new("e2e-cube", ContentSource::scene(scene_cube()))
            .transform(LayerTransform::at([0.0, 1.25, 0.0]).facing_camera())
            .world_size([0.8, 0.8, 0.8]);
    let layer = client.create_layer(declaration).unwrap();

    let mut saw_focus = false;
    let mut saw_touch = false;
    let mut saw_gesture = false;
    loop {
        match client.next_event() {
            Ok((event_layer, event)) => {
                assert_eq!(event_layer, layer);
                match event.kind {
                    LayerEventKind::Focus { focused, reason } => {
                        assert!(focused);
                        assert_eq!(reason, FocusReason::Touch);
                        saw_focus = true;
                    }
                    LayerEventKind::Touch(touch) => {
                        assert!(!touch.points.is_empty());
                        assert!(touch.points[0].point.is_some());
                        saw_touch = true;
                    }
                    LayerEventKind::Gesture(gesture)
                        if gesture.gesture == tridim_api::types::GestureType::Tap =>
                    {
                        saw_gesture = true;
                    }
                    LayerEventKind::Gesture(_) => {}
                    _ => {}
                }
                if saw_focus && saw_touch && saw_gesture {
                    break;
                }
            }
            Err(ClientError::Transport(TransportError::Io(e)))
                if e.kind() == std::io::ErrorKind::WouldBlock
                    || e.kind() == std::io::ErrorKind::TimedOut =>
            {
                panic!("timed out waiting for probe events (focus={saw_focus} touch={saw_touch} gesture={saw_gesture})");
            }
            Err(e) => panic!("unexpected client error: {e}"),
        }
    }

    let camera = client.camera(layer).unwrap();
    assert!(camera.distance > 0.0);
    assert_eq!(camera.viewport_px, [1600.0, 900.0]);

    client.destroy_layer(layer).unwrap();
    drop(client);
    drop(server);
}
