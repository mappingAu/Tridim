//! Deterministic software rasteriser used for headless visual regression and
//! for CI machines without a GPU.
//!
//! This is not the production renderer. It implements the same scene contract
//! (surfaces, billboards, layer boxes, shell panel, gizmo, depth buffer,
//! supersampling) with a CPU rasteriser so pixel tests exercise real camera,
//! scene and transform code. The production backend is documented in
//! `docs/05-implementation.md`; both consume the same scene graph.

use std::collections::BTreeMap;
use std::fs::File;
use std::io::BufWriter;
use std::path::Path;

use glam::{Vec2, Vec3};
use tridim_de::panel_segments;

use tridim_core::camera::{Camera, Viewport};
use tridim_core::scene::{NodeId, NodeKind};
use tridim_core::snap::Axis;

use crate::runtime::{Runtime, SurfaceTexture};

#[derive(Clone, Debug, PartialEq)]
pub struct Image {
    pub width: u32,
    pub height: u32,
    /// RGBA8, row-major, top-left origin.
    pub pixels: Vec<u8>,
}

impl Image {
    pub fn new(width: u32, height: u32, rgb: [f32; 3]) -> Self {
        let mut pixels = Vec::with_capacity((width * height * 4) as usize);
        for _ in 0..width * height {
            pixels.extend_from_slice(&[to_u8(rgb[0]), to_u8(rgb[1]), to_u8(rgb[2]), 255]);
        }
        Self {
            width,
            height,
            pixels,
        }
    }

    pub fn pixel(&self, x: u32, y: u32) -> [u8; 4] {
        let i = ((y * self.width + x) * 4) as usize;
        [
            self.pixels[i],
            self.pixels[i + 1],
            self.pixels[i + 2],
            self.pixels[i + 3],
        ]
    }

    pub fn write_png(&self, path: impl AsRef<Path>) -> std::io::Result<()> {
        let file = File::create(path)?;
        let w = BufWriter::new(file);
        let mut encoder = png::Encoder::new(w, self.width, self.height);
        encoder.set_color(png::ColorType::Rgba);
        encoder.set_depth(png::BitDepth::Eight);
        let mut writer = encoder
            .write_header()
            .map_err(|e| std::io::Error::other(e.to_string()))?;
        writer
            .write_image_data(&self.pixels)
            .map_err(|e| std::io::Error::other(e.to_string()))?;
        Ok(())
    }

    pub fn read_png(path: impl AsRef<Path>) -> std::io::Result<Self> {
        let decoder = png::Decoder::new(File::open(path)?);
        let mut reader = decoder
            .read_info()
            .map_err(|e| std::io::Error::other(e.to_string()))?;
        let mut buf = vec![0; reader.output_buffer_size()];
        let info = reader
            .next_frame(&mut buf)
            .map_err(|e| std::io::Error::other(e.to_string()))?;
        let mut pixels = Vec::with_capacity((info.width * info.height * 4) as usize);
        match info.color_type {
            png::ColorType::Rgba => pixels.extend_from_slice(&buf[..info.buffer_size()]),
            png::ColorType::Rgb => {
                for chunk in buf[..info.buffer_size()].chunks_exact(3) {
                    pixels.extend_from_slice(&[chunk[0], chunk[1], chunk[2], 255]);
                }
            }
            other => {
                return Err(std::io::Error::other(format!(
                    "unsupported PNG colour type {other:?}"
                )))
            }
        }
        Ok(Self {
            width: info.width,
            height: info.height,
            pixels,
        })
    }

