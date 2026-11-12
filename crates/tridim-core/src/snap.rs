//! Snapping and alignment guides for direct window manipulation.
//!
//! The snap solver is intentionally small and deterministic: alignment to
//! other windows wins over the grid, axes are independent, and guides are
//! emitted only for the axis that actually snapped. Physics-style collision is
//! not used; Tridim windows are freely placed planes, not rigid bodies.

use glam::Vec3;
use serde::{Deserialize, Serialize};

use crate::math::Aabb;
use crate::scene::NodeId;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Axis {
    X,
    Y,
    Z,
}

impl Axis {
    pub fn index(self) -> usize {
        match self {
            Axis::X => 0,
            Axis::Y => 1,
            Axis::Z => 2,
        }
    }

    pub fn vector(self) -> Vec3 {
        match self {
            Axis::X => Vec3::X,
            Axis::Y => Vec3::Y,
            Axis::Z => Vec3::Z,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
pub struct SnapOptions {
    pub grid: f32,
    pub threshold: f32,
    pub snap_x: bool,
    pub snap_y: bool,
    pub snap_z: bool,
    pub window_to_window: bool,
    pub grid_enabled: bool,
}

impl Default for SnapOptions {
    fn default() -> Self {
        Self {
            grid: 0.1,
            threshold: 0.055,
            snap_x: true,
            snap_y: true,
            snap_z: false,
            window_to_window: true,
            grid_enabled: true,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct AlignmentGuide {
    pub axis: Axis,
    pub world_coordinate: f32,
    /// `None` means the guide came from the grid/screen centre, not a window.
    pub other: Option<NodeId>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct SnapResult {
    pub translation: Vec3,
    pub snapped: [bool; 3],
    pub guides: Vec<AlignmentGuide>,
}

/// Snaps a proposed window centre. `half_extents` describes the window's
/// world-space extent on each axis; other boxes are used for edge/centre
/// alignment. Position is the pivot (centre for the default anchor).
pub fn snap_translation(
    proposed: Vec3,
    half_extents: Vec3,
    others: &[(NodeId, Aabb)],
    opts: &SnapOptions,
) -> SnapResult {
    let enabled = [opts.snap_x, opts.snap_y, opts.snap_z];
    let mut out = proposed;
    let mut snapped = [false; 3];
    let mut guides = Vec::new();
    for axis in [Axis::X, Axis::Y, Axis::Z] {
        let i = axis.index();
        if !enabled[i] {
            continue;
        }
        let coord = proposed[i];
        let half = half_extents[i].abs();
        let mut best: Option<(f32, f32, Option<NodeId>)> = None; // (delta, target, other)
        if opts.window_to_window {
            for (id, other) in others {
                let oc = other.center()[i];
                let candidates = [
                    oc,                  // centre to centre
                    other.min[i] + half, // my min to their min
                    other.max[i] - half, // my max to their max
                    other.min[i] - half, // my max to their min (adjacency)
                    other.max[i] + half, // my min to their max
                ];
                for target in candidates {
                    let delta = target - coord;
                    if delta.abs() <= opts.threshold
                        && best.map(|b| delta.abs() < b.0.abs()).unwrap_or(true)
                    {
                        best = Some((delta, target, Some(*id)));
                    }
                }
            }
        }
        if best.is_none() && opts.grid_enabled && opts.grid > 1.0e-5 {
            let target = (coord / opts.grid).round() * opts.grid;
            let delta = target - coord;
            if delta.abs() <= opts.threshold * 0.5 {
                best = Some((delta, target, None));
            }
        }
        if let Some((delta, target, other)) = best {
            out[i] += delta;
            snapped[i] = true;
            guides.push(AlignmentGuide {
                axis,
                world_coordinate: target,
                other,
            });
        }
    }
    SnapResult {
        translation: out,
        snapped,
        guides,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn snaps_to_other_window_edge() {
        let other = Aabb::new(Vec3::new(0.5, -0.5, 0.0), Vec3::new(1.5, 0.5, 0.0));
        let proposed = Vec3::new(0.06, 0.0, 0.0);
        let r = snap_translation(
            proposed,
            Vec3::new(0.5, 0.5, 0.0),
            &[(NodeId(7), other)],
            &SnapOptions {
                threshold: 0.1,
                grid_enabled: false,
                ..Default::default()
            },
        );
        // Adjacent placement: proposed right edge (0.56) snaps to the other
        // window's left edge (0.5), so its centre becomes 0.0.
        assert!(r.snapped[0], "{r:?}");
        assert!((r.translation.x - 0.0).abs() < 1e-4, "{r:?}");
        let guide = r.guides.iter().find(|g| g.axis == Axis::X).unwrap();
        assert_eq!(guide.other, Some(NodeId(7)));
    }

    #[test]
    fn grid_snap_is_weaker_than_window_alignment() {
        let r = snap_translation(
            Vec3::new(0.02, 0.0, 0.0),
            Vec3::splat(0.1),
            &[],
            &SnapOptions::default(),
        );
        assert!(r.snapped[0]);
        assert!((r.translation.x - 0.0).abs() < 1e-5);
        assert!(r.guides[0].other.is_none());
    }

    #[test]
    fn disabled_axis_is_untouched() {
        let r = snap_translation(
            Vec3::new(0.03, 0.03, 0.03),
            Vec3::splat(0.1),
            &[],
            &SnapOptions {
                snap_z: false,
                ..Default::default()
            },
        );
        assert_eq!(r.translation.z, 0.03);
        assert!(!r.snapped[2]);
    }
}
