//! Orbit camera, framing helpers and fly-to animation.
//!
//! The default camera is a turntable: it looks at `target`, with `yaw` around
//! world +Y and `pitch` above the horizontal plane. `pitch = 0` puts the camera
//! level with the target; positive pitch looks down. This is the least
//! disorienting default for a desktop and matches Blender's turntable mode.
//! A trackball camera is deliberately not the default because windows have a
//! canonical up direction and a free trackball routinely leaves users lost.

use glam::{Mat4, Vec2, Vec3};
use serde::{Deserialize, Serialize};

use crate::math::{project_point, screen_ray, Aabb, Ray, WORLD_UP};

const MAX_PITCH: f32 = 89.0_f32.to_radians();
const MAX_ROLL: f32 = 180.0_f32.to_radians();

#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
pub struct Viewport {
    /// Physical pixels.
    pub width: f32,
    pub height: f32,
    /// Logical-to-physical scale, used only for touch target sizing and
    /// diagnostics. Geometry is always computed in physical pixels.
    pub scale: f32,
}

impl Viewport {
    pub fn new(width: f32, height: f32, scale: f32) -> Self {
        Self {
            width,
            height,
            scale: scale.max(0.5),
        }
    }

    pub fn size(&self) -> Vec2 {
        Vec2::new(self.width, self.height)
    }

    pub fn aspect(&self) -> f32 {
        if self.height <= 0.0 {
            1.0
        } else {
            self.width / self.height
        }
    }

    pub fn is_valid(&self) -> bool {
        self.width > 0.0 && self.height > 0.0 && self.width.is_finite() && self.height.is_finite()
    }
}

/// Serializable camera state. Animation interpolates this, never matrices.
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
pub struct CameraPose {
    pub target: Vec3,
    pub yaw: f32,
    pub pitch: f32,
    pub distance: f32,
    pub roll: f32,
}

impl CameraPose {
    pub fn normalize_angles(&mut self) {
        self.yaw = wrap_angle(self.yaw);
        self.pitch = self.pitch.clamp(-MAX_PITCH, MAX_PITCH);
        self.roll = self.roll.clamp(-MAX_ROLL, MAX_ROLL);
        self.distance = self.distance.clamp(0.25, 80.0);
    }

    /// Interpolates angles along the shortest arc and distance in log space.
    pub fn lerp(a: &Self, b: &Self, t: f32) -> Self {
        let t = t.clamp(0.0, 1.0);
        let yaw_delta = wrap_angle(b.yaw - a.yaw);
        let distance =
            (a.distance.max(1e-4).ln() * (1.0 - t) + b.distance.max(1e-4).ln() * t).exp();
        Self {
            target: a.target.lerp(b.target, t),
            yaw: wrap_angle(a.yaw + yaw_delta * t),
            pitch: a.pitch + (b.pitch - a.pitch) * t,
            distance,
            roll: a.roll + (b.roll - a.roll) * t,
        }
    }
}