    /// Mean absolute RGB difference in 0..255 units and the fraction of
    /// pixels whose max channel delta exceeds 8.
    pub fn diff(&self, other: &Self) -> (f64, f64) {
        if self.width != other.width || self.height != other.height {
            return (255.0, 1.0);
        }
        let mut sum = 0u64;
        let mut differing = 0u64;
        let mut count = 0u64;
        for (a, b) in self
            .pixels
            .chunks_exact(4)
            .zip(other.pixels.chunks_exact(4))
        {
            let d0 = a[0].abs_diff(b[0]) as u64;
            let d1 = a[1].abs_diff(b[1]) as u64;
            let d2 = a[2].abs_diff(b[2]) as u64;
            sum += d0 + d1 + d2;
            if d0.max(d1).max(d2) > 8 {
                differing += 1;
            }
            count += 1;
        }
        (
            sum as f64 / (count.max(1) * 3) as f64,
            differing as f64 / count.max(1) as f64,
        )
    }
}

#[derive(Clone, Copy, Debug)]
pub struct RenderOptions {
    /// Supersampling factor per axis. 2 gives 4x MSAA-like edge quality.
    pub supersample: u32,
    /// Draw the DE panel. Useful for shell pixel tests.
    pub draw_shell: bool,
    /// Draw selection gizmo and guides.
    pub draw_gizmo: bool,
}

impl Default for RenderOptions {
    fn default() -> Self {
        Self {
            supersample: 2,
            draw_shell: true,
            draw_gizmo: true,
        }
    }
}

#[derive(Clone, Copy, Debug)]
enum Paint {
    Surface { seed: u32 },
    Texture { node: NodeId },
    Solid { rgb: [f32; 3] },
    Panel,
}

#[derive(Clone, Copy, Debug)]
struct Vertex {
    world: Vec3,
    uv: Vec2,
    paint: Paint,
}

struct Raster {
    width: u32,
    height: u32,
    color: Vec<[f32; 3]>,
    depth: Vec<f32>,
    textures: BTreeMap<NodeId, SurfaceTexture>,
}

pub fn render_to_png(
    runtime: &Runtime,
    path: impl AsRef<Path>,
    width: u32,
    height: u32,
    options: RenderOptions,
) -> std::io::Result<Image> {
    let image = render(runtime, width, height, options);
    image.write_png(path)?;
    Ok(image)
}

