//! Tridim desktop-shell models shared by the compositor and the shell process.
//!
//! The shell is deliberately data-first: panels, notifications and launcher
//! items are placed in the same 3D scene as windows, so they receive the same
//! picking, touch-target inflation and gesture arbitration. This crate does
//! not render; it produces placements and hit-testable rectangles that the
//! compositor renders. The full GTK/Qt shell process is specified in
//! `docs/06-de-suite.md`; these models are the stable interface it uses.

use glam::{Mat3, Mat4, Quat, Vec2, Vec3};
use serde::{Deserialize, Serialize};

use tridim_core::camera::{Camera, Viewport};

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct PanelItem {
    pub id: String,
    pub label: String,
    /// Fraction of the panel width, starting at 0.
    pub x: f32,
    pub width: f32,
    pub action: String,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct PanelSegment {
    pub transform: Mat4,
    pub size: Vec2,
    pub items: Vec<PanelItem>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum NotificationLevel {
    Info,
    Warning,
    Critical,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Notification {
    pub id: u64,
    pub app_id: String,
    pub summary: String,
    pub body: String,
    pub level: NotificationLevel,
    pub created_ms: u64,
    pub actions: Vec<String>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct NotificationPlacement {
    pub id: u64,
    pub transform: Mat4,
    pub size: Vec2,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct LauncherItem {
    pub id: String,
    pub label: String,
    pub icon: Option<String>,
    pub action: String,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct LauncherCell {
    pub item: LauncherItem,
    pub transform: Mat4,
    pub size: Vec2,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct ShellSettings {
    pub panel_segments: usize,
    pub panel_radius: f32,
    pub panel_height: f32,
    pub panel_drop: f32,
    pub notification_distance: f32,
    pub notification_width: f32,
    pub notification_height: f32,
    pub launcher_columns: usize,
    pub launcher_icon_size: f32,
    pub launcher_spacing: f32,
}

impl Default for ShellSettings {
    fn default() -> Self {
        Self {
            panel_segments: 5,
            panel_radius: 1.15,
            panel_height: 0.16,
            panel_drop: 0.42,
            notification_distance: 1.55,
            notification_width: 0.5,
            notification_height: 0.18,
            launcher_columns: 4,
            launcher_icon_size: 0.2,
            launcher_spacing: 0.06,
        }
    }
}

/// Head-locked placement helper. The shell is positioned in camera space but
/// written into world space, so it is picked, occluded and rendered by the
/// exact same path as windows. It is not a separate overlay compositor.
#[derive(Clone, Copy, Debug)]
pub struct ShellSpace {
    pub right: Vec3,
    pub up: Vec3,
    pub forward: Vec3,
    pub eye: Vec3,
}

impl ShellSpace {
    pub fn from_camera(camera: &Camera) -> Self {
        let forward = camera.forward();
        let right = camera.right();
        let up = camera.up();
        Self {
            right,
            up,
            forward,
            eye: camera.position(),
        }
    }

    /// Camera-space to world. `z` is metres in front of the eye.
    pub fn point(&self, x: f32, y: f32, z: f32) -> Vec3 {
        self.eye + self.right * x + self.up * y + self.forward * z
    }

    /// Billboards the local XY plane toward the eye while keeping up aligned
    /// with the camera's up.
    pub fn billboard(&self) -> Quat {
        let normal = -self.forward;
        let m = Mat3::from_cols(self.right, self.up, normal);
        Quat::from_mat3(&m)
    }

    /// Faces the eye from an off-centre position, preserving the camera's up.
    /// This is the correct billboard for side-mounted notifications/panels;
    /// using only the camera forward leaves them visibly skewed.
    pub fn billboard_at(&self, pos: Vec3) -> Quat {
        let to_eye = self.eye - pos;
        let dir = match to_eye.try_normalize() {
            Some(d) => d,
            None => return self.billboard(),
        };
        let right = self.up.cross(dir).normalize_or(self.right);
        let up = dir.cross(right).normalize_or(self.up);
        Quat::from_mat3(&Mat3::from_cols(right, up, dir))
    }
}

/// Builds `count` panel segments on a shallow arc in front of the user.
/// Segment 0 is left-most. The panel is symmetric and leaves the centre free
/// for a launcher/overview handle on touch devices.
pub fn panel_segments(camera: &Camera, settings: &ShellSettings) -> Vec<PanelSegment> {
    let space = ShellSpace::from_camera(camera);
    let n = settings.panel_segments.max(1);
    let total_arc = 1.15f32;
    let seg_arc = total_arc / n as f32;
    let width = 2.0 * settings.panel_radius * (seg_arc * 0.5).sin() * 0.92;
    let mut out = Vec::with_capacity(n);
    for i in 0..n {
        let t = if n == 1 {
            0.5
        } else {
            i as f32 / (n - 1) as f32
        };
        let yaw = (t - 0.5) * total_arc;
        let local = Vec3::new(
            yaw.sin() * settings.panel_radius,
            -settings.panel_drop,
            yaw.cos() * settings.panel_radius,
        );
        let pos = space.eye + space.right * local.x + space.up * local.y + space.forward * local.z;
        let rotation = space.billboard_at(pos);
        let transform = Mat4::from_scale_rotation_translation(Vec3::ONE, rotation, pos);
        let mut items = Vec::new();
        let per = 3;
        for k in 0..per {
            items.push(PanelItem {
                id: format!("seg{i}-item{k}"),
                label: match k {
                    0 => "workspaces".into(),
                    1 => "clock".into(),
                    _ => "status".into(),
                },
                x: k as f32 / per as f32 + 0.02,
                width: 1.0 / per as f32 - 0.04,
                action: match k {
                    0 => "workspace".into(),
                    1 => "calendar".into(),
                    _ => "status-menu".into(),
                },
            });
        }
        out.push(PanelSegment {
            transform,
            size: Vec2::new(width, settings.panel_height),
            items,
        });
    }
    out
}

/// Right-aligned notification stack, billboarded in front of the user.
pub fn notification_placements(
    camera: &Camera,
    settings: &ShellSettings,
    notifications: &[Notification],
    max_visible: usize,
) -> Vec<NotificationPlacement> {
    let space = ShellSpace::from_camera(camera);
    let mut out = Vec::new();
    for (i, n) in notifications.iter().take(max_visible).enumerate() {
        let x = 0.34 + settings.notification_width * 0.5;
        let y = 0.26 - i as f32 * (settings.notification_height + 0.035);
        let pos = space.point(x, y, settings.notification_distance);
        let rotation = space.billboard_at(pos);
        out.push(NotificationPlacement {
            id: n.id,
            transform: Mat4::from_scale_rotation_translation(Vec3::ONE, rotation, pos),
            size: Vec2::new(settings.notification_width, settings.notification_height),
        });
    }
    out
}

/// Spatial launcher grid, slightly below eye level and close enough to tap.
pub fn launcher_grid(
    camera: &Camera,
    settings: &ShellSettings,
    items: &[LauncherItem],
) -> Vec<LauncherCell> {
    let space = ShellSpace::from_camera(camera);
    let cols = settings.launcher_columns.max(1);
    let cell = settings.launcher_icon_size + settings.launcher_spacing;
    let rows = items.len().div_ceil(cols);
    let origin_x = -(cols.saturating_sub(1) as f32) * cell * 0.5;
    let origin_y = (rows.saturating_sub(1) as f32) * cell * 0.5 - 0.05;
    let z = 1.15;
    let mut out = Vec::new();
    for (i, item) in items.iter().enumerate() {
        let row = i / cols;
        let col = i % cols;
        let pos = space.point(
            origin_x + col as f32 * cell,
            origin_y - row as f32 * cell,
            z,
        );
        let rotation = space.billboard_at(pos);
        out.push(LauncherCell {
            item: item.clone(),
            transform: Mat4::from_scale_rotation_translation(Vec3::ONE, rotation, pos),
            size: Vec2::splat(settings.launcher_icon_size),
        });
    }
    out
}

/// Screen-space hit test for a rectangle on a billboarded shell surface.
/// `min_target_px` expands small items to a touch-safe target.
pub fn hit_test_rect(
    transform: Mat4,
    size: Vec2,
    camera: &Camera,
    viewport: Viewport,
    screen: Vec2,
    min_target_px: f32,
) -> Option<Vec2> {
    let inv = transform.inverse();
    let ray = camera.screen_ray(screen, viewport)?;
    let local_ray = ray.transformed(inv)?;
    let t = local_ray.plane_t(Vec3::ZERO, Vec3::Z)?;
    if t < 0.0 {
        return None;
    }
    let local = local_ray.at(t);
    let wpp = 2.0
        * (transform.transform_point3(Vec3::ZERO) - camera.position()).length()
        * (camera.fov_y * 0.5).tan()
        / viewport.height.max(1.0);
    let pad = (min_target_px * 0.5 * wpp).min(0.12);
    if local.x.abs() <= size.x * 0.5 + pad && local.y.abs() <= size.y * 0.5 + pad {
        Some(Vec2::new(local.x / size.x + 0.5, 0.5 - local.y / size.y))
    } else {
        None
    }
}

/// Runtime shell state. The compositor keeps one of these; the DE process
/// receives changes via the shell IPC boundary (D-Bus/portal style), not by
/// mutating the compositor's scene directly.
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct ShellState {
    pub launcher_open: bool,
    pub notifications: Vec<Notification>,
    pub lock_screen: bool,
    pub panel_hidden: bool,
    pub next_notification_id: u64,
}

impl ShellState {
    pub fn notify(
        &mut self,
        app_id: impl Into<String>,
        summary: impl Into<String>,
        body: impl Into<String>,
        level: NotificationLevel,
        created_ms: u64,
    ) -> u64 {
        let id = self.next_notification_id;
        self.next_notification_id += 1;
        self.notifications.push(Notification {
            id,
            app_id: app_id.into(),
            summary: summary.into(),
            body: body.into(),
            level,
            created_ms,
            actions: Vec::new(),
        });
        const MAX: usize = 64;
        if self.notifications.len() > MAX {
            self.notifications.remove(0);
        }
        id
    }

    pub fn dismiss(&mut self, id: u64) -> bool {
        let before = self.notifications.len();
        self.notifications.retain(|n| n.id != id);
        self.notifications.len() != before
    }

    pub fn toggle_launcher(&mut self) {
        self.launcher_open = !self.launcher_open;
    }

    pub fn close_overlays(&mut self) -> bool {
        let was_open = self.launcher_open;
        self.launcher_open = false;
        was_open
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn camera() -> Camera {
        Camera::default()
    }

    #[test]
    fn panel_is_in_front_of_camera() {
        let c = camera();
        let segs = panel_segments(&c, &ShellSettings::default());
        assert_eq!(segs.len(), 5);
        let forward = c.forward();
        for s in segs {
            let p = s.transform.transform_point3(Vec3::ZERO);
            assert!((p - c.position()).dot(forward) > 0.5);
        }
    }

    #[test]
    fn notifications_billboard_toward_camera() {
        let c = camera();
        let n = Notification {
            id: 1,
            app_id: "app".into(),
            summary: "hi".into(),
            body: "there".into(),
            level: NotificationLevel::Info,
            created_ms: 0,
            actions: vec![],
        };
        let p = notification_placements(&c, &ShellSettings::default(), &[n], 4);
        assert_eq!(p.len(), 1);
        let normal = p[0].transform.transform_vector3(Vec3::Z);
        let to_eye = (c.position() - p[0].transform.transform_point3(Vec3::ZERO)).normalize();
        assert!(normal.dot(to_eye) > 0.99);
    }

    #[test]
    fn launcher_grid_is_spatial_and_hit_testable() {
        let c = camera();
        let vp = Viewport::new(1600.0, 900.0, 1.0);
        let items: Vec<_> = (0..7)
            .map(|i| LauncherItem {
                id: format!("app{i}"),
                label: format!("App {i}"),
                icon: None,
                action: format!("launch:app{i}"),
            })
            .collect();
        let cells = launcher_grid(&c, &ShellSettings::default(), &items);
        assert_eq!(cells.len(), 7);
        let cell = &cells[0];
        let centre = cell.transform.transform_point3(Vec3::ZERO);
        let screen = c.project(centre, vp).unwrap();
        let uv = hit_test_rect(cell.transform, cell.size, &c, vp, screen, 44.0);
        assert!(uv.is_some());
    }
}
