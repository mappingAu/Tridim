//! `tridim`: headless reference compositor, config checker, renderer and
//! performance harness. The Wayland session entry point will be added by the
//! platform backend and will use the same runtime.

use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use anyhow::{bail, Context, Result};
use clap::{Parser, Subcommand};
use serde_json::json;

use tridim_api::types::{
    Color, ContentSource, Geometry, LayerDeclaration, LayerTransform, Material, SceneDescription,
    SceneNode,
};
use tridim_compositor::render::{render_to_png, RenderOptions};
use tridim_compositor::{default_session_socket, HeadlessOptions, HeadlessServer, Runtime};
use tridim_config::{Config, ConfigManager, ReloadOutcome};
use tridim_core::camera::Viewport;
use tridim_wayland::{WaylandHost, WaylandHostOptions};

mod drm_demo;

const DEFAULT_CONFIG: &str = include_str!("../../../contrib/tridim.kdl");

#[derive(Parser, Debug)]
#[command(
    name = "tridim",
    version,
    about = "A spatial, touch-first 3D window manager"
)]
struct Cli {
    /// Path to tridim.kdl. Defaults to XDG config, then /etc, then built-ins.
    #[arg(long, global = true, value_name = "FILE")]
    config: Option<PathBuf>,
    #[command(subcommand)]
    command: Command,
}

#[derive(Subcommand, Debug)]
enum Command {
    /// Run the headless compositor and expose the 3D layer API socket.
    Run {
        #[arg(long, value_name = "PATH")]
        socket: Option<PathBuf>,
        /// Number of synthetic 2D windows to add for demos.
        #[arg(long, default_value_t = 4)]
        demo_windows: usize,
        /// Add a sample 3D layer.
        #[arg(long)]
        demo_layer: bool,
        /// Test hook: synthesise a tap after each layer is created.
        #[arg(long, hide = true)]
        probe_layers: bool,
        /// Exit after this many seconds (used by packaging/CI smoke tests).
        #[arg(long, value_name = "SECONDS")]
        duration: Option<u64>,
        /// Allow overlay/fullscreen layers (deny by default).
        #[arg(long)]
        allow_overlay: bool,
        /// Host real xdg-shell clients on a Tridim Wayland socket.
        #[arg(long)]
        wayland: bool,
        /// Path for the nested Wayland socket (implies --wayland).
        #[arg(long, value_name = "PATH")]
        wayland_socket: Option<PathBuf>,
        /// Write the current scene to PNG every N milliseconds while running.
        #[arg(long, value_name = "MS")]
        snapshot_every: Option<u64>,
        /// PNG destination for --snapshot-every (overwritten atomically).
        #[arg(long, value_name = "FILE", default_value = "tridim-live.png")]
        snapshot_out: PathBuf,
    },
    /// Parse, validate and print the effective configuration.
    CheckConfig,
    /// Print the runtime state as JSON.
    Snapshot {
        #[arg(long, default_value_t = 4)]
        demo_windows: usize,
    },
    /// Render one frame to PNG using the deterministic software renderer.
    Render {
        #[arg(long, value_name = "FILE", default_value = "tridim-frame.png")]
        out: PathBuf,
        #[arg(long, default_value_t = 1280)]
        width: u32,
        #[arg(long, default_value_t = 720)]
        height: u32,
        #[arg(long, default_value_t = 2)]
        supersample: u32,
        #[arg(long, default_value_t = 4)]
        demo_windows: usize,
        #[arg(long)]
        no_shell: bool,
        #[arg(long)]
        no_gizmo: bool,
    },
    /// Print the flattened accessibility tree as JSON.
    A11y {
        #[arg(long, default_value_t = 4)]
        demo_windows: usize,
    },
    /// Present the software renderer directly on a DRM/KMS output (P0/M1
    /// bring-up; needs DRM master, so run on a VT or with the greeter stopped).
    DrmDemo {
        #[arg(long, value_name = "PATH", default_value = "/dev/dri/card0")]
        card: PathBuf,
        #[arg(long, default_value_t = 5)]
        seconds: u64,
        #[arg(long, default_value_t = 2)]
        demo_windows: usize,
        /// Also host real xdg-shell/wl_shm clients on a nested Wayland socket.
        #[arg(long)]
        wayland: bool,
        #[arg(long, value_name = "PATH")]
        wayland_socket: Option<PathBuf>,
    },
    /// Render a sequence and report p50/p95/p99 frame time plus a frame-time
    /// histogram. Exits 2 when the p99 gate is exceeded.
    Bench {
        #[arg(long, default_value_t = 24)]
        windows: usize,
        #[arg(long, default_value_t = 4)]
        layers: usize,
        #[arg(long, default_value_t = 120)]
        frames: usize,
        #[arg(long, default_value_t = 960)]
        width: u32,
        #[arg(long, default_value_t = 540)]
        height: u32,
        #[arg(long, default_value_t = 50.0)]
        p99_gate_ms: f64,
        #[arg(long, default_value_t = 1)]
        supersample: u32,
    },
    /// Write the packaged example configuration to the user config directory.
    Init {
        #[arg(long)]
        force: bool,
    },
    /// Print the config path that would be used.
    ConfigPath,
}