pub fn render(runtime: &Runtime, width: u32, height: u32, options: RenderOptions) -> Image {
    let width = width.max(16);
    let height = height.max(16);
    let ss = options.supersample.clamp(1, 4);
    let iw = width * ss;
    let ih = height * ss;
    let viewport = Viewport::new(iw as f32, ih as f32, runtime.viewport.scale);
    let camera = &runtime.camera.camera;
    let view_proj = camera.view_projection(viewport);

    let mut raster = Raster::new(iw, ih);
    raster.textures = runtime.surface_textures.clone();
    paint_background(&mut raster, runtime, camera);

    let camera_pos = camera.position();
    for node in runtime.scene.nodes() {
        if !node.visible {
            continue;
        }
        match &node.kind {
            NodeKind::Group => {}
            NodeKind::Surface2d(surface) => {
                if let Some(world) = runtime.scene.world_matrix(node.id, Some(camera_pos)) {
                    let seed = hash_str(&surface.app_id);
                    let paint = if runtime.surface_textures.contains_key(&node.id) {
                        Paint::Texture { node: node.id }
                    } else {
                        Paint::Surface { seed }
                    };
                    let half = surface.size * 0.5;
                    let corners = [
                        Vec3::new(-half.x, -half.y, 0.0),
                        Vec3::new(half.x, -half.y, 0.0),
                        Vec3::new(half.x, half.y, 0.0),
                        Vec3::new(-half.x, half.y, 0.0),
                    ];
                    let uvs = [
                        Vec2::new(0.0, 1.0),
                        Vec2::new(1.0, 1.0),
                        Vec2::new(1.0, 0.0),
                        Vec2::new(0.0, 0.0),
                    ];
                    let verts = corners.map(|c| Vertex {
                        world: world.transform_point3(c),
                        uv: Vec2::ZERO,
                        paint,
                    });
                    let verts = [
                        Vertex {
                            uv: uvs[0],
                            ..verts[0]
                        },
                        Vertex {
                            uv: uvs[1],
                            ..verts[1]
                        },
                        Vertex {
                            uv: uvs[2],
                            ..verts[2]
                        },
                        Vertex {
                            uv: uvs[3],
                            ..verts[3]
                        },
                    ];
                    raster.quad(&verts, &view_proj, &runtime.viewport, node.opacity);
                }
            }
            NodeKind::Layer3d(layer) => {
                let Some(world) = runtime.scene.world_matrix(node.id, Some(camera_pos)) else {
                    continue;
                };
                let tint = runtime
                    .layers
                    .values()
                    .find(|r| r.node == node.id)
                    .map(|r| layer_tint(&r.declaration))
                    .unwrap_or([0.4, 0.55, 0.9]);
                raster.obb(
                    world,
                    layer.half_extents,
                    tint,
                    &view_proj,
                    &runtime.viewport,
                    node.opacity,
                );
            }
            NodeKind::Widget(widget) => {
                if let Some(world) = runtime.scene.world_matrix(node.id, Some(camera_pos)) {
                    let half = widget.size * 0.5;
                    let corners = [
                        Vec3::new(-half.x, -half.y, 0.0),
                        Vec3::new(half.x, -half.y, 0.0),
                        Vec3::new(half.x, half.y, 0.0),
                        Vec3::new(-half.x, half.y, 0.0),
                    ];
                    let verts = corners.map(|c| Vertex {
                        world: world.transform_point3(c),
                        uv: Vec2::new(c.x / widget.size.x + 0.5, 0.5 - c.y / widget.size.y),
                        paint: Paint::Panel,
                    });
                    raster.quad(&verts, &view_proj, &runtime.viewport, node.opacity);
                }
            }
        }
    }

    if options.draw_shell {
        // The panel is modelled by the DE crate but rasterised in the same
        // pass as windows so depth/occlusion behaviour is identical.
        for segment in panel_segments(camera, &tridim_de::ShellSettings::default()) {
            let half = segment.size * 0.5;
            let m = segment.transform;
            let verts = [
                Vec3::new(-half.x, -half.y, 0.0),
                Vec3::new(half.x, -half.y, 0.0),
                Vec3::new(half.x, half.y, 0.0),
                Vec3::new(-half.x, half.y, 0.0),
            ]
            .map(|c| Vertex {
                world: m.transform_point3(c),
                uv: Vec2::new(c.x / segment.size.x + 0.5, 0.5 - c.y / segment.size.y),
                paint: Paint::Panel,
            });
            raster.quad(&verts, &view_proj, &runtime.viewport, 1.0);
        }
    }

    if options.draw_gizmo {
        draw_gizmo(&mut raster, runtime, &view_proj, &runtime.viewport, ss);
    }

    raster.resolve(width, height, ss)
}

impl Raster {
    fn new(width: u32, height: u32) -> Self {
        Self {
            width,
            height,
            color: vec![[0.0, 0.0, 0.0]; (width * height) as usize],
            depth: vec![f32::INFINITY; (width * height) as usize],
            textures: BTreeMap::new(),
        }
    }

    fn set(&mut self, x: u32, y: u32, z: f32, rgb: [f32; 3], opacity: f32) {
        let opacity = opacity.clamp(0.0, 1.0);
        if x >= self.width || y >= self.height || z <= 0.0 {
            return;
        }
        let i = (y * self.width + x) as usize;
        if z >= self.depth[i] {
            return;
        }
        let src = rgb;
        if opacity >= 0.999 {
            self.color[i] = src;
        } else {
            let dst = self.color[i];
            self.color[i] = [
                dst[0] * (1.0 - opacity) + src[0] * opacity,
                dst[1] * (1.0 - opacity) + src[1] * opacity,
                dst[2] * (1.0 - opacity) + src[2] * opacity,
            ];
        }
        self.depth[i] = z;
    }

