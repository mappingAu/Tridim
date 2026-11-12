//! Minimal Rust 3D-layer client.
//!
//! Start a server first:
//! `cargo run -p tridim-cli -- run --demo-windows 2 --probe-layers --socket /tmp/tridim-demo.sock`
//! then run this example.

use std::time::{Duration, Instant};

use anyhow::{Context, Result};
use tridim_api::types::{
    Color, ContentSource, Geometry, LayerDeclaration, LayerEventKind, LayerTransform, Material,
    SceneDescription, SceneNode,
};
use tridim_api::{Client, ClientError, ClientOptions};

fn scene() -> SceneDescription {
    SceneDescription {
        nodes: vec![SceneNode::mesh(
            "cube",
            Geometry::cube(0.5),
            Material::pbr(Color::rgb(0.15, 0.7, 1.0)),
        )],
        ..Default::default()
    }
}

fn main() -> Result<()> {
    let socket = std::env::args()
        .nth(1)
        .unwrap_or_else(|| "/tmp/tridim-demo.sock".into());
    let mut client = Client::connect(&socket, ClientOptions::named("cube-layer-example"))
        .with_context(|| format!("connect to {socket}"))?;
    println!(
        "connected to {} session {}",
        client.welcome().server_name,
        client.session().0
    );
    let declaration = LayerDeclaration::new("example-cube", ContentSource::scene(scene()))
        .transform(LayerTransform::at([0.0, 1.35, -0.2]).facing_camera())
        .world_size([0.8, 0.8, 0.8]);
    let layer = client.create_layer(declaration)?;
    println!("created layer {layer:?}");

    match client.camera(layer) {
        Ok(pose) => println!(
            "camera: position {:?}, distance {:.2} m, {:.0}° fov",
            pose.position, pose.distance, pose.fov_y_deg
        ),
        Err(ClientError::CapabilityDenied(cap)) => {
            println!("camera permission not granted: {cap:?}")
        }
        Err(e) => return Err(e.into()),
    }

    client.set_read_timeout(Some(Duration::from_millis(16)))?;
    let start = Instant::now();
    let mut last_print = Instant::now();
    while start.elapsed() < Duration::from_secs(10) {
        let t = start.elapsed().as_secs_f32();
        let q = glam::Quat::from_rotation_y(t * 0.8).to_array();
        client.set_transform(
            layer,
            LayerTransform {
                rotation: q,
                ..LayerTransform::at([0.0, 1.35, -0.2]).facing_camera()
            },
        )?;
        match client.next_event() {
            Ok((_, event)) => {
                if last_print.elapsed() > Duration::from_millis(150) {
                    match event.kind {
                        LayerEventKind::Touch(t) => {
                            println!(
                                "touch: {} point(s), first={:?}",
                                t.points.len(),
                                t.points.first().map(|p| p.phase)
                            );
                        }
                        LayerEventKind::Focus { focused, .. } => {
                            println!("focus: {focused}");
                        }
                        other => println!("event: {other:?}"),
                    }
                    last_print = Instant::now();
                }
            }
            Err(ClientError::Transport(tridim_api::TransportError::Io(e)))
                if e.kind() == std::io::ErrorKind::WouldBlock
                    || e.kind() == std::io::ErrorKind::TimedOut => {}
            Err(e) => return Err(e.into()),
        }
        std::thread::sleep(Duration::from_millis(20));
    }
    client.destroy_layer(layer)?;
    println!("destroyed layer");
    Ok(())
}