fn main() {
    if let Err(err) = run_cli() {
        eprintln!("error: {err:#}");
        std::process::exit(1);
    }
}

fn run_cli() -> Result<()> {
    let cli = Cli::parse();
    match cli.command {
        Command::Run {
            socket,
            demo_windows,
            demo_layer,
            probe_layers,
            duration,
            allow_overlay,
            wayland,
            wayland_socket,
            snapshot_every,
            snapshot_out,
        } => {
            let (config, path) = load_config(cli.config.as_deref())?;
            let mut runtime = Runtime::new(config, Viewport::new(1920.0, 1080.0, 1.0));
            demo(&mut runtime, demo_windows, demo_layer);
            let runtime = Arc::new(Mutex::new(runtime));
            let socket = socket.unwrap_or_else(default_session_socket);
            let wayland_host = if wayland || wayland_socket.is_some() {
                let path = wayland_socket.unwrap_or_else(default_wayland_socket);
                let host = WaylandHost::start(runtime.clone(), WaylandHostOptions::new(&path))
                    .with_context(|| format!("starting Wayland host on {}", path.display()))?;
                println!(
                    "tridim: real Wayland clients: WAYLAND_DISPLAY={}",
                    host.display_name()
                );
                Some(host)
            } else {
                None
            };
            let server = HeadlessServer::start_shared(
                runtime.clone(),
                &socket,
                HeadlessOptions {
                    allow_overlay,
                    probe_layers,
                    ..Default::default()
                },
            )
            .with_context(|| format!("starting server on {}", socket.display()))?;
            println!("tridim: 3D layer API on {}", server.path().display());
            println!(
                "tridim: protocol 1.0; client example: cargo run -p tridim-api --example cube_layer -- {}",
                socket.display()
            );
            if wayland_host.is_none() {
                println!("tridim: add --wayland to host real xdg-shell/SHM applications");
            }
            if let Some(path) = path {
                spawn_config_watcher(path, runtime.clone());
            }
            let start = Instant::now();
            let deadline = duration.map(Duration::from_secs);
            let mut last_snapshot = Instant::now();
            loop {
                if let Some(limit) = deadline {
                    if start.elapsed() >= limit {
                        break;
                    }
                }
                if let Some(every) = snapshot_every {
                    if last_snapshot.elapsed() >= Duration::from_millis(every.max(16)) {
                        last_snapshot = Instant::now();
                        if let Ok(rt) = runtime.lock() {
                            let tmp = snapshot_out.with_extension("png.tmp");
                            if let Err(e) = tridim_compositor::render_to_png(
                                &rt,
                                &tmp,
                                1280,
                                720,
                                tridim_compositor::RenderOptions::default(),
                            ) {
                                eprintln!("snapshot: {e}");
                            } else if let Err(e) = std::fs::rename(&tmp, &snapshot_out) {
                                eprintln!("snapshot rename: {e}");
                            }
                        }
                    }
                }
                std::thread::sleep(Duration::from_millis(16));
            }
            drop(server);
            drop(wayland_host);
            Ok(())
        }
        Command::CheckConfig => {
            let (config, path) = load_config(cli.config.as_deref())?;
            println!(
                "ok: {} ({} layouts, {} rules, {} gesture bindings)",
                path.map(|p| p.display().to_string())
                    .unwrap_or_else(|| "<built-in>".into()),
                config.layouts.len(),
                config.rules.len(),
                config.gestures.len()
            );
            Ok(())
        }
        Command::Snapshot { demo_windows } => {
            let (config, _) = load_config(cli.config.as_deref())?;
            let mut runtime = Runtime::new(config, Viewport::new(1920.0, 1080.0, 1.0));
            demo(&mut runtime, demo_windows, true);
            println!("{}", serde_json::to_string_pretty(&runtime.snapshot())?);
            Ok(())
        }
        Command::Render {
            out,
            width,
            height,
            supersample,
            demo_windows,
            no_shell,
            no_gizmo,
        } => {
            let (config, _) = load_config(cli.config.as_deref())?;
            let mut runtime = Runtime::new(config, Viewport::new(width as f32, height as f32, 1.0));
            demo(&mut runtime, demo_windows, true);
            let image = render_to_png(
                &runtime,
                &out,
                width,
                height,
                RenderOptions {
                    supersample,
                    draw_shell: !no_shell,
                    draw_gizmo: !no_gizmo,
                },
            )?;
            println!("wrote {} ({}x{})", out.display(), image.width, image.height);
            Ok(())
        }
        Command::A11y { demo_windows } => {
            let (config, _) = load_config(cli.config.as_deref())?;
            let mut runtime = Runtime::new(config, Viewport::new(1920.0, 1080.0, 1.0));
            demo(&mut runtime, demo_windows, true);
            println!(
                "{}",
                serde_json::to_string_pretty(&runtime.accessibility_tree())?
            );
            Ok(())
        }
        Command::DrmDemo {
            card,
            seconds,
            demo_windows,
            wayland,
            wayland_socket,
        } => {
            let (config, _) = load_config(cli.config.as_deref())?;
            drm_demo::run(&drm_demo::DrmDemoOptions {
                card,
                seconds,
                demo_windows,
                config,
                wayland,
                wayland_socket,
            })
        }
        Command::Bench {
            windows,
            layers,
            frames,
            width,
            height,
            p99_gate_ms,
            supersample,
        } => {
            let (config, _) = load_config(cli.config.as_deref())?;
            let mut runtime = Runtime::new(config, Viewport::new(width as f32, height as f32, 1.0));
            demo(&mut runtime, windows, false);
            for i in 0..layers {
                let declaration = cube_layer(&format!("bench-layer-{i}"), i);
                runtime.add_layer(declaration, None)?;
            }
            // Warm-up.
            for _ in 0..3 {
                let _ = tridim_compositor::render(
                    &runtime,
                    width,
                    height,
                    RenderOptions {
                        supersample,
                        draw_shell: true,
                        draw_gizmo: true,
                    },
                );
            }
            let mut times = Vec::with_capacity(frames);
            for i in 0..frames {
                runtime.camera.orbit_input(glam::Vec2::new(0.002, 0.0));
                runtime.update_camera(1.0 / 60.0);
                let start = Instant::now();
                let _ = tridim_compositor::render(
                    &runtime,
                    width,
                    height,
                    RenderOptions {
                        supersample,
                        draw_shell: true,
                        draw_gizmo: true,
                    },
                );
                times.push(start.elapsed().as_secs_f64() * 1000.0);
                if i % 10 == 0 {
                    std::hint::black_box(&runtime.snapshot());
                }
            }
            times.sort_by(|a, b| a.partial_cmp(b).unwrap());
            let p50 = percentile(&times, 0.50);
            let p95 = percentile(&times, 0.95);
            let p99 = percentile(&times, 0.99);
            let histogram = FrameTimeHistogram::from_ms(&times);
            let result = json!({
                "windows": windows,
                "layers": layers,
                "frames": frames,
                "width": width,
                "height": height,
                "p50_ms": p50,
                "p95_ms": p95,
                "p99_ms": p99,
                "max_ms": times.last(),
                "p99_gate_ms": p99_gate_ms,
                "histogram_ms": histogram.to_json(),
            });
            println!("{}", serde_json::to_string_pretty(&result)?);
            if p99 > p99_gate_ms {
                eprintln!(
                    "performance gate failed: p99 {:.2} ms > {:.2} ms",
                    p99, p99_gate_ms
                );
                std::process::exit(2);
            }
            Ok(())
        }
        Command::Init { force } => {
            let path = user_config_path();
            if path.exists() && !force {
                bail!(
                    "{} already exists (use --force to overwrite)",
                    path.display()
                );
            }
            if let Some(parent) = path.parent() {
                std::fs::create_dir_all(parent)?;
                std::fs::create_dir_all(parent.join("scripts"))?;
                std::fs::create_dir_all(parent.join("shaders"))?;
                std::fs::write(
                    parent.join("scripts/video-pin.rhai"),
                    include_str!("../../../contrib/scripts/video-pin.rhai"),
                )?;
                std::fs::write(
                    parent.join("scripts/arc-wall.rhai"),
                    include_str!("../../../contrib/scripts/arc-wall.rhai"),
                )?;
                std::fs::write(
                    parent.join("scripts/camera-inertia.rhai"),
                    include_str!("../../../contrib/scripts/camera-inertia.rhai"),
                )?;
                std::fs::write(
                    parent.join("shaders/sky.wgsl"),
                    include_str!("../../../contrib/shaders/sky.wgsl"),
                )?;
            }
            std::fs::write(&path, DEFAULT_CONFIG)?;
            println!("wrote {}", path.display());
            Ok(())
        }
        Command::ConfigPath => {
            println!("{}", config_path().display());
            Ok(())
        }
    }
}

