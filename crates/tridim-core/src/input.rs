//! Unified input normalisation and the touch/pointer gesture engine.
//!
//! # Design
//!
//! Backends translate their native events into [`InputEvent`]. The compositor
//! resolves what is under the pointer at press/contact time and supplies a
//! [`Target`]; this crate never needs a GPU or a scene reference. The engine
//! then owns *sequence arbitration*: one touch sequence has exactly one owner
//! (window manager or application), which prevents a compositor gesture from
//! stealing a touch that an application already received.
//!
//! Window-manager gestures are chosen at contact start:
//!
//! * start on **application content** → the whole sequence belongs to that
//!   application; touches are passed through immediately;
//! * start anywhere else → the sequence belongs to the WM, even if later
//!   fingers land on application content;
//! * an edge strip can claim a one-finger sequence for the shell;
//! * discrete gestures (tap, swipe, edge swipe) are emitted as
//!   [`Action::Gesture`] and resolved through [`GestureMap`] by the compositor,
//!   so config/scripts can rebind them without touching the recognizer.
//!
//! Continuous navigation and manipulation are semantic actions
//! (`CameraOrbit`, `WindowDragUpdate`, …) because their frame-by-frame math
//! belongs to the camera and gizmo layers.
//!
//! # Modes
//!
//! Target separation is primary: a drag on empty space navigates, a drag on a
//! title bar moves a window. [`InteractionMode::Manipulate`] is an explicit
//! lock that makes one-finger empty-space drags move the selected window and
//! suppresses inertia; it is toggled by keyboard or a mapped gesture and is
//! always visible in the HUD.

use std::collections::BTreeMap;

use glam::Vec2;
use serde::{Deserialize, Serialize};

use crate::camera::Viewport;
use crate::gizmo::GizmoHandle;
use crate::scene::NodeId;