impl Default for CameraPose {
    fn default() -> Self {
        Self {
            target: Vec3::ZERO,
            yaw: 0.0,
            pitch: 0.28,
            distance: 3.4,
            roll: 0.0,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Easing {
    Linear,
    SmoothStep,
    EaseInOutCubic,
    EaseOutExpo,
}

impl Easing {
    pub fn apply(self, t: f32) -> f32 {
        let t = t.clamp(0.0, 1.0);
        match self {
            Easing::Linear => t,
            Easing::SmoothStep => t * t * (3.0 - 2.0 * t),
            Easing::EaseInOutCubic => {
                if t < 0.5 {
                    4.0 * t * t * t
                } else {
                    1.0 - (-2.0 * t + 2.0).powi(3) / 2.0
                }
            }
            Easing::EaseOutExpo => {
                if t >= 1.0 {
                    1.0
                } else {
                    1.0 - (-10.0 * t).exp2()
                }
            }
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
pub struct Camera {
    pub target: Vec3,
    pub yaw: f32,
    pub pitch: f32,
    pub distance: f32,
    pub roll: f32,
    pub fov_y: f32,
    pub near: f32,
    pub far: f32,
    /// Hard bound for the orbit target. Prevents "lost in space" after
    /// pathological gestures; disabled only for explicitly unbounded scenes.
    pub target_bounds: Aabb,
    pub min_distance: f32,
    pub max_distance: f32,
}

impl Default for Camera {
    fn default() -> Self {
        Self {
            target: Vec3::ZERO,
            yaw: 0.0,
            pitch: 0.28,
            distance: 3.4,
            roll: 0.0,
            fov_y: 50f32.to_radians(),
            near: 0.03,
            far: 120.0,
            target_bounds: Aabb::new(Vec3::splat(-40.0), Vec3::splat(40.0)),
            min_distance: 0.35,
            max_distance: 30.0,
        }
    }
}

impl Camera {
    pub fn pose(&self) -> CameraPose {
        CameraPose {
            target: self.target,
            yaw: self.yaw,
            pitch: self.pitch,
            distance: self.distance,
            roll: self.roll,
        }
    }

    pub fn set_pose(&mut self, pose: CameraPose) {
        self.target = pose
            .target
            .clamp(self.target_bounds.min, self.target_bounds.max);
        self.yaw = wrap_angle(pose.yaw);
        self.pitch = pose.pitch.clamp(-MAX_PITCH, MAX_PITCH);
        self.distance = pose.distance.clamp(self.min_distance, self.max_distance);
        self.roll = pose.roll.clamp(-MAX_ROLL, MAX_ROLL);
    }

    pub fn offset(&self) -> Vec3 {
        Vec3::new(
            self.yaw.sin() * self.pitch.cos(),
            self.pitch.sin(),
            self.yaw.cos() * self.pitch.cos(),
        ) * self.distance
    }

    pub fn position(&self) -> Vec3 {
        self.target + self.offset()
    }

    pub fn forward(&self) -> Vec3 {
        (self.target - self.position()).normalize_or(Vec3::NEG_Z)
    }

    pub fn right(&self) -> Vec3 {
        let f = self.forward();
        let r = f.cross(WORLD_UP);
        if r.length_squared() < 1.0e-8 {
            Vec3::X
        } else {
            r.normalize()
        }
    }

    pub fn up(&self) -> Vec3 {
        let r = self.right();
        r.cross(self.forward()).normalize_or(WORLD_UP)
    }

    /// Camera-space basis after roll. `right`/`up` include roll; `forward` is
    /// unchanged.
    pub fn rolled_basis(&self) -> (Vec3, Vec3, Vec3) {
        let forward = self.forward();
        let cos = self.roll.cos();
        let sin = self.roll.sin();
        let right = self.right() * cos - self.up() * sin;
        let up = self.up() * cos + self.right() * sin;
        (right, up, forward)
    }

    pub fn view(&self) -> Mat4 {
        let base = Mat4::look_at_rh(self.position(), self.target, WORLD_UP);
        if self.roll.abs() < 1.0e-6 {
            base
        } else {
            // Rotate the whole view around the eye by the roll angle.
            Mat4::from_translation(self.position())
                * Mat4::from_axis_angle(self.forward(), -self.roll)
                * Mat4::from_translation(-self.position())
                * base
        }
    }

    pub fn projection(&self, aspect: f32) -> Mat4 {
        Mat4::perspective_rh_gl(
            self.fov_y.clamp(5f32.to_radians(), 120f32.to_radians()),
            aspect.max(0.01),
            self.near.max(0.001),
            self.far.max(self.near + 0.01),
        )
    }

    pub fn view_projection(&self, viewport: Viewport) -> Mat4 {
        self.projection(viewport.aspect()) * self.view()
    }

    pub fn screen_ray(&self, screen: Vec2, viewport: Viewport) -> Option<Ray> {
        screen_ray(
            screen,
            viewport.size(),
            self.view_projection(viewport).inverse(),
            [-1.0, 1.0],
        )
    }

    pub fn project(&self, point: Vec3, viewport: Viewport) -> Option<Vec2> {
        project_point(point, self.view_projection(viewport), viewport.size())
    }

    /// Turntable orbit. `delta` is a drag in radians; the scene follows the
    /// pointer (dragging right turns the camera left around the target).
    pub fn orbit(&mut self, delta: Vec2) {
        self.yaw = wrap_angle(self.yaw - delta.x);
        self.pitch = (self.pitch + delta.y).clamp(-MAX_PITCH, MAX_PITCH);
    }

    /// Grab-style pan. The point under the pointer stays approximately under
    /// the pointer; the target therefore moves opposite to a horizontal drag
    /// and up for a downward drag.
    pub fn pan(&mut self, delta_px: Vec2, viewport: Viewport) {
        let (right, up, _) = self.rolled_basis();
        let wpp = 2.0 * self.distance * (self.fov_y * 0.5).tan() / viewport.height.max(1.0);
        self.target += (-right * delta_px.x + up * delta_px.y) * wpp;
        self.target = self
            .target
            .clamp(self.target_bounds.min, self.target_bounds.max);
    }

    /// Multiplicative dolly. `factor > 1` zooms in (camera gets closer).
    pub fn dolly(&mut self, factor: f32) {
        if factor.is_finite() && factor > 0.0 {
            self.distance = (self.distance / factor).clamp(self.min_distance, self.max_distance);
        }
    }

    /// Moves the camera toward a point in world space (fly-to helper).
    pub fn set_target(&mut self, target: Vec3) {
        self.target = target.clamp(self.target_bounds.min, self.target_bounds.max);
    }

    pub fn roll_by(&mut self, radians: f32) {
        self.roll = (self.roll + radians).clamp(-MAX_ROLL, MAX_ROLL);
    }

    pub fn reset(&mut self) {
        let fov = self.fov_y;
        let bounds = self.target_bounds;
        let near = self.near;
        let far = self.far;
        let min = self.min_distance;
        let max = self.max_distance;
        *self = Camera {
            fov_y: fov,
            target_bounds: bounds,
            near,
            far,
            min_distance: min,
            max_distance: max,
            ..Camera::default()
        };
    }

    /// Pose that frames the AABB with `margin` (1.0 = exact fit). Uses the
    /// smaller of vertical/horizontal FOV so both axes fit.
    pub fn framing_pose(&self, aabb: Aabb, viewport: Viewport, margin: f32) -> CameraPose {
        let centre = aabb.center();
        let radius = aabb.radius().max(0.2);
        let half_fov_v = (self.fov_y * 0.5).clamp(0.01, 1.5);
        let half_fov_h = ((half_fov_v.tan() * viewport.aspect()).atan()).clamp(0.01, 1.5);
        let half = half_fov_v.min(half_fov_h);
        let distance = (radius / half.sin()) * margin.max(1.0);
        CameraPose {
            target: centre,
            yaw: self.yaw,
            pitch: 0.32,
            distance: distance.clamp(self.min_distance, self.max_distance),
            roll: 0.0,
        }
    }

    /// Closest sensible pose for a single window: keep it centred and put its
    /// bounding sphere at ~65% of the smaller FOV.
    pub fn focus_pose(&self, aabb: Aabb, viewport: Viewport) -> CameraPose {
        let mut pose = self.framing_pose(aabb, viewport, 1.45);
        pose.pitch = 0.18;
        pose
    }

    /// Constrain after external mutation. Always safe to call.
    pub fn constrain(&mut self) {
        self.target = self
            .target
            .clamp(self.target_bounds.min, self.target_bounds.max);
        self.pitch = self.pitch.clamp(-MAX_PITCH, MAX_PITCH);
        self.roll = self.roll.clamp(-MAX_ROLL, MAX_ROLL);
        self.distance = self.distance.clamp(self.min_distance, self.max_distance);
        self.yaw = wrap_angle(self.yaw);
        if !self.target.is_finite() {
            self.target = Vec3::ZERO;
        }
        if !self.distance.is_finite() {
            self.distance = 3.4;
        }
    }
}

fn wrap_angle(a: f32) -> f32 {
    let two_pi = std::f32::consts::TAU;
    let mut x = (a + std::f32::consts::PI) % two_pi;
    if x < 0.0 {
        x += two_pi;
    }
    x - std::f32::consts::PI
}

#[derive(Clone, Copy, Debug)]
struct FlyTo {
    from: CameraPose,
    to: CameraPose,
    elapsed: f32,
    duration: f32,
    easing: Easing,
}

/// Camera with inertial navigation and cancellable fly-to animation.
#[derive(Clone, Debug)]
pub struct CameraController {
    pub camera: Camera,
    pub inertia: bool,
    pub damping: f32,
    velocity_yaw: f32,
    velocity_pitch: f32,
    velocity_roll: f32,
    velocity_pan: Vec2,
    velocity_dolly: f32,
    fly: Option<FlyTo>,
}

impl Default for CameraController {
    fn default() -> Self {
        Self {
            camera: Camera::default(),
            inertia: true,
            damping: 9.0,
            velocity_yaw: 0.0,
            velocity_pitch: 0.0,
            velocity_roll: 0.0,
            velocity_pan: Vec2::ZERO,
            velocity_dolly: 0.0,
            fly: None,
        }
    }
}

impl CameraController {
    pub fn new(camera: Camera) -> Self {
        Self {
            camera,
            ..Self::default()
        }
    }

    pub fn is_animating(&self) -> bool {
        self.fly.is_some()
    }

    /// Stops inertia and any active fly-to. Called on explicit user input.
    pub fn interrupt(&mut self) {
        self.fly = None;
        self.velocity_yaw = 0.0;
        self.velocity_pitch = 0.0;
        self.velocity_roll = 0.0;
        self.velocity_pan = Vec2::ZERO;
        self.velocity_dolly = 0.0;
    }

    pub fn orbit_input(&mut self, delta: Vec2) {
        self.interrupt();
        self.camera.orbit(delta);
        // Convert the last frame's delta into a conservative angular velocity.
        self.velocity_yaw = (-delta.x) * 18.0;
        self.velocity_pitch = delta.y * 18.0;
    }

    pub fn pan_input(&mut self, delta: Vec2, viewport: Viewport) {
        self.interrupt();
        self.camera.pan(delta, viewport);
        let wpp =
            2.0 * self.camera.distance * (self.camera.fov_y * 0.5).tan() / viewport.height.max(1.0);
        self.velocity_pan = Vec2::new(-delta.x, delta.y) * wpp * 18.0;
    }

    pub fn dolly_input(&mut self, factor: f32) {
        self.interrupt();
        self.camera.dolly(factor);
        self.velocity_dolly = if factor > 0.0 {
            -(factor.ln()) * 12.0
        } else {
            0.0
        };
    }

    pub fn roll_input(&mut self, radians: f32) {
        self.interrupt();
        self.camera.roll_by(radians);
        self.velocity_roll = radians * 14.0;
    }

    pub fn update(&mut self, dt: f32) {
        let dt = dt.clamp(0.0, 0.1);
        if let Some(fly) = &mut self.fly {
            fly.elapsed = (fly.elapsed + dt).min(fly.duration.max(1e-4));
            let t = Easing::apply_duration(fly.easing, fly.elapsed, fly.duration);
            let mut pose = CameraPose::lerp(&fly.from, &fly.to, t);
            pose.normalize_angles();
            self.camera.set_pose(pose);
            if fly.elapsed >= fly.duration {
                let to = fly.to;
                self.camera.set_pose(to);
                self.fly = None;
            }
            return;
        }
        if !self.inertia {
            self.velocity_yaw = 0.0;
            self.velocity_pitch = 0.0;
            self.velocity_roll = 0.0;
            self.velocity_pan = Vec2::ZERO;
            self.velocity_dolly = 0.0;
            return;
        }
        if dt <= 0.0 {
            return;
        }
        self.camera.yaw = wrap_angle(self.camera.yaw + self.velocity_yaw * dt);
        self.camera.pitch =
            (self.camera.pitch + self.velocity_pitch * dt).clamp(-MAX_PITCH, MAX_PITCH);
        self.camera.roll = (self.camera.roll + self.velocity_roll * dt).clamp(-MAX_ROLL, MAX_ROLL);
        let (right, up, _) = self.camera.rolled_basis();
        self.camera.target += (right * self.velocity_pan.x + up * self.velocity_pan.y) * dt;
        if self.velocity_dolly.abs() > 1e-5 {
            self.camera.distance = (self.camera.distance * (self.velocity_dolly * dt).exp())
                .clamp(self.camera.min_distance, self.camera.max_distance);
        }
        let decay = (-self.damping.max(0.0) * dt).exp();
        self.velocity_yaw *= decay;
        self.velocity_pitch *= decay;
        self.velocity_roll *= decay;
        self.velocity_pan *= decay;
        self.velocity_dolly *= decay;
        if self.velocity_yaw.abs() < 1e-3
            && self.velocity_pitch.abs() < 1e-3
            && self.velocity_roll.abs() < 1e-3
            && self.velocity_pan.length() < 1e-3
            && self.velocity_dolly.abs() < 1e-3
        {
            self.velocity_yaw = 0.0;
            self.velocity_pitch = 0.0;
            self.velocity_roll = 0.0;
            self.velocity_pan = Vec2::ZERO;
            self.velocity_dolly = 0.0;
        }
        self.camera.constrain();
    }

    /// Starts a fly-to. The previous animation is replaced; input cancels it.
    pub fn fly_to(&mut self, to: CameraPose, duration_secs: f32, easing: Easing) {
        let from = self.camera.pose();
        let mut to = to;
        to.normalize_angles();
        self.velocity_yaw = 0.0;
        self.velocity_pitch = 0.0;
        self.velocity_roll = 0.0;
        self.velocity_pan = Vec2::ZERO;
        self.velocity_dolly = 0.0;
        self.fly = Some(FlyTo {
            from,
            to,
            elapsed: 0.0,
            duration: duration_secs.max(0.01),
            easing,
        });
    }

    pub fn overview(&mut self, aabb: Aabb, viewport: Viewport, duration: f32) {
        let pose = self.camera.framing_pose(aabb, viewport, 1.25);
        self.fly_to(pose, duration, Easing::EaseInOutCubic);
    }

    pub fn focus_on(&mut self, aabb: Aabb, viewport: Viewport, duration: f32) {
        let pose = self.camera.focus_pose(aabb, viewport);
        self.fly_to(pose, duration, Easing::EaseOutExpo);
    }

    pub fn reset(&mut self, duration: f32) {
        let pose = Camera::default().pose();
        self.fly_to(pose, duration, Easing::EaseInOutCubic);
    }

    pub fn snap_pose(&mut self, pose: CameraPose) {
        self.interrupt();
        self.camera.set_pose(pose);
    }
}

impl Easing {
    fn apply_duration(self, elapsed: f32, duration: f32) -> f32 {
        if duration <= 1e-6 {
            1.0
        } else {
            self.apply(elapsed / duration)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn viewport() -> Viewport {
        Viewport::new(1600.0, 900.0, 1.0)
    }

    #[test]
    fn orbit_clamps_pitch_and_distance() {
        let mut c = Camera::default();
        c.orbit(Vec2::new(0.0, 100.0));
        assert!(c.pitch <= MAX_PITCH);
        c.dolly(1e9);
        assert!(c.distance >= c.min_distance - 1e-6);
        c.dolly(1e-9);
        assert!(c.distance <= c.max_distance + 1e-6);
    }

    #[test]
    fn center_ray_hits_target() {
        let c = Camera::default();
        let ray = c.screen_ray(viewport().size() * 0.5, viewport()).unwrap();
        let hit = ray.point_at_plane(c.target, Vec3::Z).unwrap();
        assert!((hit - c.target).length() < 0.02, "{hit:?}");
    }

    #[test]
    fn framing_pose_keeps_corners_visible() {
        let c = Camera::default();
        let aabb = Aabb::new(Vec3::new(-2.0, -1.0, -1.0), Vec3::new(2.0, 1.0, 1.0));
        let pose = c.framing_pose(aabb, viewport(), 1.3);
        let mut framed = c;
        framed.set_pose(pose);
        let vp = framed.view_projection(viewport());
        for corner in aabb.corners() {
            let clip = vp * corner.extend(1.0);
            let ndc = clip.truncate() / clip.w;
            assert!(ndc.x.abs() <= 1.0 && ndc.y.abs() <= 1.0, "{ndc:?}");
        }
    }

    #[test]
    fn fly_to_reaches_target_and_shortest_yaw() {
        let mut ctl = CameraController::default();
        let mut to = ctl.camera.pose();
        to.yaw = ctl.camera.yaw + std::f32::consts::PI * 2.0 - 0.2;
        to.target = Vec3::new(3.0, 0.0, -2.0);
        ctl.fly_to(to, 0.5, Easing::Linear);
        for _ in 0..40 {
            ctl.update(1.0 / 60.0);
        }
        assert!(!ctl.is_animating());
        assert!((ctl.camera.target - to.target).length() < 1e-4);
        assert!((wrap_angle(ctl.camera.yaw - to.yaw)).abs() < 1e-3);
    }

    #[test]
    fn inertia_decays_to_rest() {
        let mut ctl = CameraController::default();
        ctl.orbit_input(Vec2::new(0.1, 0.0));
        let start = ctl.camera.yaw;
        for _ in 0..600 {
            ctl.update(1.0 / 120.0);
        }
        assert!((ctl.camera.yaw - start).abs() > 0.2);
        let settled = ctl.camera.yaw;
        for _ in 0..120 {
            ctl.update(1.0 / 120.0);
        }
        assert!((ctl.camera.yaw - settled).abs() < 1e-3);
    }

    proptest::proptest! {
        #[test]
        fn random_orbit_stays_valid(yaw in -10f32..10.0, pitch in -10f32..10.0, dolly in -5f32..5.0) {
            let mut c = Camera::default();
            c.orbit(Vec2::new(yaw, pitch));
            c.dolly(dolly.exp());
            let pos = c.position();
            proptest::prop_assert!(pos.is_finite());
            proptest::prop_assert!(c.pitch.abs() <= MAX_PITCH + 1e-5);
            proptest::prop_assert!(c.distance >= c.min_distance - 1e-5);
            let (r, u, f) = c.rolled_basis();
            proptest::prop_assert!((r.length() - 1.0).abs() < 1e-4);
            proptest::prop_assert!((u.length() - 1.0).abs() < 1e-4);
            proptest::prop_assert!(r.dot(f).abs() < 1e-4);
        }

        #[test]
        fn screen_rays_reach_target(dx in -0.25f32..0.25, dy in -0.25f32..0.25) {
            let c = Camera::default();
            let vp = Viewport::new(1920.0, 1080.0, 1.0);
            let screen = Vec2::new((dx + 0.5) * vp.width, (dy + 0.5) * vp.height);
            let ray = c.screen_ray(screen, vp).unwrap();
            let hit = ray.point_at_plane(c.target, Vec3::Z).unwrap();
            proptest::prop_assert!((hit - c.target).length() < 2.5);
        }
    }
}