fn load_config(explicit: Option<&Path>) -> Result<(Config, Option<PathBuf>)> {
    let path = explicit.map(Path::to_path_buf).or_else(find_config);
    if let Some(path) = &path {
        let manager = ConfigManager::new(path)
            .map_err(|e| anyhow::anyhow!(format_diagnostics(&e.diagnostics)))?;
        Ok((manager.config().clone(), Some(path.clone())))
    } else {
        Ok((Config::default(), None))
    }
}

fn find_config() -> Option<PathBuf> {
    let user = user_config_path();
    if user.exists() {
        return Some(user);
    }
    let system = PathBuf::from("/etc/tridim/tridim.kdl");
    system.exists().then_some(system)
}

fn default_wayland_socket() -> PathBuf {
    let dir = std::env::var_os("XDG_RUNTIME_DIR")
        .map(PathBuf::from)
        .unwrap_or_else(std::env::temp_dir);
    dir.join("tridim-wayland.sock")
}

fn user_config_path() -> PathBuf {
    std::env::var_os("XDG_CONFIG_HOME")
        .map(PathBuf::from)
        .or_else(|| std::env::var_os("HOME").map(|h| PathBuf::from(h).join(".config")))
        .unwrap_or_else(|| PathBuf::from("."))
        .join("tridim/tridim.kdl")
}