    fn quad(&mut self, v: &[Vertex; 4], view_proj: &glam::Mat4, viewport: &Viewport, opacity: f32) {
        self.triangle([v[0], v[1], v[2]], view_proj, viewport, opacity);
        self.triangle([v[0], v[2], v[3]], view_proj, viewport, opacity);
    }

    fn triangle(
        &mut self,
        v: [Vertex; 3],
        view_proj: &glam::Mat4,
        _viewport: &Viewport,
        opacity: f32,
    ) {
        let mut projected = [(Vec2::ZERO, 0.0f32, 0.0f32); 3];
        for i in 0..3 {
            let clip = *view_proj * v[i].world.extend(1.0);
            if clip.w <= 1.0e-3 || !clip.is_finite() {
                return; // No near-plane clipping in the reference rasteriser.
            }
            let ndc = clip.truncate() / clip.w;
            let sx = (ndc.x * 0.5 + 0.5) * self.width as f32;
            let sy = (1.0 - (ndc.y * 0.5 + 0.5)) * self.height as f32;
            projected[i] = (Vec2::new(sx, sy), clip.w, 1.0 / clip.w);
        }
        let (a, b, c) = (projected[0], projected[1], projected[2]);
        let area = edge(a.0, b.0, c.0);
        if area.abs() < 1.0e-6 {
            return;
        }
        let min_x = a.0.x.min(b.0.x).min(c.0.x).floor().max(0.0) as u32;
        let max_x =
            a.0.x
                .max(b.0.x)
                .max(c.0.x)
                .ceil()
                .min(self.width as f32 - 1.0) as u32;
        let min_y = a.0.y.min(b.0.y).min(c.0.y).floor().max(0.0) as u32;
        let max_y =
            a.0.y
                .max(b.0.y)
                .max(c.0.y)
                .ceil()
                .min(self.height as f32 - 1.0) as u32;
        if min_x > max_x || min_y > max_y {
            return;
        }
        let inv_area = 1.0 / area;
        for y in min_y..=max_y {
            for x in min_x..=max_x {
                let p = Vec2::new(x as f32 + 0.5, y as f32 + 0.5);
                let w0 = edge(b.0, c.0, p) * inv_area;
                let w1 = edge(c.0, a.0, p) * inv_area;
                let w2 = edge(a.0, b.0, p) * inv_area;
                if w0 < -1.0e-4 || w1 < -1.0e-4 || w2 < -1.0e-4 {
                    continue;
                }
                let inv_w = w0 * a.2 + w1 * b.2 + w2 * c.2;
                if inv_w <= 0.0 {
                    continue;
                }
                let depth = 1.0 / inv_w;
                let uv = (v[0].uv * w0 * a.2 + v[1].uv * w1 * b.2 + v[2].uv * w2 * c.2) * depth;
                let rgba =
                    sample_paint(v[0].paint, uv.clamp(Vec2::ZERO, Vec2::ONE), &self.textures);
                if rgba[3] <= 0.003 {
                    continue;
                }
                self.set(x, y, depth, [rgba[0], rgba[1], rgba[2]], opacity * rgba[3]);
            }
        }
    }

