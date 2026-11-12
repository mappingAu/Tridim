//! Built-in spatial layouts. Layouts are pure: they consume immutable window
//! descriptors and return placements. The compositor applies the result
//! transactionally, which makes hot-reload, undo and headless tests simple.

use glam::{Quat, Vec3};
use serde::{Deserialize, Serialize};

use crate::scene::{Anchor, NodeId, Transform};

/// One window as seen by a layout algorithm.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct LayoutItem {
    pub id: NodeId,
    /// width / height of the current window content.
    pub aspect: f32,
    /// World height to target; the compositor maps this to the plane size.
    pub height: f32,
}

impl LayoutItem {
    pub fn new(id: NodeId, aspect: f32) -> Self {
        Self {
            id,
            aspect: aspect.clamp(0.2, 8.0),
            height: 1.0,
        }
    }

    pub fn width(&self) -> f32 {
        self.height * self.aspect
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Placement {
    pub id: NodeId,
    pub transform: Transform,
    pub anchor: Anchor,
}

impl Placement {
    fn at(id: NodeId, position: Vec3, yaw: f32, pitch: f32, scale: Vec3) -> Self {
        Self {
            id,
            transform: Transform {
                translation: position,
                rotation: Quat::from_rotation_y(yaw) * Quat::from_rotation_x(pitch),
                scale,
            },
            anchor: Anchor::CENTER,
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Facing {
    /// Windows face the centre of the arc (the viewer inside the ring).
    #[default]
    Inward,
    /// Windows face away from the centre.
    Outward,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct GridLayout {
    pub columns: usize,
    pub spacing: f32,
    pub height: f32,
    pub origin: Vec3,
}

impl Default for GridLayout {
    fn default() -> Self {
        Self {
            columns: 4,
            spacing: 0.28,
            height: 1.0,
            origin: Vec3::ZERO,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct ArcWallLayout {
    pub centre: Vec3,
    pub radius: f32,
    pub start_deg: f32,
    pub end_deg: f32,
    pub elevation: f32,
    pub height: f32,
    pub gap: f32,
    pub tilt_deg: f32,
    pub facing: Facing,
}

impl Default for ArcWallLayout {
    fn default() -> Self {
        Self {
            centre: Vec3::ZERO,
            radius: 3.0,
            start_deg: -60.0,
            end_deg: 60.0,
            elevation: 1.55,
            height: 1.0,
            gap: 0.12,
            tilt_deg: 0.0,
            facing: Facing::Inward,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct RingLayout {
    pub centre: Vec3,
    pub radius: f32,
    pub elevation: f32,
    pub height: f32,
    pub gap: f32,
    pub phase_deg: f32,
    pub facing: Facing,
}

impl Default for RingLayout {
    fn default() -> Self {
        Self {
            centre: Vec3::ZERO,
            radius: 4.0,
            elevation: 1.55,
            height: 1.0,
            gap: 0.1,
            phase_deg: 0.0,
            facing: Facing::Inward,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct StackLayout {
    pub origin: Vec3,
    pub height: f32,
    pub offset_x: f32,
    pub offset_y: f32,
    pub offset_z: f32,
    pub yaw_deg: f32,
    /// Front-most window. Defaults to the first item.
    pub focused: Option<NodeId>,
}

impl Default for StackLayout {
    fn default() -> Self {
        Self {
            origin: Vec3::new(0.0, 0.0, 1.2),
            height: 1.0,
            offset_x: 0.16,
            offset_y: 0.1,
            offset_z: -0.12,
            yaw_deg: -6.0,
            focused: None,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct FocusContextLayout {
    pub origin: Vec3,
    pub height: f32,
    pub focused: Option<NodeId>,
    /// Horizontal spread between context windows.
    pub spread: f32,
    /// How far context windows recede.
    pub depth: f32,
    pub scale_falloff: f32,
}

impl Default for FocusContextLayout {
    fn default() -> Self {
        Self {
            origin: Vec3::new(0.0, 0.0, 1.0),
            height: 1.0,
            focused: None,
            spread: 1.25,
            depth: 0.75,
            scale_falloff: 0.22,
        }
    }
}

/// Layout description stored in configuration and used by scripting hooks.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum Layout {
    Free,
    Grid(GridLayout),
    ArcWall(ArcWallLayout),
    Ring(RingLayout),
    Stack(StackLayout),
    FocusContext(FocusContextLayout),
}

impl Default for Layout {
    fn default() -> Self {
        Layout::ArcWall(ArcWallLayout::default())
    }
}

impl Layout {
    /// Computes placements in input order. `Free` returns no placements.
    pub fn arrange(&self, items: &[LayoutItem]) -> Vec<Placement> {
        match self {
            Layout::Free => Vec::new(),
            Layout::Grid(g) => arrange_grid(items, g),
            Layout::ArcWall(a) => arrange_arc(items, a),
            Layout::Ring(r) => arrange_ring(items, r),
            Layout::Stack(s) => arrange_stack(items, s),
            Layout::FocusContext(f) => arrange_focus_context(items, f),
        }
    }

    pub fn name(&self) -> &'static str {
        match self {
            Layout::Free => "free",
            Layout::Grid(_) => "grid",
            Layout::ArcWall(_) => "arc-wall",
            Layout::Ring(_) => "ring",
            Layout::Stack(_) => "stack",
            Layout::FocusContext(_) => "focus-context",
        }
    }
}

fn arrange_grid(items: &[LayoutItem], g: &GridLayout) -> Vec<Placement> {
    let cols = g.columns.max(1);
    let mut out = Vec::with_capacity(items.len());
    for row_start in (0..items.len()).step_by(cols) {
        let row = &items[row_start..(row_start + cols).min(items.len())];
        let total: f32 = row.iter().map(|i| i.width()).sum::<f32>()
            + g.spacing * (row.len().saturating_sub(1) as f32);
        let mut x = -total * 0.5;
        let y = -((row_start / cols) as f32) * (g.height + g.spacing);
        for item in row {
            let scale = item.height / g.height.max(0.05);
            let pos = g.origin + Vec3::new(x + item.width() * 0.5, y, 0.0);
            out.push(Placement::at(
                item.id,
                pos,
                0.0,
                0.0,
                Vec3::new(scale, scale, 1.0),
            ));
            x += item.width() + g.spacing;
        }
    }
    out
}

fn arrange_arc(items: &[LayoutItem], a: &ArcWallLayout) -> Vec<Placement> {
    if items.is_empty() {
        return Vec::new();
    }
    let n = items.len();
    let step_rad = (a.end_deg - a.start_deg).to_radians() / (n.saturating_sub(1).max(1) as f32);
    let chord = 2.0 * a.radius.max(0.1) * (step_rad.abs() * 0.5).sin() - a.gap;
    let mut out = Vec::with_capacity(n);
    for (i, item) in items.iter().enumerate() {
        let t = if n == 1 {
            0.5
        } else {
            i as f32 / (n - 1) as f32
        };
        let angle = (a.start_deg + (a.end_deg - a.start_deg) * t).to_radians();
        // Angle 0 is directly in front of a camera looking down -Z, so the
        // wall occupies the far side of the orbit target and its front faces
        // the viewer. A +Z arc would place windows behind the default camera.
        let pos =
            a.centre + Vec3::new(angle.sin() * a.radius, a.elevation, -angle.cos() * a.radius);
        let yaw = match a.facing {
            Facing::Inward => -angle,
            Facing::Outward => std::f32::consts::PI - angle,
        };
        let pitch = -a.tilt_deg.to_radians();
        let fit = if item.width() > 0.05 {
            (chord.max(0.05) / item.width()).clamp(0.15, 1.0)
        } else {
            1.0
        };
        out.push(Placement::at(
            item.id,
            pos,
            yaw,
            pitch,
            Vec3::new(fit, fit, 1.0),
        ));
    }
    out
}

fn arrange_ring(items: &[LayoutItem], r: &RingLayout) -> Vec<Placement> {
    if items.is_empty() {
        return Vec::new();
    }
    let n = items.len();
    let step = std::f32::consts::TAU / n as f32;
    let chord = 2.0 * r.radius.max(0.1) * (step * 0.5).sin() - r.gap;
    let mut out = Vec::with_capacity(n);
    for (i, item) in items.iter().enumerate() {
        let angle = r.phase_deg.to_radians() + step * i as f32;
        let pos =
            r.centre + Vec3::new(angle.sin() * r.radius, r.elevation, -angle.cos() * r.radius);
        let yaw = match r.facing {
            Facing::Inward => -angle,
            Facing::Outward => std::f32::consts::PI - angle,
        };
        let fit = (chord.max(0.05) / item.width().max(0.05)).clamp(0.15, 1.0);
        out.push(Placement::at(
            item.id,
            pos,
            yaw,
            0.0,
            Vec3::new(fit, fit, 1.0),
        ));
    }
    out
}

fn arrange_stack(items: &[LayoutItem], s: &StackLayout) -> Vec<Placement> {
    let focused_index = s
        .focused
        .and_then(|id| items.iter().position(|i| i.id == id))
        .unwrap_or(0);
    let mut order: Vec<usize> = (0..items.len()).collect();
    if focused_index < order.len() {
        order.remove(focused_index);
        order.insert(0, focused_index);
    }
    let mut out = Vec::with_capacity(items.len());
    for (rank, index) in order.into_iter().enumerate() {
        let item = &items[index];
        let rank_f = rank as f32;
        let pos = s.origin
            + Vec3::new(
                s.offset_x * rank_f,
                -s.offset_y * rank_f,
                -s.offset_z.abs() * rank_f,
            );
        let yaw = -s.yaw_deg.to_radians() * rank_f.min(4.0);
        let scale = (item.height / s.height.max(0.05)) * (1.0 - 0.03 * rank_f).clamp(0.65, 1.0);
        out.push(Placement::at(
            item.id,
            pos,
            yaw,
            0.0,
            Vec3::new(scale, scale, 1.0),
        ));
    }
    out
}

fn arrange_focus_context(items: &[LayoutItem], f: &FocusContextLayout) -> Vec<Placement> {
    let focused_index = f
        .focused
        .and_then(|id| items.iter().position(|i| i.id == id))
        .unwrap_or(0);
    let mut out = Vec::with_capacity(items.len());
    if items.is_empty() {
        return out;
    }
    let focused = &items[focused_index];
    let base_scale = (focused.height / f.height.max(0.05)).clamp(0.2, 4.0);
    out.push(Placement::at(
        focused.id,
        f.origin + Vec3::new(0.0, 0.0, 0.55),
        0.0,
        0.0,
        Vec3::new(base_scale, base_scale, 1.0),
    ));
    let mut ring = 0i32;
    for (i, item) in items.iter().enumerate() {
        if i == focused_index {
            continue;
        }
        ring += 1;
        let rank = ((ring + 1) / 2) as f32;
        let side = if ring % 2 == 1 { 1.0 } else { -1.0 };
        let pos = f.origin + Vec3::new(side * f.spread * rank, -0.06 * rank, -f.depth * rank);
        let yaw = -side * 0.18 * rank;
        let scale = base_scale * (1.0 / (1.0 + f.scale_falloff * rank)).clamp(0.15, 1.0);
        out.push(Placement::at(
            item.id,
            pos,
            yaw,
            0.0,
            Vec3::new(scale, scale, 1.0),
        ));
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn items(n: usize) -> Vec<LayoutItem> {
        (0..n)
            .map(|i| LayoutItem::new(NodeId(i as u64 + 1), 1.4))
            .collect()
    }

    #[test]
    fn arc_placements_lie_on_circle_and_face_centre() {
        let items = items(5);
        let layout = Layout::ArcWall(ArcWallLayout {
            radius: 3.0,
            start_deg: -60.0,
            end_deg: 60.0,
            elevation: 1.5,
            ..Default::default()
        });
        let p = layout.arrange(&items);
        assert_eq!(p.len(), 5);
        for (i, pl) in p.iter().enumerate() {
            let pos = pl.transform.translation;
            assert!(((pos.x * pos.x + pos.z * pos.z).sqrt() - 3.0).abs() < 1e-4);
            assert!((pos.y - 1.5).abs() < 1e-4);
            // Local +Z points approximately at the centre.
            let normal = pl.transform.rotation * Vec3::Z;
            let to_centre = Vec3::new(-pos.x, 0.0, -pos.z).normalize();
            assert!((normal - to_centre).length() < 0.02, "i={i} {normal:?}");
        }
    }

    #[test]
    fn ring_wraps_and_uses_unique_ids() {
        let p = Layout::Ring(RingLayout::default()).arrange(&items(8));
        assert_eq!(p.len(), 8);
        let ids: std::collections::BTreeSet<_> = p.iter().map(|p| p.id).collect();
        assert_eq!(ids.len(), 8);
        for pl in &p {
            let pos = pl.transform.translation;
            assert!(((pos.x * pos.x + pos.z * pos.z).sqrt() - 4.0).abs() < 1e-4);
        }
    }

    #[test]
    fn stack_puts_focus_first() {
        let items = items(3);
        let focused = items[2].id;
        let layout = Layout::Stack(StackLayout {
            focused: Some(focused),
            ..Default::default()
        });
        let p = layout.arrange(&items);
        assert_eq!(p[0].id, focused);
        assert!(p[0].transform.translation.z > p[1].transform.translation.z);
    }

    #[test]
    fn grid_rows_are_centered() {
        let p = Layout::Grid(GridLayout {
            columns: 2,
            spacing: 0.2,
            height: 1.0,
            origin: Vec3::ZERO,
        })
        .arrange(&items(3));
        assert_eq!(p.len(), 3);
        let row0 = p[0].transform.translation.x + p[1].transform.translation.x;
        assert!(row0.abs() < 1e-4);
        assert_eq!(p[2].transform.translation.y, -1.2);
    }

    #[test]
    fn snapshot_arc_wall() {
        let items = items(4);
        let layout = Layout::ArcWall(ArcWallLayout::default());
        insta::assert_json_snapshot!(layout.arrange(&items));
    }

    #[test]
    fn snapshot_focus_context() {
        let items = items(4);
        let layout = Layout::FocusContext(FocusContextLayout {
            focused: Some(items[1].id),
            ..Default::default()
        });
        insta::assert_json_snapshot!(layout.arrange(&items));
    }
}