fn config_path() -> PathBuf {
    find_config().unwrap_or(user_config_path())
}

fn format_diagnostics(diagnostics: &[tridim_config::Diagnostic]) -> String {
    let mut out = String::from("configuration rejected:\n");
    for d in diagnostics {
        out.push_str(&format!("  {d}\n"));
    }
    out
}

fn demo(runtime: &mut Runtime, windows: usize, layer: bool) {
    let apps = [
        ("foot", "Terminal", 1200.0, 760.0),
        ("firefox", "Documentation — Tridim", 1440.0, 900.0),
        ("org.gnome.Nautilus", "Home", 1100.0, 720.0),
        ("code", "tridim — src/main.rs", 1600.0, 1000.0),
        ("mpv", "Big Buck Bunny", 1280.0, 720.0),
        ("signal", "Signal", 900.0, 700.0),
    ];
    for i in 0..windows {
        let (app, title, w, h) = apps[i % apps.len()];
        runtime.add_window_2d(app, title, glam::Vec2::new(w, h));
    }
    if layer {
        for (i, decl) in [cube_layer("hello-3d", 0), cube_layer("orbit", 1)]
            .into_iter()
            .enumerate()
        {
            if let Ok(created) = runtime.add_layer(decl, None) {
                if i == 0 {
                    runtime.focus_node(
                        Some(created.node),
                        tridim_api::types::FocusReason::Programmatic,
                    );
                }
            }
        }
    }
    // Frame the demo content.
    runtime.camera.camera.target = glam::Vec3::new(0.0, 1.2, -0.7);
    runtime.camera.camera.pitch = 0.15;
    runtime.camera.camera.distance = 5.4;
}