    fn obb(
        &mut self,
        world: glam::Mat4,
        half: Vec3,
        tint: [f32; 3],
        view_proj: &glam::Mat4,
        viewport: &Viewport,
        opacity: f32,
    ) {
        let corners = [
            Vec3::new(-half.x, -half.y, -half.z),
            Vec3::new(half.x, -half.y, -half.z),
            Vec3::new(half.x, half.y, -half.z),
            Vec3::new(-half.x, half.y, -half.z),
            Vec3::new(-half.x, -half.y, half.z),
            Vec3::new(half.x, -half.y, half.z),
            Vec3::new(half.x, half.y, half.z),
            Vec3::new(-half.x, half.y, half.z),
        ]
        .map(|p| world.transform_point3(p));
        let faces = [
            ([0, 1, 2, 3], Vec3::NEG_Z),
            ([4, 7, 6, 5], Vec3::Z),
            ([0, 4, 5, 1], Vec3::NEG_Y),
            ([3, 2, 6, 7], Vec3::Y),
            ([0, 3, 7, 4], Vec3::NEG_X),
            ([1, 5, 6, 2], Vec3::X),
        ];
        let light = glam::Vec3::new(-0.35, 0.7, 0.6).normalize();
        for (idx, normal) in faces {
            let world_n = world.transform_vector3(normal).normalize_or(normal);
            let shade = 0.55 + 0.45 * world_n.dot(light).abs().min(1.0);
            let rgb = [tint[0] * shade, tint[1] * shade, tint[2] * shade];
            let verts = idx.map(|i| Vertex {
                world: corners[i],
                uv: Vec2::ZERO,
                paint: Paint::Solid { rgb },
            });
            self.quad(&verts, view_proj, viewport, opacity);
            // Edge overlay makes the cube readable at a distance.
            for pair in [(0, 1), (1, 2), (2, 3), (3, 0)] {
                self.line_3d(
                    corners[idx[pair.0]],
                    corners[idx[pair.1]],
                    view_proj,
                    [0.08, 0.1, 0.14],
                );
            }
        }
    }

    fn line_3d(&mut self, a: Vec3, b: Vec3, view_proj: &glam::Mat4, rgb: [f32; 3]) {
        let pa = project(a, view_proj, self.width, self.height);
        let pb = project(b, view_proj, self.width, self.height);
        if let (Some(pa), Some(pb)) = (pa, pb) {
            self.line(pa.0, pa.1, pb.0, pb.1, rgb);
        }
    }

    fn line(&mut self, x0: f32, y0: f32, x1: f32, y1: f32, rgb: [f32; 3]) {
        let steps = ((x1 - x0).abs().max((y1 - y0).abs())).round().max(1.0) as u32;
        for i in 0..=steps {
            let t = i as f32 / steps as f32;
            let x = (x0 + (x1 - x0) * t).round() as i32;
            let y = (y0 + (y1 - y0) * t).round() as i32;
            if x >= 0 && y >= 0 && (x as u32) < self.width && (y as u32) < self.height {
                let idx = (y as u32 * self.width + x as u32) as usize;
                self.color[idx] = rgb;
            }
        }
    }

    fn resolve(self, width: u32, height: u32, ss: u32) -> Image {
        let mut pixels = Vec::with_capacity((width * height * 4) as usize);
        for y in 0..height {
            for x in 0..width {
                let mut acc = [0.0f32; 3];
                for dy in 0..ss {
                    for dx in 0..ss {
                        let sx = x * ss + dx;
                        let sy = y * ss + dy;
                        let c = self.color[(sy * self.width + sx) as usize];
                        acc[0] += c[0];
                        acc[1] += c[1];
                        acc[2] += c[2];
                    }
                }
                let n = (ss * ss) as f32;
                pixels.extend_from_slice(&[
                    to_u8(acc[0] / n),
                    to_u8(acc[1] / n),
                    to_u8(acc[2] / n),
                    255,
                ]);
            }
        }
        Image {
            width,
            height,
            pixels,
        }
    }
}

fn paint_background(raster: &mut Raster, runtime: &Runtime, _camera: &Camera) {
    let base = runtime.config.de.wallpaper.colour;
    for y in 0..raster.height {
        let t = y as f32 / raster.height as f32;
        let horizon = (1.0 - (t - 0.55).abs() * 2.2).max(0.0);
        for x in 0..raster.width {
            let mut c = [
                base[0] * (0.55 + 0.45 * (1.0 - t)) + 0.02 * horizon,
                base[1] * (0.55 + 0.45 * (1.0 - t)) + 0.025 * horizon,
                base[2] * (0.55 + 0.45 * (1.0 - t)) + 0.05 * horizon,
            ];
            if runtime.config.de.wallpaper.kind == "skybox" {
                let h = hash_u32(x / 3 + (y / 3) * 7919);
                if h % 997 == 0 && t < 0.75 {
                    let b = 0.5 + (h % 100) as f32 / 200.0;
                    c = [c[0] + b, c[1] + b, c[2] + b];
                }
            }
            let i = (y * raster.width + x) as usize;
            raster.color[i] = c;
            raster.depth[i] = f32::INFINITY;
        }
    }
}