pub type TimeMs = u64;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Modifiers {
    pub alt: bool,
    pub ctrl: bool,
    pub shift: bool,
    pub logo: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PointerButton {
    Left,
    Middle,
    Right,
    Back,
    Forward,
    Other(u32),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TouchPhase {
    Down,
    Move,
    Up,
    Cancel,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AxisSource {
    Wheel,
    Finger,
    Continuous,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Edge {
    Left,
    Right,
    Top,
    Bottom,
}

impl Edge {
    pub fn is_horizontal(self) -> bool {
        matches!(self, Edge::Left | Edge::Right)
    }
}

/// Normalized pointer/touch target. Produced by the compositor's picking
/// layer; the WM core never guesses.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum Target {
    Background,
    WindowChrome { node: NodeId },
    WindowContent { node: NodeId },
    Gizmo { node: NodeId, handle: GizmoHandle },
    Shell { node: NodeId },
}

impl Target {
    pub fn node(self) -> Option<NodeId> {
        match self {
            Target::Background => None,
            Target::WindowChrome { node }
            | Target::WindowContent { node }
            | Target::Gizmo { node, .. }
            | Target::Shell { node } => Some(node),
        }
    }

    pub fn is_content(self) -> bool {
        matches!(self, Target::WindowContent { .. })
    }

    pub fn is_window(self) -> bool {
        matches!(
            self,
            Target::WindowChrome { .. } | Target::WindowContent { .. } | Target::Gizmo { .. }
        )
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
pub struct TouchContact {
    pub id: u64,
    pub pos: Vec2,
    pub phase: TouchPhase,
    pub time_ms: TimeMs,
    /// 0..1; used for palm rejection and pressure-sensitive pen.
    pub pressure: f32,
    /// Contact major axis in millimetres (Linux `ABS_MT_TOUCH_MAJOR` style).
    pub major_mm: f32,
    /// True when the backend classified this as a stylus.
    pub pen: bool,
}

impl TouchContact {
    pub fn down(id: u64, pos: Vec2, time_ms: TimeMs) -> Self {
        Self {
            id,
            pos,
            phase: TouchPhase::Down,
            time_ms,
            pressure: 1.0,
            major_mm: 8.0,
            pen: false,
        }
    }
}

/// Raw, backend-independent events. Pointer events carry a resolved target
/// only for button presses; motion targets are resolved when needed.
#[derive(Clone, Debug, PartialEq)]
pub enum InputEvent {
    PointerMotion {
        pos: Vec2,
        time_ms: TimeMs,
        pressure: f32,
    },
    PointerButton {
        pos: Vec2,
        button: PointerButton,
        pressed: bool,
        time_ms: TimeMs,
        target: Target,
    },
    PointerAxis {
        pos: Vec2,
        delta: Vec2,
        source: AxisSource,
        time_ms: TimeMs,
    },
    Touch {
        contact: TouchContact,
        target: Target,
    },
    ModifiersChanged(Modifiers),
    Tick {
        time_ms: TimeMs,
    },
    Cancel,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum InteractionMode {
    #[default]
    Navigate,
    Manipulate,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum GestureKind {
    Tap,
    DoubleTap,
    LongPress,
    Swipe,
    EdgeSwipe,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct GestureEvent {
    pub kind: GestureKind,
    /// Number of contacts in the sequence (1..=5 as reported by the backend).
    pub fingers: u8,
    pub target: Target,
    pub screen: Vec2,
    /// Net translation of the sequence centroid, pixels.
    pub delta: Vec2,
    pub duration_ms: u64,
    pub edge: Option<Edge>,
}

impl GestureEvent {
    pub fn swipe_direction(&self) -> Option<(i32, i32)> {
        if self.kind != GestureKind::Swipe && self.kind != GestureKind::EdgeSwipe {
            return None;
        }
        if self.delta.length() < 1.0 {
            return None;
        }
        if self.delta.x.abs() >= self.delta.y.abs() {
            Some((if self.delta.x > 0.0 { 1 } else { -1 }, 0))
        } else {
            Some((0, if self.delta.y > 0.0 { -1 } else { 1 }))
        }
    }
}

#[derive(Clone, Debug, PartialEq)]
pub enum Action {
    CameraOrbit {
        delta: Vec2,
    },
    CameraPan {
        delta_px: Vec2,
    },
    CameraDolly {
        factor: f32,
    },
    CameraTwist {
        radians: f32,
    },
    SelectionDragBegin {
        screen: Vec2,
    },
    SelectionDragUpdate {
        screen: Vec2,
    },
    SelectionDragEnd,
    /// A left click without a drag; the compositor resolves the hit and
    /// selects/focuses it (Blender-style click selection).
    PointerClick {
        screen: Vec2,
    },
    WindowDragBegin {
        node: NodeId,
        screen: Vec2,
    },
    WindowDragUpdate {
        node: NodeId,
        screen: Vec2,
    },
    WindowDragEnd {
        node: NodeId,
    },
    GizmoDragBegin {
        node: NodeId,
        handle: GizmoHandle,
        screen: Vec2,
    },
    GizmoDragUpdate {
        node: NodeId,
        handle: GizmoHandle,
        screen: Vec2,
    },
    GizmoDragEnd {
        node: NodeId,
        handle: GizmoHandle,
    },
    WindowPinch {
        node: NodeId,
        factor: f32,
    },
    WindowSpin {
        node: NodeId,
        radians: f32,
    },
    ShellPress {
        node: NodeId,
        screen: Vec2,
        pressed: bool,
    },
    /// Pointer/touch delivered to a 2D or 3D client. The compositor maps
    /// `screen` to client-local coordinates and performs hit/depth updates.
    TouchPass {
        node: NodeId,
        id: u64,
        phase: TouchPhase,
        screen: Vec2,
        time_ms: TimeMs,
    },
    PointerPass {
        node: NodeId,
        button: PointerButton,
        pressed: bool,
        screen: Vec2,
        time_ms: TimeMs,
    },
    EdgeSwipeUpdate {
        edge: Edge,
        delta_px: Vec2,
        total_px: Vec2,
    },
    Gesture(GestureEvent),
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct InputOutcome {
    pub actions: Vec<Action>,
    /// True if the WM consumed the event. Passthrough actions do not by
    /// themselves make the event consumed.
    pub consumed: bool,
}

impl InputOutcome {
    fn wm(actions: Vec<Action>) -> Self {
        Self {
            consumed: !actions.is_empty(),
            actions,
        }
    }

    fn pass(actions: Vec<Action>) -> Self {
        Self {
            actions,
            consumed: false,
        }
    }

    fn none() -> Self {
        Self::default()
    }

    pub fn extend(&mut self, other: InputOutcome) {
        self.actions.extend(other.actions);
        self.consumed |= other.consumed;
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum GestureArea {
    Background,
    Window,
    Shell,
    Any,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum GestureAction {
    ClearSelection,
    OpenGizmo,
    FocusWindow,
    FocusNext,
    FocusPrev,
    Overview,
    ToggleMode,
    WorkspaceNext,
    WorkspacePrev,
    Launcher,
    Notifications,
    Back,
    Undo,
    ResetCamera,
    ContextMenu,
    ShellActivate,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct GestureBinding {
    pub kind: GestureKind,
    pub fingers: u8,
    pub area: GestureArea,
    pub action: GestureAction,
    pub enabled: bool,
}

impl GestureBinding {
    pub fn new(kind: GestureKind, fingers: u8, area: GestureArea, action: GestureAction) -> Self {
        Self {
            kind,
            fingers,
            area,
            action,
            enabled: true,
        }
    }
}

/// Default gesture-to-semantic map. The config layer customises this table.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct GestureMap {
    pub bindings: Vec<GestureBinding>,
}

impl Default for GestureMap {
    fn default() -> Self {
        use GestureAction as A;
        use GestureArea as R;
        use GestureKind as K;
        Self {
            bindings: vec![
                GestureBinding::new(K::Tap, 1, R::Background, A::ClearSelection),
                GestureBinding::new(K::DoubleTap, 1, R::Background, A::ResetCamera),
                GestureBinding::new(K::Tap, 1, R::Window, A::OpenGizmo),
                GestureBinding::new(K::DoubleTap, 1, R::Window, A::FocusWindow),
                GestureBinding::new(K::LongPress, 1, R::Any, A::ContextMenu),
                GestureBinding::new(K::Tap, 2, R::Any, A::Undo),
                GestureBinding::new(K::Tap, 3, R::Any, A::Overview),
                GestureBinding::new(K::Tap, 4, R::Any, A::ToggleMode),
                GestureBinding::new(K::Swipe, 3, R::Any, A::WorkspaceNext),
                GestureBinding::new(K::Swipe, 4, R::Any, A::Overview),
                GestureBinding::new(K::EdgeSwipe, 1, R::Any, A::Launcher),
            ],
        }
    }
}

impl GestureMap {
    pub fn area_of(target: Target) -> GestureArea {
        match target {
            Target::Background => GestureArea::Background,
            Target::WindowChrome { .. } | Target::WindowContent { .. } | Target::Gizmo { .. } => {
                GestureArea::Window
            }
            Target::Shell { .. } => GestureArea::Shell,
        }
    }

    /// Resolves a discrete gesture. Edge swipes carry their edge in the event;
    /// the mapped action is additionally refined by direction in the
    /// compositor (bottom → launcher, top → notifications).
    pub fn action_for(&self, event: &GestureEvent) -> Option<GestureAction> {
        let area = Self::area_of(event.target);
        for b in &self.bindings {
            if !b.enabled || b.kind != event.kind || b.fingers != event.fingers {
                continue;
            }
            if b.area == area || b.area == GestureArea::Any {
                return Some(b.action);
            }
        }
        None
    }

    pub fn bind(&mut self, binding: GestureBinding) {
        self.bindings.retain(|b| {
            !(b.kind == binding.kind && b.fingers == binding.fingers && b.area == binding.area)
        });
        self.bindings.push(binding);
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Owner {
    Wm,
    App(NodeId),
}

#[derive(Clone, Debug)]
struct Contact {
    start: Vec2,
    current: Vec2,
    time_ms: TimeMs,
    #[allow(dead_code)]
    target: Target,
    app_sent: bool,
}

#[derive(Clone, Copy, Debug, Default)]
struct Metrics {
    centroid: Vec2,
    spread: f32,
    angle: f32,
}

#[derive(Clone, Debug)]
struct Sequence {
    owner: Owner,
    contacts: BTreeMap<u64, Contact>,
    primary_target: Target,
    edge: Option<Edge>,
    start_time: TimeMs,
    initial_fingers: u8,
    claimed: bool,
    long_press_sent: bool,
    last: Metrics,
    total_motion: f32,
    drag_started: bool,
    start_centroid: Vec2,
}

#[derive(Clone, Copy, Debug)]
struct LastTap {
    time_ms: TimeMs,
    pos: Vec2,
    target: Target,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum DragKind {
    Orbit,
    Pan,
    Dolly,
    Window,
    Gizmo,
    Selection,
    Shell,
}

#[derive(Clone, Debug)]
struct PointerDrag {
    kind: DragKind,
    target: Target,
    button: PointerButton,
    start: Vec2,
    last: Vec2,
    moved: bool,
}

/// Public pointer state, useful for HUD/debug overlay.
#[derive(Clone, Debug, Default)]
struct PointerState {
    pos: Vec2,
    // Content buttons currently held, used to forward release events.
    app_buttons: BTreeMap<PointerButton, NodeId>,
    drag: Option<PointerDrag>,
}

/// Stateful input recognizer. One instance per compositor seat.
#[derive(Clone, Debug)]
pub struct InputEngine {
    pub mode: InteractionMode,
    pub viewport: Viewport,
    /// Orbit radians per pixel.
    pub orbit_sensitivity: f32,
    pub touch_slop_px: f32,
    pub multi_touch_slop_px: f32,
    pub tap_max_ms: TimeMs,
    pub double_tap_ms: TimeMs,
    pub long_press_ms: TimeMs,
    pub edge_width_px: f32,
    pub swipe_min_px: f32,
    pub selected: Option<NodeId>,
    pub cycle: Option<CycleState>,
    sequence: Option<Sequence>,
    last_tap: Option<LastTap>,
    pointer: PointerState,
    modifiers: Modifiers,
}

#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
pub struct CycleState {
    pub screen: Vec2,
    pub time_ms: TimeMs,
    pub index: usize,
    pub len: usize,
}

impl InputEngine {
    pub fn new(viewport: Viewport) -> Self {
        Self {
            mode: InteractionMode::Navigate,
            viewport,
            orbit_sensitivity: 0.006,
            touch_slop_px: 8.0,
            multi_touch_slop_px: 14.0,
            tap_max_ms: 500,
            double_tap_ms: 300,
            long_press_ms: 550,
            edge_width_px: 26.0,
            swipe_min_px: 70.0,
            selected: None,
            cycle: None,
            sequence: None,
            last_tap: None,
            pointer: PointerState::default(),
            modifiers: Modifiers::default(),
        }
    }

    pub fn set_mode(&mut self, mode: InteractionMode) {
        self.mode = mode;
        self.cancel_sequence();
    }

    pub fn toggle_mode(&mut self) -> InteractionMode {
        self.mode = match self.mode {
            InteractionMode::Navigate => InteractionMode::Manipulate,
            InteractionMode::Manipulate => InteractionMode::Navigate,
        };
        self.mode
    }

    pub fn modifiers(&self) -> Modifiers {
        self.modifiers
    }

    pub fn handle(&mut self, event: InputEvent) -> InputOutcome {
        match event {
            InputEvent::PointerMotion {
                pos,
                time_ms,
                pressure: _,
            } => self.pointer_motion(pos, time_ms),
            InputEvent::PointerButton {
                pos,
                button,
                pressed,
                time_ms,
                target,
            } => self.pointer_button(pos, button, pressed, time_ms, target),
            InputEvent::PointerAxis {
                pos,
                delta,
                source,
                time_ms,
            } => self.pointer_axis(pos, delta, source, time_ms),
            InputEvent::Touch { contact, target } => self.touch(contact, target),
            InputEvent::ModifiersChanged(m) => {
                self.modifiers = m;
                InputOutcome::none()
            }
            InputEvent::Tick { time_ms } => self.tick(time_ms),
            InputEvent::Cancel => self.cancel(),
        }
    }

    /// Tap cycle bookkeeping lives here because the recognizer owns the tap
    /// timing. The compositor calls this after picking a repeated tap and uses
    /// the returned cycle index for the *next* identical tap.
    pub fn cycle_for_tap(&mut self, screen: Vec2, time_ms: TimeMs, len: usize) -> usize {
        match self.cycle {
            Some(mut c)
                if time_ms.saturating_sub(c.time_ms) <= self.double_tap_ms
                    && (screen - c.screen).length() <= 28.0
                    && c.len == len =>
            {
                c.index = (c.index + 1) % len.max(1);
                c.time_ms = time_ms;
                let index = c.index;
                self.cycle = Some(c);
                index
            }
            _ => {
                self.cycle = Some(CycleState {
                    screen,
                    time_ms,
                    index: 0,
                    len: len.max(1),
                });
                0
            }
        }
    }

    fn touch(&mut self, contact: TouchContact, target: Target) -> InputOutcome {
        match contact.phase {
            TouchPhase::Down => self.touch_down(contact, target),
            TouchPhase::Move => self.touch_move(contact.id, contact.pos, contact.time_ms),
            TouchPhase::Up => self.touch_up(contact.id, contact.pos, contact.time_ms),
            TouchPhase::Cancel => self.cancel(),
        }
    }

    fn touch_down(&mut self, contact: TouchContact, target: Target) -> InputOutcome {
        if contact.pen {
            // Pens are handled through the pointer path by the compositor;
            // dropping them here prevents duplicate input.
            return InputOutcome::none();
        }
        if contact.major_mm > 25.0 {
            // Palm rejection: large, low-confidence contacts never start a
            // WM sequence or reach applications.
            return InputOutcome::none();
        }
        if self.sequence.is_none() {
            let owner = match target {
                Target::WindowContent { node } => Owner::App(node),
                _ => Owner::Wm,
            };
            let now = contact.time_ms;
            let edge = if matches!(target, Target::Background) {
                self.edge_at(contact.pos)
            } else {
                None
            };
            let mut contacts = BTreeMap::new();
            contacts.insert(
                contact.id,
                Contact {
                    start: contact.pos,
                    current: contact.pos,
                    time_ms: contact.time_ms,
                    target,
                    app_sent: matches!(owner, Owner::App(_)),
                },
            );
            self.sequence = Some(Sequence {
                owner,
                contacts,
                primary_target: target,
                edge,
                start_time: now,
                initial_fingers: 1,
                claimed: false,
                long_press_sent: false,
                last: Metrics {
                    centroid: contact.pos,
                    spread: 0.0,
                    angle: 0.0,
                },
                total_motion: 0.0,
                drag_started: false,
                start_centroid: contact.pos,
            });
            if let Owner::App(node) = owner {
                return InputOutcome::pass(vec![Action::TouchPass {
                    node,
                    id: contact.id,
                    phase: TouchPhase::Down,
                    screen: contact.pos,
                    time_ms: contact.time_ms,
                }]);
            }
            return InputOutcome::none();
        }

        let Some(seq) = &mut self.sequence else {
            return InputOutcome::none();
        };
        let owner = seq.owner;
        // A new sequence cannot change owner. If the first contact went to an
        // application, subsequent contacts are only delivered when they land
        // on the same application surface; otherwise they are swallowed. This
        // avoids half-delivered multi-touch and is a deliberate compatibility
        // tradeoff documented in the touch spec.
        seq.contacts.insert(
            contact.id,
            Contact {
                start: contact.pos,
                current: contact.pos,
                time_ms: contact.time_ms,
                target,
                app_sent: false,
            },
        );
        seq.initial_fingers = seq.contacts.len().min(5) as u8;
        seq.start_centroid = average_start(seq);
        seq.last = sequence_metrics(seq);
        match owner {
            Owner::App(node) => {
                if let Target::WindowContent { node: n } = target {
                    if n == node {
                        if let Some(c) = seq.contacts.get_mut(&contact.id) {
                            c.app_sent = true;
                        }
                        return InputOutcome::pass(vec![Action::TouchPass {
                            node,
                            id: contact.id,
                            phase: TouchPhase::Down,
                            screen: contact.pos,
                            time_ms: contact.time_ms,
                        }]);
                    }
                }
                InputOutcome::none()
            }
            Owner::Wm => {
                // If a later finger lands on app content it is consumed by
                // the WM and not delivered; the app never saw a Down.
                InputOutcome::none()
            }
        }
    }

    fn touch_move(&mut self, id: u64, pos: Vec2, time_ms: TimeMs) -> InputOutcome {
        let Some(seq) = &mut self.sequence else {
            return InputOutcome::none();
        };
        let owner = seq.owner;
        if let Some(c) = seq.contacts.get_mut(&id) {
            c.current = pos;
            c.time_ms = time_ms;
        } else {
            return InputOutcome::none();
        }
        if let Owner::App(node) = owner {
            let contact = seq.contacts.get(&id).unwrap();
            if !contact.app_sent {
                return InputOutcome::none();
            }
            return InputOutcome::pass(vec![Action::TouchPass {
                node,
                id,
                phase: TouchPhase::Move,
                screen: pos,
                time_ms,
            }]);
        }
        self.wm_touch_move(id, pos, time_ms)
    }

    fn wm_touch_move(&mut self, _id: u64, _pos: Vec2, _time_ms: TimeMs) -> InputOutcome {
        let Some(seq) = &mut self.sequence else {
            return InputOutcome::none();
        };
        let metrics = sequence_metrics(seq);
        let n = seq.contacts.len();
        let start_centroid = average_start(seq);
        let total_motion = (metrics.centroid - start_centroid).length();
        seq.total_motion = seq.total_motion.max(total_motion);

        if n == 1 {
            let contact = seq.contacts.values().next().unwrap();
            let moved = (contact.current - contact.start).length();
            if !seq.claimed {
                if moved < self.touch_slop_px {
                    return InputOutcome::none();
                }
                seq.claimed = true;
                seq.drag_started = true;
                seq.last = metrics;
                // Long press recognition is cancelled by movement.
                let mut actions = Vec::new();
                match seq.primary_target {
                    Target::WindowChrome { node } => actions.push(Action::WindowDragBegin {
                        node,
                        screen: contact.current,
                    }),
                    Target::Gizmo { node, handle } => actions.push(Action::GizmoDragBegin {
                        node,
                        handle,
                        screen: contact.current,
                    }),
                    Target::Shell { node } => actions.push(Action::ShellPress {
                        node,
                        screen: contact.current,
                        pressed: true,
                    }),
                    Target::Background
                        if self.mode == InteractionMode::Manipulate && self.selected.is_some() =>
                    {
                        actions.push(Action::SelectionDragBegin {
                            screen: contact.current,
                        });
                    }
                    _ => {}
                }
                if let Some(edge) = seq.edge {
                    actions.clear();
                    actions.push(Action::EdgeSwipeUpdate {
                        edge,
                        delta_px: contact.current - contact.start,
                        total_px: contact.current - contact.start,
                    });
                    return InputOutcome::wm(actions);
                }
                if actions.is_empty() && !matches!(seq.primary_target, Target::Background) {
                    return InputOutcome::none();
                }
                return InputOutcome::wm(actions);
            }

            let delta = contact.current - seq.last.centroid;
            seq.last = metrics;
            if let Some(edge) = seq.edge {
                return InputOutcome::wm(vec![Action::EdgeSwipeUpdate {
                    edge,
                    delta_px: delta,
                    total_px: contact.current - contact.start,
                }]);
            }
            let mut actions = Vec::new();
            match seq.primary_target {
                Target::WindowChrome { node } => actions.push(Action::WindowDragUpdate {
                    node,
                    screen: contact.current,
                }),
                Target::Gizmo { node, handle } => actions.push(Action::GizmoDragUpdate {
                    node,
                    handle,
                    screen: contact.current,
                }),
                Target::Background if self.mode == InteractionMode::Manipulate => {
                    if self.selected.is_some() {
                        actions.push(Action::SelectionDragUpdate {
                            screen: contact.current,
                        });
                    }
                }
                Target::Background => {
                    actions.push(Action::CameraOrbit {
                        delta: delta * self.orbit_sensitivity,
                    });
                }
                Target::Shell { .. } | Target::WindowContent { .. } => {}
            }
            if actions.is_empty() {
                InputOutcome::none()
            } else {
                InputOutcome::wm(actions)
            }
        } else {
            // Multi-finger continuous gestures.
            let initial = seq.last;
            if !seq.claimed {
                let spread_change = if initial.spread > 1.0 {
                    (metrics.spread / initial.spread - 1.0).abs()
                } else {
                    0.0
                };
                let angle_change = wrap_angle(metrics.angle - initial.angle).abs();
                if total_motion < self.multi_touch_slop_px
                    && spread_change < 0.04
                    && angle_change < 0.06
                {
                    return InputOutcome::none();
                }
                seq.claimed = true;
                seq.last = metrics;
                let mut actions = Vec::new();
                if let Target::WindowChrome { node } = seq.primary_target {
                    actions.push(Action::WindowDragBegin {
                        node,
                        screen: metrics.centroid,
                    });
                } else if let Target::Gizmo { node, handle } = seq.primary_target {
                    actions.push(Action::GizmoDragBegin {
                        node,
                        handle,
                        screen: metrics.centroid,
                    });
                }
                if !actions.is_empty() {
                    seq.drag_started = true;
                    return InputOutcome::wm(actions);
                }
                return InputOutcome::none();
            }

            if n >= 3 {
                // Three/four finger sequences are discrete; continuous
                // six-DOF navigation with 3+ contacts is too easy to trigger
                // accidentally. Updates are emitted at release.
                return InputOutcome::none();
            }

            let delta_centroid = metrics.centroid - seq.last.centroid;
            let scale = if seq.last.spread > 1.0 {
                metrics.spread / seq.last.spread
            } else {
                1.0
            };
            let angle = wrap_angle(metrics.angle - seq.last.angle);
            let mut actions = Vec::new();
            match seq.primary_target {
                Target::WindowChrome { node } => {
                    if delta_centroid.length() > 0.25 {
                        actions.push(Action::WindowDragUpdate {
                            node,
                            screen: metrics.centroid,
                        });
                    }
                    if (scale - 1.0).abs() > 0.002 {
                        actions.push(Action::WindowPinch {
                            node,
                            factor: scale,
                        });
                    }
                    if angle.abs() > 0.003 {
                        actions.push(Action::WindowSpin {
                            node,
                            radians: angle,
                        });
                    }
                }
                Target::Gizmo { node, handle } => {
                    actions.push(Action::GizmoDragUpdate {
                        node,
                        handle,
                        screen: metrics.centroid,
                    });
                }
                Target::Background => {
                    if delta_centroid.length() > 0.1 {
                        actions.push(Action::CameraPan {
                            delta_px: delta_centroid,
                        });
                    }
                    if (scale - 1.0).abs() > 0.002 {
                        actions.push(Action::CameraDolly { factor: scale });
                    }
                    if angle.abs() > 0.003 {
                        actions.push(Action::CameraTwist { radians: angle });
                    }
                }
                Target::Shell { .. } | Target::WindowContent { .. } => {}
            }
            seq.last = metrics;
            if actions.is_empty() {
                InputOutcome::none()
            } else {
                InputOutcome::wm(actions)
            }
        }
    }

    fn touch_up(&mut self, id: u64, pos: Vec2, time_ms: TimeMs) -> InputOutcome {
        let Some(seq) = &mut self.sequence else {
            return InputOutcome::none();
        };
        let owner = seq.owner;
        let Some(contact) = seq.contacts.get(&id).cloned() else {
            return InputOutcome::none();
        };
        if let Owner::App(node) = owner {
            seq.contacts.remove(&id);
            let mut actions = Vec::new();
            if contact.app_sent {
                actions.push(Action::TouchPass {
                    node,
                    id,
                    phase: TouchPhase::Up,
                    screen: pos,
                    time_ms,
                });
            }
            if seq.contacts.is_empty() {
                self.sequence = None;
            }
            return if actions.is_empty() {
                InputOutcome::none()
            } else {
                InputOutcome::pass(actions)
            };
        }

        let centroid = sequence_metrics(seq).centroid;
        seq.contacts.remove(&id);
        let remaining = seq.contacts.len();
        let last_touch = remaining == 0;
        if !last_touch {
            return InputOutcome::none();
        }

        let duration = time_ms.saturating_sub(seq.start_time);
        let fingers = seq.initial_fingers;
        let total_motion = seq.total_motion;
        let claimed = seq.claimed;
        let target = seq.primary_target;
        let edge = seq.edge;
        let drag_started = seq.drag_started;
        let delta = centroid - seq.start_centroid;
        let mut actions = Vec::new();

        if claimed {
            if drag_started {
                match target {
                    Target::WindowChrome { node } => {
                        actions.push(Action::WindowDragEnd { node });
                    }
                    Target::Gizmo { node, handle } => {
                        actions.push(Action::GizmoDragEnd { node, handle });
                    }
                    Target::Shell { node } => {
                        actions.push(Action::ShellPress {
                            node,
                            screen: pos,
                            pressed: false,
                        });
                    }
                    Target::Background
                        if self.mode == InteractionMode::Manipulate && self.selected.is_some() =>
                    {
                        actions.push(Action::SelectionDragEnd);
                    }
                    _ => {}
                }
            }
            if let Some(edge) = edge {
                if edge_displacement(edge, delta) >= 30.0 {
                    actions.push(Action::Gesture(GestureEvent {
                        kind: GestureKind::EdgeSwipe,
                        fingers,
                        target,
                        screen: pos,
                        delta,
                        duration_ms: duration,
                        edge: Some(edge),
                    }));
                }
            } else if fingers >= 2
                && total_motion >= self.swipe_min_px
                && duration <= 1200
                && matches!(target, Target::Background)
            {
                actions.push(Action::Gesture(GestureEvent {
                    kind: GestureKind::Swipe,
                    fingers,
                    target,
                    screen: pos,
                    delta,
                    duration_ms: duration,
                    edge: None,
                }));
            }
        } else if duration <= self.tap_max_ms && total_motion <= self.touch_slop_px && fingers <= 5
        {
            let is_double = fingers == 1
                && self.last_tap.is_some_and(|last| {
                    time_ms.saturating_sub(last.time_ms) <= self.double_tap_ms
                        && (pos - last.pos).length() <= 30.0
                        && area_compatible(last.target, target)
                });
            let kind = if is_double {
                GestureKind::DoubleTap
            } else {
                GestureKind::Tap
            };
            actions.push(Action::Gesture(GestureEvent {
                kind,
                fingers,
                target,
                screen: pos,
                delta,
                duration_ms: duration,
                edge,
            }));
            if !is_double {
                self.last_tap = Some(LastTap {
                    time_ms,
                    pos,
                    target,
                });
            } else {
                self.last_tap = None;
            }
        }

        self.sequence = None;
        if actions.is_empty() {
            InputOutcome::none()
        } else {
            InputOutcome::wm(actions)
        }
    }

    fn tick(&mut self, time_ms: TimeMs) -> InputOutcome {
        let Some(seq) = &mut self.sequence else {
            return InputOutcome::none();
        };
        if !matches!(seq.owner, Owner::Wm) || seq.claimed || seq.long_press_sent {
            return InputOutcome::none();
        }
        if seq.contacts.len() != 1 {
            return InputOutcome::none();
        }
        let duration = time_ms.saturating_sub(seq.start_time);
        if duration >= self.long_press_ms {
            seq.long_press_sent = true;
            seq.claimed = true;
            let contact = seq.contacts.values().next().unwrap();
            let event = GestureEvent {
                kind: GestureKind::LongPress,
                fingers: 1,
                target: seq.primary_target,
                screen: contact.current,
                delta: contact.current - contact.start,
                duration_ms: duration,
                edge: seq.edge,
            };
            return InputOutcome::wm(vec![Action::Gesture(event)]);
        }
        InputOutcome::none()
    }

    fn cancel(&mut self) -> InputOutcome {
        let mut actions = Vec::new();
        if let Some(seq) = self.sequence.take() {
            match seq.owner {
                Owner::App(node) => {
                    for (id, c) in &seq.contacts {
                        if c.app_sent {
                            actions.push(Action::TouchPass {
                                node,
                                id: *id,
                                phase: TouchPhase::Cancel,
                                screen: c.current,
                                time_ms: c.time_ms,
                            });
                        }
                    }
                }
                Owner::Wm => {
                    if seq.drag_started {
                        match seq.primary_target {
                            Target::WindowChrome { node } => {
                                actions.push(Action::WindowDragEnd { node });
                            }
                            Target::Gizmo { node, handle } => {
                                actions.push(Action::GizmoDragEnd { node, handle });
                            }
                            Target::Shell { node } => actions.push(Action::ShellPress {
                                node,
                                screen: seq.last.centroid,
                                pressed: false,
                            }),
                            Target::Background
                                if self.mode == InteractionMode::Manipulate
                                    && self.selected.is_some() =>
                            {
                                actions.push(Action::SelectionDragEnd);
                            }
                            _ => {}
                        }
                    }
                }
            }
        }
        self.pointer.drag = None;
        if actions.is_empty() {
            InputOutcome::none()
        } else {
            InputOutcome::wm(actions)
        }
    }

    fn pointer_button(
        &mut self,
        pos: Vec2,
        button: PointerButton,
        pressed: bool,
        time_ms: TimeMs,
        target: Target,
    ) -> InputOutcome {
        self.pointer.pos = pos;
        if pressed {
            if matches!(button, PointerButton::Left | PointerButton::Right)
                && matches!(target, Target::WindowContent { .. })
            {
                if let Target::WindowContent { node } = target {
                    self.pointer.app_buttons.insert(button, node);
                    return InputOutcome::pass(vec![Action::PointerPass {
                        node,
                        button,
                        pressed,
                        screen: pos,
                        time_ms,
                    }]);
                }
            }
            let mut actions = Vec::new();
            let kind = match (button, target) {
                (PointerButton::Left, Target::Gizmo { node, handle }) => {
                    actions.push(Action::GizmoDragBegin {
                        node,
                        handle,
                        screen: pos,
                    });
                    DragKind::Gizmo
                }
                (PointerButton::Left, Target::WindowChrome { node }) => {
                    actions.push(Action::WindowDragBegin { node, screen: pos });
                    DragKind::Window
                }
                (PointerButton::Left, Target::Shell { node }) => {
                    actions.push(Action::ShellPress {
                        node,
                        screen: pos,
                        pressed: true,
                    });
                    DragKind::Shell
                }
                (PointerButton::Left, Target::Background) => {
                    if self.mode == InteractionMode::Manipulate && self.selected.is_some() {
                        actions.push(Action::SelectionDragBegin { screen: pos });
                        DragKind::Selection
                    } else if self.modifiers.shift {
                        DragKind::Pan
                    } else {
                        DragKind::Orbit
                    }
                }
                // Blender-style viewport navigation: middle-drag orbits,
                // Shift+middle pans, Ctrl+middle dollies. It works over window
                // content too, so every plane remains navigable.
                (PointerButton::Middle, _) => {
                    if self.modifiers.shift {
                        DragKind::Pan
                    } else if self.modifiers.ctrl {
                        DragKind::Dolly
                    } else {
                        DragKind::Orbit
                    }
                }
                _ => return InputOutcome::none(),
            };
            self.pointer.drag = Some(PointerDrag {
                kind,
                target,
                button,
                start: pos,
                last: pos,
                moved: false,
            });
            return if actions.is_empty() {
                InputOutcome::none()
            } else {
                InputOutcome::wm(actions)
            };
        }

        // Release: content release passthrough.
        if let Some(node) = self.pointer.app_buttons.remove(&button) {
            return InputOutcome::pass(vec![Action::PointerPass {
                node,
                button,
                pressed: false,
                screen: pos,
                time_ms,
            }]);
        }
        let Some(drag) = self.pointer.drag.take() else {
            return InputOutcome::none();
        };
        if drag.button != button {
            self.pointer.drag = Some(drag);
            return InputOutcome::none();
        }
        let mut actions = match drag.kind {
            DragKind::Window => match drag.target {
                Target::WindowChrome { node } => vec![Action::WindowDragEnd { node }],
                _ => vec![],
            },
            DragKind::Gizmo => match drag.target {
                Target::Gizmo { node, handle } => vec![Action::GizmoDragEnd { node, handle }],
                _ => vec![],
            },
            DragKind::Shell => match drag.target {
                Target::Shell { node } => vec![Action::ShellPress {
                    node,
                    screen: pos,
                    pressed: false,
                }],
                _ => vec![],
            },
            DragKind::Selection => vec![Action::SelectionDragEnd],
            _ => vec![],
        };
        if !drag.moved
            && button == PointerButton::Left
            && matches!(drag.kind, DragKind::Orbit | DragKind::Window)
        {
            actions.push(Action::PointerClick { screen: pos });
        }
        if actions.is_empty() {
            InputOutcome::none()
        } else {
            InputOutcome::wm(actions)
        }
    }

    fn pointer_motion(&mut self, pos: Vec2, _time_ms: TimeMs) -> InputOutcome {
        self.pointer.pos = pos;
        let Some(drag) = &mut self.pointer.drag else {
            return InputOutcome::none();
        };
        let delta = pos - drag.last;
        let total = pos - drag.start;
        if !drag.moved && total.length() < 2.0 {
            return InputOutcome::none();
        }
        drag.moved = true;
        drag.last = pos;
        let target = drag.target;
        let kind = drag.kind;
        let actions = match kind {
            DragKind::Orbit => {
                if delta.length_squared() < 1.0e-6 {
                    vec![]
                } else {
                    vec![Action::CameraOrbit {
                        delta: delta * self.orbit_sensitivity,
                    }]
                }
            }
            DragKind::Pan => vec![Action::CameraPan { delta_px: delta }],
            DragKind::Dolly => vec![Action::CameraDolly {
                factor: (-delta.y * 0.012).exp(),
            }],
            DragKind::Window => match target {
                Target::WindowChrome { node } => {
                    vec![Action::WindowDragUpdate { node, screen: pos }]
                }
                _ => vec![],
            },
            DragKind::Gizmo => match target {
                Target::Gizmo { node, handle } => {
                    vec![Action::GizmoDragUpdate {
                        node,
                        handle,
                        screen: pos,
                    }]
                }
                _ => vec![],
            },
            DragKind::Selection => vec![Action::SelectionDragUpdate { screen: pos }],
            DragKind::Shell => vec![],
        };
        if actions.is_empty() {
            InputOutcome::none()
        } else {
            InputOutcome::wm(actions)
        }
    }

    fn pointer_axis(
        &mut self,
        _pos: Vec2,
        delta: Vec2,
        source: AxisSource,
        _time_ms: TimeMs,
    ) -> InputOutcome {
        let actions = match source {
            AxisSource::Wheel if self.modifiers.shift => {
                // Blender/2D convention: Shift+wheel pans sideways.
                vec![Action::CameraPan {
                    delta_px: glam::Vec2::new(-delta.y * 24.0, 0.0),
                }]
            }
            AxisSource::Wheel if self.modifiers.ctrl => vec![Action::CameraDolly {
                factor: (delta.y * 0.04).exp(),
            }],
            AxisSource::Wheel => vec![Action::CameraDolly {
                factor: (delta.y * 0.12).exp(),
            }],
            AxisSource::Finger | AxisSource::Continuous => {
                if delta.y.abs() > delta.x.abs() {
                    vec![Action::CameraDolly {
                        factor: (delta.y * 0.02).exp(),
                    }]
                } else {
                    vec![Action::CameraPan { delta_px: -delta }]
                }
            }
        };
        InputOutcome::wm(actions)
    }

    fn edge_at(&self, pos: Vec2) -> Option<Edge> {
        if self.viewport.width <= 0.0 || self.viewport.height <= 0.0 {
            return None;
        }
        let w = self.edge_width_px * self.viewport.scale.max(0.5);
        if pos.x <= w {
            Some(Edge::Left)
        } else if pos.x >= self.viewport.width - w {
            Some(Edge::Right)
        } else if pos.y <= w {
            Some(Edge::Top)
        } else if pos.y >= self.viewport.height - w {
            Some(Edge::Bottom)
        } else {
            None
        }
    }

    fn cancel_sequence(&mut self) {
        let _ = self.cancel();
    }
}

fn average_start(seq: &Sequence) -> Vec2 {
    if seq.contacts.is_empty() {
        return Vec2::ZERO;
    }
    seq.contacts
        .values()
        .fold(Vec2::ZERO, |acc, c| acc + c.start)
        / seq.contacts.len() as f32
}

fn sequence_metrics(seq: &Sequence) -> Metrics {
    if seq.contacts.is_empty() {
        return Metrics::default();
    }
    let n = seq.contacts.len() as f32;
    let centroid = seq
        .contacts
        .values()
        .fold(Vec2::ZERO, |acc, c| acc + c.current)
        / n;
    let spread = if seq.contacts.len() >= 2 {
        seq.contacts
            .values()
            .map(|c| (c.current - centroid).length())
            .sum::<f32>()
            / n
    } else {
        0.0
    };
    let angle = if seq.contacts.len() >= 2 {
        let mut it = seq.contacts.values();
        let a = it.next().unwrap().current;
        let b = it.next().unwrap().current;
        (b.y - a.y).atan2(b.x - a.x)
    } else {
        0.0
    };
    Metrics {
        centroid,
        spread,
        angle,
    }
}

fn area_compatible(a: Target, b: Target) -> bool {
    GestureMap::area_of(a) == GestureMap::area_of(b)
}

fn wrap_angle(a: f32) -> f32 {
    let mut x = a % std::f32::consts::TAU;
    if x > std::f32::consts::PI {
        x -= std::f32::consts::TAU;
    } else if x < -std::f32::consts::PI {
        x += std::f32::consts::TAU;
    }
    x
}

fn edge_displacement(edge: Edge, delta: Vec2) -> f32 {
    match edge {
        Edge::Left => delta.x.max(0.0),
        Edge::Right => (-delta.x).max(0.0),
        Edge::Top => delta.y.max(0.0),
        Edge::Bottom => (-delta.y).max(0.0),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use glam::Vec2;

    fn vp() -> Viewport {
        Viewport::new(1600.0, 900.0, 1.0)
    }

    fn engine() -> InputEngine {
        InputEngine::new(vp())
    }

    fn down(id: u64, x: f32, y: f32, t: u64, target: Target) -> InputEvent {
        InputEvent::Touch {
            contact: TouchContact::down(id, Vec2::new(x, y), t),
            target,
        }
    }

    fn mv(id: u64, x: f32, y: f32, t: u64) -> InputEvent {
        InputEvent::Touch {
            contact: TouchContact {
                phase: TouchPhase::Move,
                ..TouchContact::down(id, Vec2::new(x, y), t)
            },
            target: Target::Background,
        }
    }

    fn up(id: u64, x: f32, y: f32, t: u64) -> InputEvent {
        InputEvent::Touch {
            contact: TouchContact {
                phase: TouchPhase::Up,
                ..TouchContact::down(id, Vec2::new(x, y), t)
            },
            target: Target::Background,
        }
    }

    fn has_camera(actions: &[Action]) -> bool {
        actions.iter().any(|a| {
            matches!(
                a,
                Action::CameraOrbit { .. }
                    | Action::CameraPan { .. }
                    | Action::CameraDolly { .. }
                    | Action::CameraTwist { .. }
            )
        })
    }

    #[test]
    fn background_drag_orbits() {
        let mut e = engine();
        e.handle(down(1, 800.0, 450.0, 0, Target::Background));
        let _claim = e.handle(mv(1, 830.0, 450.0, 16));
        let o = e.handle(mv(1, 860.0, 450.0, 24));
        assert!(has_camera(&o.actions), "{o:?}");
        e.handle(up(1, 860.0, 450.0, 32));
        assert!(e.sequence.is_none());
    }

    #[test]
    fn tap_background_emits_tap() {
        let mut e = engine();
        e.handle(down(1, 800.0, 450.0, 0, Target::Background));
        let o = e.handle(up(1, 800.0, 450.0, 120));
        let map = GestureMap::default();
        let a = o
            .actions
            .iter()
            .find_map(|a| match a {
                Action::Gesture(g) => Some(g.clone()),
                _ => None,
            })
            .unwrap();
        assert_eq!(a.kind, GestureKind::Tap);
        assert_eq!(map.action_for(&a), Some(GestureAction::ClearSelection));
    }

    #[test]
    fn content_touch_is_passed_and_never_stolen() {
        let node = NodeId(9);
        let mut e = engine();
        let o = e.handle(down(1, 800.0, 450.0, 0, Target::WindowContent { node }));
        assert!(!o.consumed);
        assert!(matches!(
            o.actions[0],
            Action::TouchPass {
                phase: TouchPhase::Down,
                ..
            }
        ));
        let o = e.handle(mv(1, 850.0, 500.0, 16));
        assert!(!o.consumed);
        let o = e.handle(up(1, 850.0, 500.0, 100));
        assert!(o.actions.iter().any(|a| matches!(
            a,
            Action::TouchPass {
                phase: TouchPhase::Up,
                ..
            }
        )));
        assert!(e.sequence.is_none());
    }

    #[test]
    fn two_finger_background_pans_and_pinches() {
        let mut e = engine();
        e.handle(down(1, 700.0, 450.0, 0, Target::Background));
        e.handle(down(2, 900.0, 450.0, 10, Target::Background));
        let _claim = e.handle(mv(1, 720.0, 450.0, 16));
        let o = e.handle(mv(1, 760.0, 450.0, 20));
        assert!(
            o.actions
                .iter()
                .any(|a| matches!(a, Action::CameraPan { .. })),
            "{o:?}"
        );
        let o = e.handle(mv(2, 1020.0, 450.0, 24));
        assert!(
            o.actions
                .iter()
                .any(|a| matches!(a, Action::CameraDolly { .. })),
            "{o:?}"
        );
        let o = e.handle(up(1, 760.0, 450.0, 40));
        assert!(!o.consumed || o.actions.iter().any(|a| matches!(a, Action::Gesture(_))));
        let o = e.handle(up(2, 1020.0, 450.0, 50));
        assert!(o.actions.iter().any(|a| matches!(a, Action::Gesture(_))));
    }

    #[test]
    fn three_finger_tap_maps_to_overview() {
        let mut e = engine();
        for id in 1..=3 {
            e.handle(down(
                id,
                700.0 + id as f32 * 50.0,
                450.0,
                id,
                Target::Background,
            ));
        }
        let mut out = InputOutcome::none();
        for id in 1..=3 {
            out.extend(e.handle(up(id, 700.0 + id as f32 * 50.0, 450.0, 100 + id)));
        }
        let g = out
            .actions
            .iter()
            .find_map(|a| match a {
                Action::Gesture(g) => Some(g),
                _ => None,
            })
            .unwrap();
        assert_eq!(g.fingers, 3);
        assert_eq!(g.kind, GestureKind::Tap);
        assert_eq!(
            GestureMap::default().action_for(g),
            Some(GestureAction::Overview)
        );
    }

    #[test]
    fn four_finger_tap_maps_to_mode_toggle() {
        let mut e = engine();
        for id in 1..=4 {
            e.handle(down(
                id,
                500.0 + id as f32 * 80.0,
                450.0,
                id,
                Target::Background,
            ));
        }
        let mut out = InputOutcome::none();
        for id in 1..=4 {
            out.extend(e.handle(up(id, 500.0 + id as f32 * 80.0, 450.0, 100 + id)));
        }
        let g = out
            .actions
            .iter()
            .find_map(|a| match a {
                Action::Gesture(g) => Some(g),
                _ => None,
            })
            .unwrap();
        assert_eq!(g.fingers, 4);
        assert_eq!(
            GestureMap::default().action_for(g),
            Some(GestureAction::ToggleMode)
        );
    }

    #[test]
    fn long_press_fires_once() {
        let mut e = engine();
        e.handle(down(
            1,
            800.0,
            450.0,
            0,
            Target::WindowChrome { node: NodeId(2) },
        ));
        let o = e.handle(InputEvent::Tick { time_ms: 600 });
        assert_eq!(o.actions.len(), 1);
        let o2 = e.handle(InputEvent::Tick { time_ms: 700 });
        assert!(o2.actions.is_empty());
        e.handle(up(1, 800.0, 450.0, 800));
    }

    #[test]
    fn edge_swipe_is_recognized() {
        let mut e = engine();
        e.handle(down(1, 5.0, 450.0, 0, Target::Background));
        let o = e.handle(mv(1, 100.0, 450.0, 40));
        assert!(
            o.actions.iter().any(|a| matches!(
                a,
                Action::EdgeSwipeUpdate {
                    edge: Edge::Left,
                    ..
                }
            )),
            "{o:?}"
        );
        let out = e.handle(up(1, 120.0, 450.0, 80));
        let g = out
            .actions
            .iter()
            .find_map(|a| match a {
                Action::Gesture(g) => Some(g),
                _ => None,
            })
            .unwrap();
        assert_eq!(g.kind, GestureKind::EdgeSwipe);
        assert_eq!(g.edge, Some(Edge::Left));
    }

    #[test]
    fn double_tap_detected() {
        let mut e = engine();
        e.handle(down(1, 800.0, 450.0, 0, Target::Background));
        e.handle(up(1, 800.0, 450.0, 80));
        e.handle(down(1, 802.0, 451.0, 200, Target::Background));
        let o = e.handle(up(1, 802.0, 451.0, 260));
        let kind = o.actions.iter().find_map(|a| match a {
            Action::Gesture(g) => Some(g.kind),
            _ => None,
        });
        assert_eq!(kind, Some(GestureKind::DoubleTap));
    }

    #[test]
    fn chrome_drag_never_orbits() {
        let mut e = engine();
        let node = NodeId(3);
        e.handle(down(1, 800.0, 450.0, 0, Target::WindowChrome { node }));
        let _begin = e.handle(mv(1, 850.0, 500.0, 20));
        let o = e.handle(mv(1, 860.0, 510.0, 24));
        assert!(!has_camera(&o.actions));
        assert!(o
            .actions
            .iter()
            .any(|a| matches!(a, Action::WindowDragUpdate { .. })));
    }

    #[test]
    fn manipulate_mode_drag_does_not_orbit() {
        let mut e = engine();
        e.mode = InteractionMode::Manipulate;
        e.selected = Some(NodeId(1));
        e.handle(down(1, 800.0, 450.0, 0, Target::Background));
        let o = e.handle(mv(1, 900.0, 450.0, 20));
        assert!(!has_camera(&o.actions));
        assert!(matches!(o.actions[0], Action::SelectionDragBegin { .. }));
    }

    fn mouse(button: PointerButton, pressed: bool, x: f32, y: f32, target: Target) -> InputEvent {
        InputEvent::PointerButton {
            pos: Vec2::new(x, y),
            button,
            pressed,
            time_ms: 0,
            target,
        }
    }

    fn motion(x: f32, y: f32) -> InputEvent {
        InputEvent::PointerMotion {
            pos: Vec2::new(x, y),
            time_ms: 16,
            pressure: 1.0,
        }
    }

    #[test]
    fn blender_middle_drag_orbits_shift_pans_ctrl_dollies() {
        let mut e = engine();
        e.handle(mouse(
            PointerButton::Middle,
            true,
            800.0,
            450.0,
            Target::Background,
        ));
        let o = e.handle(motion(830.0, 460.0));
        assert!(
            o.actions
                .iter()
                .any(|a| matches!(a, Action::CameraOrbit { .. })),
            "{o:?}"
        );
        e.handle(mouse(
            PointerButton::Middle,
            false,
            830.0,
            460.0,
            Target::Background,
        ));

        let mut e = engine();
        e.modifiers.shift = true;
        e.handle(mouse(
            PointerButton::Middle,
            true,
            800.0,
            450.0,
            Target::Background,
        ));
        let o = e.handle(motion(830.0, 460.0));
        assert!(
            o.actions
                .iter()
                .any(|a| matches!(a, Action::CameraPan { .. })),
            "{o:?}"
        );
        assert!(!o
            .actions
            .iter()
            .any(|a| matches!(a, Action::CameraOrbit { .. })));

        let mut e = engine();
        e.modifiers.ctrl = true;
        e.handle(mouse(
            PointerButton::Middle,
            true,
            800.0,
            450.0,
            Target::Background,
        ));
        let o = e.handle(motion(800.0, 500.0));
        assert!(
            o.actions
                .iter()
                .any(|a| matches!(a, Action::CameraDolly { .. })),
            "{o:?}"
        );
    }

    #[test]
    fn left_click_without_drag_emits_pointer_click() {
        let mut e = engine();
        e.handle(mouse(
            PointerButton::Left,
            true,
            800.0,
            450.0,
            Target::Background,
        ));
        let o = e.handle(mouse(
            PointerButton::Left,
            false,
            800.0,
            450.0,
            Target::Background,
        ));
        assert!(
            o.actions
                .iter()
                .any(|a| matches!(a, Action::PointerClick { .. })),
            "{o:?}"
        );
    }

    #[test]
    fn middle_navigation_works_over_content_without_passing() {
        let node = NodeId(7);
        let mut e = engine();
        let o = e.handle(mouse(
            PointerButton::Middle,
            true,
            800.0,
            450.0,
            Target::WindowContent { node },
        ));
        assert!(o.actions.is_empty());
        let o = e.handle(motion(840.0, 450.0));
        assert!(
            o.actions
                .iter()
                .any(|a| matches!(a, Action::CameraOrbit { .. })),
            "{o:?}"
        );
        assert!(!o
            .actions
            .iter()
            .any(|a| matches!(a, Action::PointerPass { .. })));
    }

    #[test]
    fn wheel_zooms_and_shift_wheel_pans() {
        let mut e = engine();
        let wheel = |y: f32| InputEvent::PointerAxis {
            pos: Vec2::new(800.0, 450.0),
            delta: Vec2::new(0.0, y),
            source: AxisSource::Wheel,
            time_ms: 0,
        };
        let o = e.handle(wheel(1.0));
        assert!(
            o.actions
                .iter()
                .any(|a| matches!(a, Action::CameraDolly { .. })),
            "{o:?}"
        );
        e.modifiers.shift = true;
        let o = e.handle(wheel(1.0));
        assert!(
            o.actions
                .iter()
                .any(|a| matches!(a, Action::CameraPan { .. })),
            "{o:?}"
        );
    }

    #[test]
    fn mouse_background_drag_orbits_and_content_passes() {
        let mut e = engine();
        let node = NodeId(4);
        let o = e.handle(InputEvent::PointerButton {
            pos: Vec2::new(800.0, 450.0),
            button: PointerButton::Left,
            pressed: true,
            time_ms: 0,
            target: Target::Background,
        });
        assert!(!o.consumed);
        let o = e.handle(InputEvent::PointerMotion {
            pos: Vec2::new(840.0, 450.0),
            time_ms: 16,
            pressure: 1.0,
        });
        assert!(has_camera(&o.actions));
        e.handle(InputEvent::PointerButton {
            pos: Vec2::new(840.0, 450.0),
            button: PointerButton::Left,
            pressed: false,
            time_ms: 32,
            target: Target::Background,
        });
        let o = e.handle(InputEvent::PointerButton {
            pos: Vec2::new(800.0, 450.0),
            button: PointerButton::Left,
            pressed: true,
            time_ms: 50,
            target: Target::WindowContent { node },
        });
        assert!(!o.consumed);
        assert!(matches!(o.actions[0], Action::PointerPass { .. }));
    }
}
