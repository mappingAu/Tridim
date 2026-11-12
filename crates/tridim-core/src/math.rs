//! Small geometric primitives shared by camera, picking and gizmos.
//!
//! The public math types are re-exported from `glam` so downstream crates do
//! not have to agree on two vector types. Everything in Tridim is metres with
//! +Y up. A layer's local plane is the XY plane and faces local +Z.

use glam::{Mat4, Vec2, Vec3, Vec4};
use serde::{Deserialize, Serialize};

pub use glam::{Mat3, Quat};

/// The canonical up axis. Tridim intentionally does not support Z-up scenes:
/// glTF, Blender's native export and all supported GPU APIs can be adapted at
/// the boundary, while one canonical axis keeps layout and picking code simple.
pub const WORLD_UP: Vec3 = Vec3::Y;

/// A normalized ray in world space.
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
pub struct Ray {
    pub origin: Vec3,
    pub direction: Vec3,
}

impl Ray {
    /// Constructs a normalized ray. Returns `None` for zero/non-finite input.
    pub fn new(origin: Vec3, direction: Vec3) -> Option<Self> {
        if !origin.is_finite() || !direction.is_finite() {
            return None;
        }
        let len = direction.length();
        if len < 1.0e-9 {
            return None;
        }
        Some(Self {
            origin,
            direction: direction / len,
        })
    }

    pub fn at(&self, t: f32) -> Vec3 {
        self.origin + self.direction * t
    }

    /// Transforms the ray by a matrix, preserving parameterisation for rigid
    /// transforms and returning a normalized ray otherwise.
    pub fn transformed(&self, m: Mat4) -> Option<Self> {
        let origin = m.transform_point3(self.origin);
        let tip = m.transform_point3(self.origin + self.direction);
        Self::new(origin, tip - origin)
    }

    /// Intersects an infinite plane. `normal` need not be normalized.
    /// Returns the ray parameter `t`; negative hits are allowed.
    pub fn plane_t(&self, point: Vec3, normal: Vec3) -> Option<f32> {
        let n = normal.try_normalize()?;
        let denom = self.direction.dot(n);
        if denom.abs() < 1.0e-7 {
            return None;
        }
        Some((point - self.origin).dot(n) / denom)
    }

    pub fn point_at_plane(&self, point: Vec3, normal: Vec3) -> Option<Vec3> {
        self.plane_t(point, normal).map(|t| self.at(t))
    }

    pub fn aabb_t(&self, min: Vec3, max: Vec3) -> Option<f32> {
        aabb_ray_t(self, min, max)
    }
}

/// Slab test. Returns the entry parameter when the ray starts outside and the
/// exit parameter when it starts inside; `None` on a miss.
pub fn aabb_ray_t(ray: &Ray, min: Vec3, max: Vec3) -> Option<f32> {
    let mut tmin = 0.0f32;
    let mut tmax = f32::INFINITY;
    for axis in 0..3 {
        let o = ray.origin[axis];
        let d = ray.direction[axis];
        if d.abs() < 1.0e-9 {
            if o < min[axis] || o > max[axis] {
                return None;
            }
            continue;
        }
        let inv = 1.0 / d;
        let mut t0 = (min[axis] - o) * inv;
        let mut t1 = (max[axis] - o) * inv;
        if t0 > t1 {
            std::mem::swap(&mut t0, &mut t1);
        }
        tmin = tmin.max(t0);
        tmax = tmax.min(t1);
        if tmin > tmax {
            return None;
        }
    }
    if tmax < 0.0 {
        None
    } else {
        Some(tmin)
    }
}

/// Intersects an oriented box described by its local half extents and world
/// matrix.
pub fn obb_ray_t(ray: &Ray, world: Mat4, half_extents: Vec3) -> Option<f32> {
    let inv = world.inverse();
    if !inv.is_finite() {
        return None;
    }
    let local = ray.transformed(inv)?;
    local.aabb_t(-half_extents, half_extents)
}

/// Builds a camera ray for a screen pixel.
///
/// `depth_range` describes the backend's NDC convention: `[-1, 1]` for GL /
/// GLES, `[0, 1]` for Vulkan / D3D. `viewport` is in physical pixels.
pub fn screen_ray(
    screen: Vec2,
    viewport: Vec2,
    inv_view_proj: Mat4,
    depth_range: [f32; 2],
) -> Option<Ray> {
    if viewport.x <= 0.0
        || viewport.y <= 0.0
        || screen.x < 0.0
        || screen.y < 0.0
        || screen.x > viewport.x
        || screen.y > viewport.y
    {
        return None;
    }
    let ndc_x = (screen.x / viewport.x) * 2.0 - 1.0;
    let ndc_y = 1.0 - (screen.y / viewport.y) * 2.0;
    let near = inv_view_proj.project_point3(Vec3::new(ndc_x, ndc_y, depth_range[0]));
    let far = inv_view_proj.project_point3(Vec3::new(ndc_x, ndc_y, depth_range[1]));
    if !near.is_finite() || !far.is_finite() {
        return None;
    }
    Ray::new(near, far - near)
}

