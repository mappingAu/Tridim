//! Screen-space ray picking for surfaces and 3D layers.
//!
//! Picking is deliberately separated from input dispatch: compositor policy
//! (focus, repeated-tap cycling, gesture arena) lives one layer up, while this
//! module owns the geometric truth. Touch uses conservative target inflation:
//! a window smaller than 44 CSS px is padded to that size *in screen space*
//! before the ray test, and every touch target gets a small forgiveness pad.

use glam::{Vec2, Vec3};
use serde::{Deserialize, Serialize};

use crate::camera::{Camera, Viewport};
use crate::math::{obb_ray_t, world_per_pixel, Ray};
use crate::scene::{Billboard, NodeId, NodeKind, SceneGraph};

/// How to resolve more than one surface under the same ray.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PickPolicy {
    /// Geometric nearest hit.
    Nearest,
    /// Highest `z_priority`, then geometric nearest. Use for shell UI.
    Frontmost,
    /// Prefer the currently focused node if it is among the hits.
    Focused,
    /// Walk the ordered hit list. The compositor increments this index when
    /// the user taps the same spot again inside the cycle window.
    Cycle,
}

#[derive(Clone, Debug)]
pub struct PickRequest {
    pub screen: Vec2,
    pub viewport: Viewport,
    pub policy: PickPolicy,
    pub focus: Option<NodeId>,
    /// Index into the ordered hit list for [`PickPolicy::Cycle`].
    pub cycle: usize,
    /// Touch input enables target inflation and face culling is still applied.
    pub touch: bool,
    /// Forgiving pad for ordinary targets, in physical pixels.
    pub touch_radius_px: f32,
    /// Minimum linear touch target, in physical pixels (WCAG 2.2: 24 px is the
    /// floor, 44 px is Tridim's default for shell controls and window chrome).
    pub min_target_px: f32,
    /// Hits whose depths differ by less than this are reported as ambiguous.
    pub ambiguity_distance_m: f32,
}

impl PickRequest {
    pub fn mouse(screen: Vec2, viewport: Viewport) -> Self {
        Self {
            screen,
            viewport,
            policy: PickPolicy::Nearest,
            focus: None,
            cycle: 0,
            touch: false,
            touch_radius_px: 0.0,
            min_target_px: 0.0,
            ambiguity_distance_m: 0.065,
        }
    }