fn draw_gizmo(
    raster: &mut Raster,
    runtime: &Runtime,
    view_proj: &glam::Mat4,
    _viewport: &Viewport,
    ss: u32,
) {
    let (Some(gizmo), Some(selected)) = (&runtime.gizmo, runtime.selected) else {
        return;
    };
    if selected != gizmo.node {
        return;
    }
    let centre = project(gizmo.centre, view_proj, raster.width, raster.height);
    let Some(centre) = centre else {
        return;
    };
    let colors = [[1.0, 0.28, 0.25], [0.35, 1.0, 0.4], [0.32, 0.55, 1.0]];
    for (i, axis) in [Axis::X, Axis::Y, Axis::Z].into_iter().enumerate() {
        let tip = gizmo.centre + gizmo.axis_world(axis) * gizmo.size;
        if let Some((x, y, _)) = project(tip, view_proj, raster.width, raster.height) {
            raster.line(centre.0, centre.1, x, y, colors[i]);
            draw_square(raster, x, y, 3 * ss, colors[i]);
        }
    }
}

fn draw_square(raster: &mut Raster, x: f32, y: f32, half: u32, rgb: [f32; 3]) {
    let cx = x.round() as i32;
    let cy = y.round() as i32;
    for dy in -(half as i32)..=(half as i32) {
        for dx in -(half as i32)..=(half as i32) {
            let px = cx + dx;
            let py = cy + dy;
            if dx.abs() + dy.abs() <= half as i32 * 2
                && px >= 0
                && py >= 0
                && (px as u32) < raster.width
                && (py as u32) < raster.height
            {
                let idx = (py as u32 * raster.width + px as u32) as usize;
                raster.color[idx] = rgb;
            }
        }
    }
}

fn project(p: Vec3, vp: &glam::Mat4, width: u32, height: u32) -> Option<(f32, f32, f32)> {
    let clip = *vp * p.extend(1.0);
    if clip.w <= 1.0e-4 || !clip.is_finite() {
        return None;
    }
    let ndc = clip.truncate() / clip.w;
    Some((
        (ndc.x * 0.5 + 0.5) * width as f32,
        (1.0 - (ndc.y * 0.5 + 0.5)) * height as f32,
        clip.w,
    ))
}

fn edge(a: Vec2, b: Vec2, c: Vec2) -> f32 {
    (b.x - a.x) * (c.y - a.y) - (b.y - a.y) * (c.x - a.x)
}