fn cube_layer(name: &str, index: usize) -> LayerDeclaration {
    let colors = [
        Color::rgb(0.20, 0.68, 1.0),
        Color::rgb(0.95, 0.45, 0.18),
        Color::rgb(0.45, 0.9, 0.55),
        Color::rgb(0.8, 0.4, 0.95),
    ];
    let mut scene = SceneDescription {
        nodes: vec![SceneNode::mesh(
            "cube",
            Geometry::cube(0.45),
            Material::pbr(colors[index % colors.len()]),
        )],
        ..Default::default()
    };
    scene.nodes.push(
        SceneNode::mesh(
            "satellite",
            Geometry::cube(0.12),
            Material::unlit(colors[(index + 1) % colors.len()]),
        )
        .at([0.35, 0.1, 0.05]),
    );
    let x = (index as f32 - 1.0) * 0.9;
    LayerDeclaration::new(name, ContentSource::scene(scene))
        .world_size([0.7, 0.7, 0.7])
        .transform(
            LayerTransform::at([x, 1.45, -0.35])
                .facing_camera()
                .with_rotation([0.0, 0.0, 0.0, 1.0]),
        )
        .flags(tridim_api::types::LayerFlags {
            overlay: false,
            fullscreen: false,
            pointer_lock: false,
            wants_keyboard: false,
        })
}

fn spawn_config_watcher(path: PathBuf, runtime: Arc<std::sync::Mutex<Runtime>>) {
    std::thread::Builder::new()
        .name("tridim-config-watch".into())
        .spawn(move || {
            let mut manager = match ConfigManager::new(&path) {
                Ok(m) => m,
                Err(_) => return,
            };
            let mut last = std::fs::metadata(&path).and_then(|m| m.modified()).ok();
            loop {
                std::thread::sleep(Duration::from_millis(500));
                let now = std::fs::metadata(&path).and_then(|m| m.modified()).ok();
                if now == last {
                    continue;
                }
                last = now;
                match manager.reload() {
                    ReloadOutcome::Applied {
                        config,
                        diff,
                        generation,
                    } => {
                        if let Ok(mut rt) = runtime.lock() {
                            match rt.apply_config(config) {
                                Ok(()) => eprintln!(
                                    "config: applied generation {generation} ({:?})",
                                    diff.changed_sections
                                ),
                                Err(e) => eprintln!("config: runtime rejected update: {e}"),
                            }
                        }
                    }
                    ReloadOutcome::Rejected {
                        diagnostics,
                        generation,
                    } => {
                        eprintln!("config: generation {generation} rejected; previous config kept");
                        for d in diagnostics {
                            eprintln!("  {d}");
                        }
                    }
                    ReloadOutcome::Unchanged => {}
                }
            }
        })
        .ok();
}