/// Projects a world point to top-left-origin pixel coordinates.
pub fn project_point(point: Vec3, view_proj: Mat4, viewport: Vec2) -> Option<Vec2> {
    let clip: Vec4 = view_proj * point.extend(1.0);
    if clip.w <= 1.0e-7 || !clip.is_finite() {
        return None;
    }
    let ndc = clip.truncate() / clip.w;
    Some(Vec2::new(
        (ndc.x * 0.5 + 0.5) * viewport.x,
        (1.0 - (ndc.y * 0.5 + 0.5)) * viewport.y,
    ))
}

/// World-space size of one pixel at a given view depth.
pub fn world_per_pixel(distance: f32, fov_y: f32, viewport_height: f32) -> f32 {
    if viewport_height <= 0.0 {
        return 0.0;
    }
    2.0 * distance.max(0.0) * (fov_y * 0.5).tan() / viewport_height
}

/// A world-space axis-aligned box. Used for overview fitting and coarse
/// culling; precise picking uses oriented boxes.
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
pub struct Aabb {
    pub min: Vec3,
    pub max: Vec3,
}

impl Aabb {
    pub fn new(min: Vec3, max: Vec3) -> Self {
        Self {
            min: min.min(max),
            max: min.max(max),
        }
    }

    pub fn from_center_half(center: Vec3, half: Vec3) -> Self {
        Self::new(center - half.abs(), center + half.abs())
    }

    pub fn union(self, other: Self) -> Self {
        Self::new(self.min.min(other.min), self.max.max(other.max))
    }

    pub fn expand(self, amount: f32) -> Self {
        Self::new(
            self.min - Vec3::splat(amount),
            self.max + Vec3::splat(amount),
        )
    }

    pub fn center(&self) -> Vec3 {
        (self.min + self.max) * 0.5
    }

    pub fn half_extents(&self) -> Vec3 {
        (self.max - self.min) * 0.5
    }

    pub fn radius(&self) -> f32 {
        self.half_extents().length()
    }

    pub fn is_finite(&self) -> bool {
        self.min.is_finite() && self.max.is_finite()
    }

    pub fn corners(&self) -> [Vec3; 8] {
        [
            Vec3::new(self.min.x, self.min.y, self.min.z),
            Vec3::new(self.max.x, self.min.y, self.min.z),
            Vec3::new(self.min.x, self.max.y, self.min.z),
            Vec3::new(self.max.x, self.max.y, self.min.z),
            Vec3::new(self.min.x, self.min.y, self.max.z),
            Vec3::new(self.max.x, self.min.y, self.max.z),
            Vec3::new(self.min.x, self.max.y, self.max.z),
            Vec3::new(self.max.x, self.max.y, self.max.z),
        ]
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use glam::Quat;

    #[test]
    fn ray_plane_and_aabb() {
        let ray = Ray::new(Vec3::new(0.0, 0.0, 3.0), Vec3::NEG_Z).unwrap();
        assert!((ray.plane_t(Vec3::ZERO, Vec3::Z).unwrap() - 3.0).abs() < 1e-6);
        assert_eq!(ray.aabb_t(Vec3::splat(-1.0), Vec3::splat(1.0)), Some(2.0));
    }

    #[test]
    fn obb_rotation_is_respected() {
        let world = Mat4::from_rotation_y(std::f32::consts::FRAC_PI_4);
        // A ray offset on +X misses a narrow box that is rotated 45 degrees
        // around Y, while the unrotated box is still hit.
        let ray = Ray::new(Vec3::new(0.18, 0.0, 2.0), Vec3::NEG_Z).unwrap();
        assert!(obb_ray_t(&ray, world, Vec3::new(0.2, 0.5, 0.01)).is_none());
        assert!(obb_ray_t(&ray, Mat4::IDENTITY, Vec3::new(0.2, 0.5, 0.01)).is_some());
    }

    #[test]
    fn screen_projection_round_trip() {
        let view = Mat4::look_at_rh(Vec3::new(0.0, 0.0, 3.0), Vec3::ZERO, Vec3::Y);
        let proj = Mat4::perspective_rh_gl(60f32.to_radians(), 16.0 / 9.0, 0.05, 100.0);
        let vp = proj * view;
        let inv = vp.inverse();
        let viewport = Vec2::new(1600.0, 900.0);
        let screen = Vec2::new(800.0, 450.0);
        let ray = screen_ray(screen, viewport, inv, [-1.0, 1.0]).unwrap();
        assert!(ray.origin.z > 2.0);
        assert!(ray.direction.z < -0.9);
        let p = Vec3::new(0.2, -0.1, 0.0);
        let s = project_point(p, vp, viewport).unwrap();
        let ray2 = screen_ray(s, viewport, inv, [-1.0, 1.0]).unwrap();
        let hit = ray2.point_at_plane(Vec3::ZERO, Vec3::Z).unwrap();
        assert!((hit - p).length() < 0.01, "{hit:?} vs {p:?}");
    }

    #[test]
    fn rotated_quaternion_stays_normalized() {
        let q = Quat::from_rotation_y(0.3) * Quat::from_rotation_x(-0.2);
        assert!((q.length() - 1.0).abs() < 1e-6);
    }
}