fn sample_paint(paint: Paint, uv: Vec2, textures: &BTreeMap<NodeId, SurfaceTexture>) -> [f32; 4] {
    match paint {
        Paint::Solid { rgb } => [rgb[0], rgb[1], rgb[2], 1.0],
        Paint::Texture { node } => textures
            .get(&node)
            .map(|texture| sample_texture(texture, uv))
            .unwrap_or([0.0, 0.0, 0.0, 1.0]),
        Paint::Panel => {
            let line = if uv.y < 0.18 || uv.y > 0.86 || uv.x < 0.008 || uv.x > 0.992 {
                [0.15, 0.2, 0.28]
            } else {
                [0.055, 0.075, 0.11]
            };
            let items = (uv.x * 12.0).fract();
            let rgb = if items < 0.06 {
                [0.22, 0.3, 0.42]
            } else {
                line
            };
            [rgb[0], rgb[1], rgb[2], 1.0]
        }
        Paint::Surface { seed } => {
            if uv.y < 0.075 {
                let h = (seed % 7) as f32 / 7.0;
                [0.09 + h * 0.02, 0.1 + h * 0.02, 0.13 + h * 0.03, 1.0]
            } else if uv.y < 0.09 {
                [0.25, 0.29, 0.36, 1.0]
            } else if uv.x < 0.006 || uv.x > 0.994 || uv.y > 0.994 {
                [0.03, 0.04, 0.06, 1.0]
            } else {
                let base = seed_color(seed);
                let row = (uv.y * 16.0).floor();
                let text = if (uv.y * 32.0).fract() < 0.28
                    && uv.x > 0.06
                    && uv.x < 0.06 + 0.55 * (0.4 + (row as u32 % 7) as f32 / 10.0)
                {
                    [0.62, 0.68, 0.78]
                } else {
                    base
                };
                let checker = ((uv.x * 12.0).floor() as i32 + (uv.y * 12.0).floor() as i32) & 1;
                let rgb = if checker == 0 {
                    [text[0] * 1.03, text[1] * 1.03, text[2] * 1.03]
                } else {
                    text
                };
                [rgb[0], rgb[1], rgb[2], 1.0]
            }
        }
    }
}

fn sample_texture(texture: &SurfaceTexture, uv: Vec2) -> [f32; 4] {
    let w = texture.width as i32;
    let h = texture.height as i32;
    if w <= 0 || h <= 0 {
        return [0.0, 0.0, 0.0, 1.0];
    }
    let x = (uv.x.clamp(0.0, 1.0) * (w - 1) as f32).round() as usize;
    let y = (uv.y.clamp(0.0, 1.0) * (h - 1) as f32).round() as usize;
    let i = (y * texture.width as usize + x) * 4;
    let data = &texture.rgba;
    if i + 3 >= data.len() {
        return [0.0, 0.0, 0.0, 1.0];
    }
    [
        data[i] as f32 / 255.0,
        data[i + 1] as f32 / 255.0,
        data[i + 2] as f32 / 255.0,
        data[i + 3] as f32 / 255.0,
    ]
}

fn seed_color(seed: u32) -> [f32; 3] {
    let palette = [
        [0.055, 0.075, 0.11],
        [0.07, 0.09, 0.13],
        [0.06, 0.085, 0.1],
        [0.075, 0.07, 0.11],
    ];
    palette[(seed as usize) % palette.len()]
}

fn layer_tint(declaration: &tridim_api::types::LayerDeclaration) -> [f32; 3] {
    match &declaration.content {
        tridim_api::types::ContentSource::Scene(scene) => {
            fn first_color(node: &tridim_api::types::SceneNode) -> Option<[f32; 3]> {
                if let tridim_api::types::SceneContent::Mesh { material, .. } = &node.content {
                    let c = match material {
                        tridim_api::types::Material::Unlit { color } => *color,
                        tridim_api::types::Material::Pbr { base_color, .. } => *base_color,
                    };
                    return Some([c.r, c.g, c.b]);
                }
                node.children.iter().find_map(first_color)
            }
            scene
                .nodes
                .iter()
                .find_map(first_color)
                .unwrap_or([0.3, 0.55, 0.9])
        }
        tridim_api::types::ContentSource::Dmabuf(_) => [0.25, 0.75, 0.65],
        tridim_api::types::ContentSource::Model(_) => [0.95, 0.6, 0.2],
    }
}

fn hash_str(s: &str) -> u32 {
    let mut h: u32 = 0x811c_9dc5;
    for b in s.bytes() {
        h ^= b as u32;
        h = h.wrapping_mul(0x0100_0193);
    }
    h
}

fn hash_u32(mut x: u32) -> u32 {
    x ^= x >> 16;
    x = x.wrapping_mul(0x7feb_352d);
    x ^= x >> 15;
    x = x.wrapping_mul(0x846c_a68b);
    x ^ (x >> 16)
}