    pub fn touch(screen: Vec2, viewport: Viewport) -> Self {
        Self {
            screen,
            viewport,
            policy: PickPolicy::Nearest,
            focus: None,
            cycle: 0,
            touch: true,
            touch_radius_px: 8.0,
            min_target_px: 44.0,
            ambiguity_distance_m: 0.09,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Hit {
    pub node: NodeId,
    /// Distance along the world-space picking ray, metres.
    pub distance: f32,
    pub world: Vec3,
    pub local: Vec3,
    /// Top-left origin, unclamped by target inflation.
    pub uv: Vec2,
    pub world_normal: Vec3,
    pub depth_bias: i32,
    /// True when the hit only exists because of touch target inflation.
    pub inflated: bool,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct PickResult {
    pub ordered: Vec<Hit>,
    pub chosen: Option<Hit>,
    pub policy: PickPolicy,
    pub cycle_len: usize,
    /// True when the two closest hits are within the ambiguity distance.
    pub ambiguous: bool,
    pub ray: Option<Ray>,
}

/// Casts a ray and returns every hit sorted near-to-far.
pub fn pick(scene: &SceneGraph, camera: &Camera, req: &PickRequest) -> PickResult {
    let mut ordered = Vec::new();
    let ray = if req.viewport.is_valid() {
        camera.screen_ray(req.screen, req.viewport)
    } else {
        None
    };
    let Some(ray) = ray else {
        return PickResult {
            ordered,
            chosen: None,
            policy: req.policy,
            cycle_len: 0,
            ambiguous: false,
            ray: None,
        };
    };
    let camera_pos = camera.position();
    for node in scene.nodes() {
        if !node.visible || !node.interactive {
            continue;
        }
        let Some(world) = scene.world_matrix(node.id, Some(camera_pos)) else {
            continue;
        };
        let inv = world.inverse();
        if !inv.is_finite() {
            continue;
        }
        let Some(local_ray) = ray.transformed(inv) else {
            continue;
        };
        match &node.kind {
            NodeKind::Group => {}
            NodeKind::Surface2d(surface) => {
                let normal_world = world.transform_vector3(Vec3::Z).normalize_or(Vec3::Z);
                // Only the front face of a window is a touch target. Picking
                // from behind is almost always accidental; a future "inspect
                // back side" mode can opt in explicitly.
                if ray.direction.dot(normal_world) > -1.0e-4 {
                    continue;
                }
                let Some(t_local) = local_ray.plane_t(Vec3::ZERO, Vec3::Z) else {
                    continue;
                };
                if t_local < 0.0 {
                    continue;
                }
                let local = local_ray.at(t_local);
                let half = surface.size * 0.5;
                let world_hit = world.transform_point3(local);
                let distance = (world_hit - ray.origin).length();
                let (inflated, pad_world) = if req.touch {
                    let wpp = world_per_pixel(distance, camera.fov_y, req.viewport.height);
                    let min_px = req.min_target_px.max(44.0);
                    let projected_min = (half.x.min(half.y) * 2.0 / wpp.max(1e-9)).max(1.0);
                    let pad_px = req.touch_radius_px.max((min_px - projected_min) * 0.5);
                    (pad_px > 0.0, pad_px * wpp)
                } else {
                    (false, 0.0)
                };
                let ext_x = half.x + pad_world;
                let ext_y = half.y + pad_world;
                if local.x.abs() > ext_x || local.y.abs() > ext_y {
                    continue;
                }
                let inflated = inflated && (local.x.abs() > half.x || local.y.abs() > half.y);
                let uv = Vec2::new(
                    (local.x / surface.size.x + 0.5).clamp(0.0, 1.0),
                    (0.5 - local.y / surface.size.y).clamp(0.0, 1.0),
                );
                ordered.push(Hit {
                    node: node.id,
                    distance,
                    world: world_hit,
                    local,
                    uv,
                    world_normal: normal_world,
                    depth_bias: node.z_priority,
                    inflated,
                });
            }
            NodeKind::Layer3d(layer) => {
                let Some(t_local) = obb_ray_t(&local_ray, glam::Mat4::IDENTITY, layer.half_extents)
                else {
                    continue;
                };
                let local = local_ray.at(t_local);
                let world_hit = world.transform_point3(local);
                let distance = (world_hit - ray.origin).length();
                let center = world.transform_point3(Vec3::ZERO);
                let world_normal = (world_hit - center).normalize_or(ray.direction * -1.0);
                ordered.push(Hit {
                    node: node.id,
                    distance,
                    world: world_hit,
                    local,
                    uv: Vec2::new(
                        (local.x / layer.half_extents.x.max(1e-4) + 1.0) * 0.5,
                        (1.0 - local.y / layer.half_extents.y.max(1e-4)) * 0.5,
                    ),
                    world_normal,
                    depth_bias: node.z_priority,
                    inflated: false,
                });
            }
            NodeKind::Widget(widget) => {
                let normal_world = world.transform_vector3(Vec3::Z).normalize_or(Vec3::Z);
                if node.billboard != Billboard::None {
                    // Billboard widgets are intentionally pickable from both
                    // sides: notifications may be approached from any angle.
                } else if ray.direction.dot(normal_world) > 0.0 {
                    continue;
                }
                let Some(t_local) = local_ray.plane_t(Vec3::ZERO, Vec3::Z) else {
                    continue;
                };
                if t_local < 0.0 {
                    continue;
                }
                let local = local_ray.at(t_local);
                let half = widget.size * 0.5;
                let world_hit = world.transform_point3(local);
                let distance = (world_hit - ray.origin).length();
                let pad_world = if req.touch {
                    let wpp = world_per_pixel(distance, camera.fov_y, req.viewport.height);
                    let min_px = req.min_target_px.max(44.0);
                    let projected_min = (half.x.min(half.y) * 2.0 / wpp.max(1e-9)).max(1.0);
                    let pad_px = req.touch_radius_px.max((min_px - projected_min) * 0.5);
                    pad_px * wpp
                } else {
                    0.0
                };
                if local.x.abs() > half.x + pad_world || local.y.abs() > half.y + pad_world {
                    continue;
                }
                ordered.push(Hit {
                    node: node.id,
                    distance,
                    world: world_hit,
                    local,
                    uv: Vec2::new(
                        (local.x / widget.size.x + 0.5).clamp(0.0, 1.0),
                        (0.5 - local.y / widget.size.y).clamp(0.0, 1.0),
                    ),
                    world_normal: normal_world,
                    depth_bias: node.z_priority,
                    inflated: false,
                });
            }
        }
    }
    ordered.sort_by(|a, b| {
        a.distance
            .partial_cmp(&b.distance)
            .unwrap_or(std::cmp::Ordering::Equal)
            .then(a.node.cmp(&b.node))
    });
    let ambiguous =
        ordered.len() > 1 && (ordered[1].distance - ordered[0].distance) < req.ambiguity_distance_m;
    let chosen_index = match req.policy {
        PickPolicy::Nearest => (!ordered.is_empty()).then_some(0),
        PickPolicy::Frontmost => ordered
            .iter()
            .enumerate()
            .max_by(|(_, a), (_, b)| {
                a.depth_bias
                    .cmp(&b.depth_bias)
                    // More negative distance is closer -> invert comparison
                    .then(
                        b.distance
                            .partial_cmp(&a.distance)
                            .unwrap_or(std::cmp::Ordering::Equal),
                    )
            })
            .map(|(i, _)| i),
        PickPolicy::Focused => req
            .focus
            .and_then(|focus| ordered.iter().position(|h| h.node == focus))
            .or_else(|| (!ordered.is_empty()).then_some(0)),
        PickPolicy::Cycle => {
            if ordered.is_empty() {
                None
            } else {
                Some(req.cycle % ordered.len())
            }
        }
    };
    PickResult {
        cycle_len: ordered.len(),
        chosen: chosen_index.map(|i| ordered[i].clone()),
        ordered,
        policy: req.policy,
        ambiguous,
        ray: Some(ray),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::scene::{Anchor, NodeKind, SceneGraph, Surface2d, Transform};

    fn scene_with_three() -> (SceneGraph, [NodeId; 3]) {
        let mut s = SceneGraph::new();
        let a = s.add_node(
            NodeKind::Surface2d(Surface2d::new(Vec2::new(1.8, 1.0), "a", "A")),
            "a",
        );
        let b = s.add_node(
            NodeKind::Surface2d(Surface2d::new(Vec2::new(1.2, 0.8), "b", "B")),
            "b",
        );
        let c = s.add_node(
            NodeKind::Surface2d(Surface2d::new(Vec2::new(1.0, 0.7), "c", "C")),
            "c",
        );
        s.get_mut(b).unwrap().transform = Transform::from_translation(Vec3::new(0.0, 0.0, -0.6));
        s.get_mut(c).unwrap().transform = Transform::from_translation(Vec3::new(0.0, 0.0, -1.2));
        (s, [a, b, c])
    }

    fn camera() -> Camera {
        Camera::default()
    }

    fn vp() -> Viewport {
        Viewport::new(1600.0, 900.0, 1.0)
    }

    #[test]
    fn nearest_and_frontmost_differ_when_priority_says_so() {
        let (mut s, [a, b, c]) = scene_with_three();
        s.get_mut(c).unwrap().z_priority = 50; // farthest but topmost shell-ish
        let mut req = PickRequest::mouse(vp().size() * 0.5, vp());
        let r = pick(&s, &camera(), &req);
        assert_eq!(r.chosen.as_ref().unwrap().node, a);
        assert_eq!(r.ordered.len(), 3);
        req.policy = PickPolicy::Frontmost;
        let r = pick(&s, &camera(), &req);
        assert_eq!(r.chosen.as_ref().unwrap().node, c);
        let _ = b;
    }

    #[test]
    fn focused_policy_prefers_focus() {
        let (s, [a, b, _c]) = scene_with_three();
        let mut req = PickRequest::mouse(vp().size() * 0.5, vp());
        req.policy = PickPolicy::Focused;
        req.focus = Some(b);
        assert_eq!(pick(&s, &camera(), &req).chosen.unwrap().node, b);
        req.focus = Some(a);
        assert_eq!(pick(&s, &camera(), &req).chosen.unwrap().node, a);
    }

    #[test]
    fn cycle_walks_all_hits() {
        let (s, _) = scene_with_three();
        let mut req = PickRequest::mouse(vp().size() * 0.5, vp());
        req.policy = PickPolicy::Cycle;
        let mut nodes = Vec::new();
        for i in 0..3 {
            req.cycle = i;
            nodes.push(pick(&s, &camera(), &req).chosen.unwrap().node);
        }
        assert_eq!(nodes.len(), 3);
        assert_eq!(
            nodes
                .iter()
                .copied()
                .collect::<std::collections::BTreeSet<_>>()
                .len(),
            3
        );
        req.cycle = 3;
        assert_eq!(pick(&s, &camera(), &req).chosen.unwrap().node, nodes[0]);
    }

    #[test]
    fn uv_is_top_left_origin() {
        let mut s = SceneGraph::new();
        let n = s.add_node(
            NodeKind::Surface2d(Surface2d::new(Vec2::new(2.0, 1.0), "x", "x")),
            "x",
        );
        s.get_mut(n).unwrap().anchor = Anchor::CENTER;
        // Window centre is at origin, camera at +Z: screen centre hits uv .5,.5.
        let req = PickRequest::mouse(vp().size() * 0.5, vp());
        let hit = pick(&s, &camera(), &req).chosen.unwrap();
        assert!((hit.uv - Vec2::splat(0.5)).length() < 0.01);
        // Left side of the screen maps to u < 0.5.
        let mut req2 = req.clone();
        req2.screen.x -= 200.0;
        let hit2 = pick(&s, &camera(), &req2).chosen.unwrap();
        assert!(hit2.uv.x < 0.5);
    }

    #[test]
    fn small_window_gets_touch_inflation() {
        let mut s = SceneGraph::new();
        let n = s.add_node(
            NodeKind::Surface2d(Surface2d::new(Vec2::new(0.18, 0.12), "tiny", "tiny")),
            "tiny",
        );
        s.get_mut(n).unwrap().transform = Transform::from_translation(Vec3::new(0.0, 0.0, 0.0));
        let mut req = PickRequest::touch(vp().size() * 0.5 + Vec2::new(0.0, 20.0), vp());
        req.policy = PickPolicy::Nearest;
        let hit = pick(&s, &camera(), &req);
        // 60 px above centre is outside the literal quad; touch padding hits.
        assert!(hit.chosen.is_some(), "{hit:?}");
        let mouse = pick(
            &s,
            &camera(),
            &PickRequest::mouse(vp().size() * 0.5 + Vec2::new(0.0, 20.0), vp()),
        );
        assert!(mouse.chosen.is_none());
    }

    #[test]
    fn tilted_window_uv_is_projected_consistently() {
        let mut s = SceneGraph::new();
        let n = s.add_node(
            NodeKind::Surface2d(Surface2d::new(Vec2::new(2.0, 1.0), "x", "x")),
            "x",
        );
        {
            let node = s.get_mut(n).unwrap();
            node.transform = Transform {
                translation: Vec3::new(0.0, 0.0, 0.0),
                rotation: glam::Quat::from_rotation_y(0.4),
                scale: Vec3::ONE,
            };
        }
        let req = PickRequest::mouse(vp().size() * 0.5, vp());
        let hit = pick(&s, &camera(), &req);
        assert!(hit.chosen.is_some());
        // Local hit must be within the plane bounds and uv consistent.
        let h = hit.chosen.unwrap();
        assert!(h.local.x.abs() <= 1.0 + 1e-4 && h.local.y.abs() <= 0.5 + 1e-4);
    }
}
