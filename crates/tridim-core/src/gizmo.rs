//! Blender-style transform gizmo geometry and screen-space hit testing.
//!
//! The gizmo is presented after a title-bar click/tap (or a long press on a
//! window). It is rendered in 3D but sized in screen pixels so it stays usable
//! at any depth. Handles are tested in screen space with a 44 px touch target.
//! Actual drag mathematics lives in `input` as pointer / gesture ownership
//! transitions so that mouse, pen and touch share one path.

use glam::{Quat, Vec2, Vec3};
use serde::{Deserialize, Serialize};

use crate::camera::{Camera, Viewport};
use crate::math::project_point;
use crate::scene::NodeId;
use crate::snap::Axis;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum GizmoMode {
    Translate,
    Rotate,
    Scale,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum GizmoHandle {
    Translate { axis: Axis },
    Rotate { axis: Axis },
    Scale { axis: Axis },
    ScaleUniform,
}

#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
pub struct Gizmo {
    pub node: NodeId,
    pub mode: GizmoMode,
    pub centre: Vec3,
    pub orientation: Quat,
    /// Arm length in world metres; the compositor derives it from a target
    /// pixel length at the current camera distance.
    pub size: f32,
}

impl Gizmo {
    pub fn new(node: NodeId, centre: Vec3, orientation: Quat, mode: GizmoMode) -> Self {
        Self {
            node,
            mode,
            centre,
            orientation: orientation.normalize(),
            size: 0.6,
        }
    }

    pub fn with_pixel_size(mut self, camera: &Camera, viewport: Viewport, pixels: f32) -> Self {
        let distance = (self.centre - camera.position()).length();
        let wpp = 2.0 * distance * (camera.fov_y * 0.5).tan() / viewport.height.max(1.0);
        self.size = (pixels * wpp).clamp(0.08, 4.0);
        self
    }

    pub fn axis_world(&self, axis: Axis) -> Vec3 {
        (self.orientation * axis.vector()).normalize_or(axis.vector())
    }

    pub fn handles(&self) -> Vec<GizmoHandle> {
        match self.mode {
            GizmoMode::Translate => [Axis::X, Axis::Y, Axis::Z]
                .into_iter()
                .map(|axis| GizmoHandle::Translate { axis })
                .collect(),
            GizmoMode::Rotate => [Axis::X, Axis::Y, Axis::Z]
                .into_iter()
                .map(|axis| GizmoHandle::Rotate { axis })
                .collect(),
            GizmoMode::Scale => {
                let mut v: Vec<_> = [Axis::X, Axis::Y, Axis::Z]
                    .into_iter()
                    .map(|axis| GizmoHandle::Scale { axis })
                    .collect();
                v.push(GizmoHandle::ScaleUniform);
                v
            }
        }
    }

    /// Returns the closest handle within `slop_px`, preferring closer screen
    /// geometry and then translation > rotation > scale.
    pub fn hit_test(
        &self,
        camera: &Camera,
        viewport: Viewport,
        screen: Vec2,
        touch: bool,
    ) -> Option<(GizmoHandle, f32)> {
        let vp = camera.view_projection(viewport);
        let slop = if touch { 22.0 } else { 9.0 };
        let mut best: Option<(GizmoHandle, f32)> = None;
        let mut consider = |handle: GizmoHandle, dist: f32| {
            if dist <= slop && best.map(|b| dist < b.1).unwrap_or(true) {
                best = Some((handle, dist));
            }
        };
        let centre_px = project_point(self.centre, vp, viewport.size())?;
        for handle in self.handles() {
            match handle {
                GizmoHandle::Translate { axis } => {
                    let tip = self.centre + self.axis_world(axis) * self.size;
                    if let Some(tip_px) = project_point(tip, vp, viewport.size()) {
                        consider(handle, distance_to_segment(screen, centre_px, tip_px));
                    }
                }
                GizmoHandle::Rotate { axis } => {
                    let normal = self.axis_world(axis);
                    let (u, v) = orthonormal_basis(normal);
                    let mut prev: Option<Vec2> = None;
                    for i in 0..=48 {
                        let angle = i as f32 / 48.0 * std::f32::consts::TAU;
                        let p = self.centre + (u * angle.cos() + v * angle.sin()) * self.size;
                        let Some(px) = project_point(p, vp, viewport.size()) else {
                            prev = None;
                            continue;
                        };
                        if let Some(last) = prev {
                            consider(handle, distance_to_segment(screen, last, px));
                        }
                        prev = Some(px);
                    }
                }
                GizmoHandle::Scale { axis } => {
                    let tip = self.centre + self.axis_world(axis) * self.size;
                    if let Some(tip_px) = project_point(tip, vp, viewport.size()) {
                        consider(handle, (screen - tip_px).length());
                    }
                }
                GizmoHandle::ScaleUniform => {
                    if let Some(p) = project_point(
                        self.centre + self.axis_world(Axis::Y) * self.size * 1.25,
                        vp,
                        viewport.size(),
                    ) {
                        consider(handle, (screen - p).length());
                    }
                }
            }
        }
        best
    }

    /// Applies a world translation delta to a window transform while keeping
    /// the gizmo attached. Rotation/scale are applied by the input engine.
    pub fn translate_delta(&self, axis: Axis, amount: f32) -> Vec3 {
        self.axis_world(axis) * amount
    }

    pub fn world_axis_rotation(&self, axis: Axis, radians: f32) -> Quat {
        Quat::from_axis_angle(self.axis_world(axis), radians)
    }
}

fn orthonormal_basis(normal: Vec3) -> (Vec3, Vec3) {
    let n = normal.normalize_or(Vec3::Y);
    let helper = if n.y.abs() > 0.9 { Vec3::X } else { Vec3::Y };
    let u = helper.cross(n).normalize_or(Vec3::X);
    let v = n.cross(u).normalize_or(Vec3::Z);
    (u, v)
}

fn distance_to_segment(p: Vec2, a: Vec2, b: Vec2) -> f32 {
    let ab = b - a;
    let len2 = ab.length_squared();
    if len2 < 1e-9 {
        return (p - a).length();
    }
    let t = ((p - a).dot(ab) / len2).clamp(0.0, 1.0);
    (p - (a + ab * t)).length()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn axis_line_is_hit_at_its_screen_projection() {
        let camera = Camera::default();
        let vp = Viewport::new(1600.0, 900.0, 1.0);
        let gizmo = Gizmo::new(NodeId(1), Vec3::ZERO, Quat::IDENTITY, GizmoMode::Translate)
            .with_pixel_size(&camera, vp, 120.0);
        let vp_mat = camera.view_projection(vp);
        let tip = gizmo.centre + gizmo.axis_world(Axis::X) * gizmo.size;
        let px = project_point(tip, vp_mat, vp.size()).unwrap();
        let hit = gizmo.hit_test(&camera, vp, px, false);
        assert!(matches!(
            hit,
            Some((GizmoHandle::Translate { axis: Axis::X }, _))
        ));
    }

    #[test]
    fn distant_taps_miss() {
        let camera = Camera::default();
        let vp = Viewport::new(1600.0, 900.0, 1.0);
        let gizmo = Gizmo::new(NodeId(1), Vec3::ZERO, Quat::IDENTITY, GizmoMode::Translate)
            .with_pixel_size(&camera, vp, 120.0);
        assert!(gizmo
            .hit_test(&camera, vp, Vec2::new(20.0, 20.0), false)
            .is_none());
    }
}