/// Nearest-rank percentile over an ascending-sorted sample of frame times.
///
/// This keeps the exact index formula the bench gate has always used:
/// `round((n - 1) * p)`.
fn percentile(sorted_ms: &[f64], p: f64) -> f64 {
    sorted_ms[((sorted_ms.len() as f64 - 1.0) * p).round() as usize]
}

/// Fixed-bucket frame-time histogram in milliseconds, matching the buckets
/// documented in `docs/08-qa.md`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
struct FrameTimeHistogram {
    /// `[0, 8)` ms.
    lt_8: usize,
    /// `[8, 16)` ms.
    from_8_to_16: usize,
    /// `[16, 33)` ms.
    from_16_to_33: usize,
    /// `[33, 50)` ms.
    from_33_to_50: usize,
    /// `[50, inf)` ms.
    gte_50: usize,
}

impl FrameTimeHistogram {
    fn from_ms(times_ms: &[f64]) -> Self {
        let mut histogram = Self::default();
        for &ms in times_ms {
            let bucket = if ms < 8.0 {
                &mut histogram.lt_8
            } else if ms < 16.0 {
                &mut histogram.from_8_to_16
            } else if ms < 33.0 {
                &mut histogram.from_16_to_33
            } else if ms < 50.0 {
                &mut histogram.from_33_to_50
            } else {
                &mut histogram.gte_50
            };
            *bucket += 1;
        }
        histogram
    }

    fn to_json(self) -> serde_json::Value {
        json!({
            "lt_8": self.lt_8,
            "8_16": self.from_8_to_16,
            "16_33": self.from_16_to_33,
            "33_50": self.from_33_to_50,
            "gte_50": self.gte_50,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::{percentile, FrameTimeHistogram};

    #[test]
    fn percentile_uses_nearest_rank_on_sorted_sample() {
        let sample = [1.0, 2.0, 3.0, 4.0, 5.0];
        assert_eq!(percentile(&sample, 0.0), 1.0);
        assert_eq!(percentile(&sample, 0.50), 3.0);
        assert_eq!(percentile(&sample, 0.95), 5.0);
        assert_eq!(percentile(&sample, 1.0), 5.0);
        assert_eq!(percentile(&[42.0], 0.99), 42.0);
    }

    #[test]
    fn histogram_covers_documented_buckets_and_boundaries() {
        // Sorted sample with one value on each bucket boundary.
        let sample = [1.0, 7.9, 8.0, 15.9, 16.0, 32.9, 33.0, 49.9, 50.0, 100.0];
        let histogram = FrameTimeHistogram::from_ms(&sample);
        assert_eq!(
            histogram,
            FrameTimeHistogram {
                lt_8: 2,
                from_8_to_16: 2,
                from_16_to_33: 2,
                from_33_to_50: 2,
                gte_50: 2,
            }
        );
        // Every measurement lands in exactly one bucket.
        let total = histogram.lt_8
            + histogram.from_8_to_16
            + histogram.from_16_to_33
            + histogram.from_33_to_50
            + histogram.gte_50;
        assert_eq!(total, sample.len());

        let json = histogram.to_json();
        assert_eq!(json["lt_8"], 2);
        assert_eq!(json["8_16"], 2);
        assert_eq!(json["16_33"], 2);
        assert_eq!(json["33_50"], 2);
        assert_eq!(json["gte_50"], 2);
    }

    #[test]
    fn histogram_of_empty_sample_is_all_zero() {
        let histogram = FrameTimeHistogram::from_ms(&[]);
        assert_eq!(histogram, FrameTimeHistogram::default());
    }
}
