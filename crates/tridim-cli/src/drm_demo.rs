//! Direct DRM/KMS presenter for the software renderer.
//!
//! This is the first P0/M1 slice: take DRM master, pick a connected
//! connector/crtc/mode, allocate a dumb buffer, and present the deterministic
//! CPU render of a [`Runtime`] by writing RGBA frames into the mapped buffer.
//! It intentionally does not implement input, session management or page-flip
//! events yet; those land on top of this presenter. Run it from a VT (with the
//! display manager/kmscon stopped) or with a seat manager that owns the device.

use std::fs::{File, OpenOptions};
use std::os::fd::{AsFd, BorrowedFd};
use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use anyhow::{bail, Context, Result};
use drm::buffer::{Buffer as DrmBuffer, DrmFourcc};
use drm::control::{connector, ClipRect, Device as ControlDevice};
use drm::Device as BasicDevice;
use glam::Vec2;

use tridim_compositor::render::{render, RenderOptions};
use tridim_compositor::Runtime;
use tridim_config::Config;
use tridim_core::camera::Viewport;
use tridim_wayland::{WaylandHost, WaylandHostOptions};

/// Cap for the CPU-rendered surface before scan-out upscaling.
const MAX_RENDER_WIDTH: u32 = 1280;

pub struct DrmDemoOptions {
    pub card: PathBuf,
    pub seconds: u64,
    pub demo_windows: usize,
    pub config: Config,
    /// Host real xdg-shell/wl_shm clients on a nested Wayland socket while the
    /// scene is scanned out through KMS.
    pub wayland: bool,
    pub wayland_socket: Option<PathBuf>,
}

struct Card(File);

impl AsFd for Card {
    fn as_fd(&self) -> BorrowedFd<'_> {
        self.0.as_fd()
    }
}

impl BasicDevice for Card {}
impl ControlDevice for Card {}

/// Presents the software renderer directly on a DRM/KMS output for `seconds`.
pub fn run(options: &DrmDemoOptions) -> Result<()> {
    let file = OpenOptions::new()
        .read(true)
        .write(true)
        .open(&options.card)
        .with_context(|| format!("opening DRM card {}", options.card.display()))?;
    let card = Card(file);

    let resources = card
        .resource_handles()
        .context("reading DRM resource handles")?;
    let mut target = None;
    for handle in resources.connectors() {
        let info = card
            .get_connector(*handle, true)
            .with_context(|| format!("reading connector {handle:?}"))?;
        if info.state() != connector::State::Connected || info.modes().is_empty() {
            continue;
        }
        let mode = *info
            .modes()
            .iter()
            .max_by_key(|mode| {
                let (w, h) = mode.size();
                u64::from(w) * u64::from(h)
            })
            .expect("checked non-empty");
        let crtc = info
            .current_encoder()
            .and_then(|encoder| card.get_encoder(encoder).ok())
            .and_then(|encoder| encoder.crtc())
            .or_else(|| resources.crtcs().first().copied());
        if let Some(crtc) = crtc {
            target = Some((info.handle(), crtc, mode));
            break;
        }
    }
    let Some((connector, crtc, mode)) = target else {
        bail!(
            "no connected DRM connector with a mode found on {}",
            options.card.display()
        );
    };
    let (width, height) = mode.size();
    let (width, height) = (u32::from(width), u32::from(height));

    card.acquire_master_lock()
        .context("acquiring DRM master failed; stop kmscon/greeter or run on the active VT")?;

    let mut dumb = card
        .create_dumb_buffer((width, height), DrmFourcc::Xrgb8888, 32)
        .context("creating dumb buffer")?;
    let pitch = dumb.pitch() as usize;
    let framebuffer = card
        .add_framebuffer(&dumb, 24, 32)
        .context("adding framebuffer for dumb buffer")?;
    card.set_crtc(crtc, Some(framebuffer), (0, 0), &[connector], Some(mode))
        .context("setting CRTC mode")?;

    let mut runtime = Runtime::new(
        options.config.clone(),
        Viewport::new(width as f32, height as f32, 1.0),
    );
    for i in 0..options.demo_windows {
        let apps = [
            ("foot", "Terminal"),
            ("firefox", "Documentation — Tridim"),
            ("code", "tridim — src/main.rs"),
            ("mpv", "Big Buck Bunny"),
        ];
        let (app, title) = apps[i % apps.len()];
        runtime.add_window_2d(app, title, Vec2::new(1200.0, 760.0));
    }

    // The CPU renderer is far too slow at 4K; render at most 1280 px wide and
    // let the blit upscale to the mode. A GPU presenter will render natively.
    let render_width = width.clamp(16, MAX_RENDER_WIDTH);
    let render_height =
        ((u64::from(height) * u64::from(render_width) / u64::from(width)) as u32).max(16);
    println!(
        "drm-demo: rendering {}x{} -> {}x{}",
        render_width, render_height, width, height
    );

    let runtime = Arc::new(Mutex::new(runtime));
    let _wayland_host = if options.wayland {
        let path = options
            .wayland_socket
            .clone()
            .unwrap_or_else(default_wayland_socket);
        let host = WaylandHost::start(runtime.clone(), WaylandHostOptions::new(&path))
            .with_context(|| format!("starting Wayland host on {}", path.display()))?;
        println!(
            "drm-demo: real Wayland clients: WAYLAND_DISPLAY={}",
            host.display_name()
        );
        Some(host)
    } else {
        None
    };

    let mut mapping = card
        .map_dumb_buffer(&mut dumb)
        .context("mapping dumb buffer")?;
    let deadline = Instant::now() + Duration::from_secs(options.seconds.max(1));
    let mut frames = 0u64;
    while Instant::now() < deadline {
        let image = {
            let Ok(mut rt) = runtime.lock() else { break };
            rt.camera.orbit_input(Vec2::new(0.012, 0.0));
            rt.update_camera(1.0 / 60.0);
            render(
                &rt,
                render_width,
                render_height,
                RenderOptions {
                    supersample: 1,
                    draw_shell: true,
                    draw_gizmo: true,
                },
            )
        };
        blit_scaled_rgba_to_xrgb(
            &image.pixels,
            mapping.as_mut(),
            (render_width as usize, render_height as usize),
            (width as usize, height as usize),
            pitch,
        );
        // vmwgfx (and some other KMS drivers) scan out through a shadow
        // buffer; without a dirty-FB notification CPU writes may never reach
        // the display. Empty clips means the whole framebuffer.
        let _ = card.dirty_framebuffer(
            framebuffer,
            &[ClipRect::new(0, 0, width as u16, height as u16)],
        );
        if frames == 0 {
            let checksum: u64 = image
                .pixels
                .iter()
                .step_by(97)
                .map(|byte| u64::from(*byte))
                .sum();
            println!("drm-demo: first frame checksum {checksum}");
        }
        frames += 1;
        std::thread::sleep(Duration::from_millis(33));
    }
    drop(mapping);
    if let Ok(rt) = runtime.lock() {
        println!(
            "drm-demo: scene windows={} layers={} textures={}",
            rt.windows.len(),
            rt.layers.len(),
            rt.surface_textures.len()
        );
    }

    // Leave the CRTC disabled; the console/greeter reclaims it on exit. This
    // also avoids scan-out from a framebuffer we are about to destroy.
    let _ = card.set_crtc(crtc, None, (0, 0), &[], None);
    let _ = card.destroy_framebuffer(framebuffer);
    let _ = card.destroy_dumb_buffer(dumb);
    let _ = card.release_master_lock();

    println!(
        "drm-demo: presented {frames} frames at {width}x{height} on connector {:?} (crtc {:?})",
        connector, crtc
    );
    Ok(())
}