fn to_u8(v: f32) -> u8 {
    (v.clamp(0.0, 1.0) * 255.0).round() as u8
}

#[cfg(test)]
mod tests {
    use super::*;
    use tridim_api::types::{
        Color, ContentSource, Geometry, LayerDeclaration, LayerTransform, Material,
        SceneDescription, SceneNode,
    };
    use tridim_config::Config;

    fn viewport() -> Viewport {
        Viewport::new(1600.0, 900.0, 1.0)
    }

    fn framed_window() -> Runtime {
        let mut rt = Runtime::new(Config::default(), viewport());
        let w = rt.add_window_2d("term", "Terminal", Vec2::new(1200.0, 800.0));
        let c = rt
            .scene
            .world_position(w, Some(rt.camera.camera.position()))
            .unwrap();
        rt.camera.camera.target = c;
        rt.camera.camera.pitch = 0.0;
        rt.camera.camera.distance = 2.2;
        rt
    }

    #[test]
    fn renders_window_without_being_transparent() {
        let rt = framed_window();
        let img = render(
            &rt,
            640,
            360,
            RenderOptions {
                supersample: 1,
                draw_shell: false,
                draw_gizmo: false,
            },
        );
        assert_eq!(img.width, 640);
        assert_eq!(img.height, 360);
        let centre = img.pixel(320, 180);
        let bg = img.pixel(2, 2);
        assert_ne!(centre, bg, "window should cover the centre");
        let mut non_bg = 0;
        for y in (0..360).step_by(7) {
            for x in (0..640).step_by(7) {
                if img.pixel(x, y) != bg {
                    non_bg += 1;
                }
            }
        }
        assert!(non_bg > 40, "render looks empty: {non_bg}");
        std::fs::create_dir_all("target").unwrap();
        img.write_png("target/tridim-render.png").unwrap();
    }

    #[test]
    fn renders_layer_and_shell() {
        let mut rt = Runtime::new(Config::default(), viewport());
        let scene = SceneDescription {
            nodes: vec![SceneNode::mesh(
                "cube",
                Geometry::cube(0.5),
                Material::pbr(Color::rgb(0.2, 0.75, 1.0)),
            )],
            ..Default::default()
        };
        let decl = LayerDeclaration::new("layer", ContentSource::scene(scene))
            .world_size([0.8, 0.8, 0.8])
            .transform(LayerTransform::at([0.0, 1.3, 0.0]));
        rt.add_layer(decl, None).unwrap();
        rt.camera.camera.target = Vec3::new(0.0, 1.3, 0.0);
        rt.camera.camera.pitch = 0.0;
        rt.camera.camera.distance = 3.0;
        let img = render(
            &rt,
            480,
            270,
            RenderOptions {
                supersample: 2,
                draw_shell: true,
                draw_gizmo: true,
            },
        );
        assert_eq!(img.pixels.len(), 480 * 270 * 4);
        std::fs::create_dir_all("target").unwrap();
        img.write_png("target/tridim-layer.png").unwrap();
    }

    #[test]
    fn baseline_single_window_within_tolerance() {
        let rt = framed_window();
        let img = render(
            &rt,
            640,
            360,
            RenderOptions {
                supersample: 2,
                draw_shell: false,
                draw_gizmo: false,
            },
        );
        let path = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/baselines/single_window.png");
        if std::env::var_os("UPDATE_BASELINE").is_some() {
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            img.write_png(&path).unwrap();
        }
        let base = Image::read_png(&path).unwrap_or_else(|e| {
            panic!(
                "missing baseline {}: {e}; run UPDATE_BASELINE=1 cargo test",
                path.display()
            )
        });
        let (mean, fraction) = img.diff(&base);
        assert!(mean < 3.0, "mean pixel difference {mean}");
        assert!(fraction < 0.02, "changed pixel fraction {fraction}");
    }
}