/// Nearest-neighbour scales tightly packed RGBA8 into an XRGB8888 dumb buffer.
fn blit_scaled_rgba_to_xrgb(
    src: &[u8],
    dst: &mut [u8],
    (src_w, src_h): (usize, usize),
    (dst_w, dst_h): (usize, usize),
    pitch: usize,
) {
    for y in 0..dst_h {
        let sy = y * src_h / dst_h;
        let src_row = &src[sy * src_w * 4..(sy + 1) * src_w * 4];
        let dst_row = &mut dst[y * pitch..y * pitch + dst_w * 4];
        for x in 0..dst_w {
            let sx = x * src_w / dst_w;
            let (s, d) = (sx * 4, x * 4);
            dst_row[d] = src_row[s + 2];
            dst_row[d + 1] = src_row[s + 1];
            dst_row[d + 2] = src_row[s];
            dst_row[d + 3] = 0;
        }
    }
}

fn default_wayland_socket() -> PathBuf {
    let dir = std::env::var_os("XDG_RUNTIME_DIR")
        .map(PathBuf::from)
        .unwrap_or_else(std::env::temp_dir);
    dir.join("tridim-kms-wayland.sock")
}

#[cfg(test)]
mod tests {
    use super::blit_scaled_rgba_to_xrgb;

    #[test]
    fn blit_places_bgrx_with_pitch() {
        // Two RGBA pixels: red and green.
        let src = [255u8, 0, 0, 255, 0, 255, 0, 255];
        let mut dst = [0xAAu8; 16]; // 2 px visible + 2 px padding per row
        blit_scaled_rgba_to_xrgb(&src, &mut dst, (2, 1), (2, 1), 8);
        assert_eq!(&dst[0..4], &[0, 0, 255, 0], "red -> BGRX");
        assert_eq!(&dst[4..8], &[0, 255, 0, 0], "green -> BGRX");
        assert_eq!(&dst[8..12], &[0xAA; 4], "padding untouched");
    }

    #[test]
    fn blit_scales_nearest_neighbour() {
        let src = [255u8, 0, 0, 255, 0, 255, 0, 255];
        let mut dst = [0u8; 8 * 4];
        blit_scaled_rgba_to_xrgb(&src, &mut dst, (2, 1), (4, 2), 16);
        for row in 0..2 {
            let dst_row = &dst[row * 16..row * 16 + 16];
            assert_eq!(&dst_row[0..4], &[0, 0, 255, 0]);
            assert_eq!(&dst_row[4..8], &[0, 0, 255, 0]);
            assert_eq!(&dst_row[8..12], &[0, 255, 0, 0]);
            assert_eq!(&dst_row[12..16], &[0, 255, 0, 0]);
        }
    }
}
