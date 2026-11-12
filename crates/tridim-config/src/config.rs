//! KDL configuration model, strict parser, validation and hot reload.
//!
//! The grammar is deliberately close to the compositor's domain instead of
//! being a generic serialisation of Rust structs. Unknown keys are errors, not
//! warnings: a silently ignored gesture or camera setting is worse than a
//! visible startup error. Every diagnostic carries a 1-based line and column
//! and the rejected config never replaces the running one.

use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::{Path, PathBuf};

use kdl::{KdlDocument, KdlNode};
use serde::{Deserialize, Serialize};
use thiserror::Error;

use tridim_core::input::{GestureAction, GestureArea, GestureBinding, GestureKind, GestureMap};
use tridim_core::layout::{
    ArcWallLayout, Facing, FocusContextLayout, GridLayout, Layout, RingLayout, StackLayout,
};
use tridim_core::scene::{Anchor, Billboard};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Severity {
    Error,
    Warning,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Diagnostic {
    pub severity: Severity,
    /// 1-based.
    pub line: usize,
    /// 1-based, counted in Unicode scalar values.
    pub column: usize,
    pub message: String,
    /// Optional offboarding hint.
    pub help: Option<String>,
}

impl std::fmt::Display for Diagnostic {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(
            f,
            "{}:{}:{}: {}",
            self.severity_str(),
            self.line,
            self.column,
            self.message
        )?;
        if let Some(help) = &self.help {
            write!(f, " (help: {help})")?;
        }
        Ok(())
    }
}

impl Diagnostic {
    fn severity_str(&self) -> &'static str {
        match self.severity {
            Severity::Error => "error",
            Severity::Warning => "warning",
        }
    }
}

#[derive(Debug, Error)]
#[error("configuration rejected with {} diagnostic(s)", .diagnostics.len())]
pub struct ConfigError {
    pub diagnostics: Vec<Diagnostic>,
}

impl ConfigError {
    pub fn new(diagnostics: Vec<Diagnostic>) -> Self {
        Self { diagnostics }
    }

    pub fn messages(&self) -> impl Iterator<Item = String> + '_ {
        self.diagnostics.iter().map(|d| d.to_string())
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct GeneralConfig {
    pub workspace_count: u32,
    pub startup_layout: String,
    pub animations: bool,
    pub animation_duration_ms: u64,
    pub default_window_height: f32,
    pub theme: String,
}

impl Default for GeneralConfig {
    fn default() -> Self {
        Self {
            workspace_count: 4,
            startup_layout: "arc-wall".into(),
            animations: true,
            animation_duration_ms: 260,
            default_window_height: 1.0,
            theme: "tridim-dark".into(),
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TwistMode {
    Roll,
    Orbit,
    Disabled,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct CameraConfig {
    pub fov_deg: f32,
    pub distance: f32,
    pub pitch_deg: f32,
    pub min_distance: f32,
    pub max_distance: f32,
    pub inertia: bool,
    pub damping: f32,
    pub overview_margin: f32,
    pub fly_duration_ms: u64,
    /// Two-finger twist on the background. Roll is the default because it is
    /// unambiguous; orbit is available for Blender-style trackpad users.
    pub twist: TwistMode,
}

impl Default for CameraConfig {
    fn default() -> Self {
        Self {
            fov_deg: 50.0,
            distance: 3.4,
            pitch_deg: 16.0,
            min_distance: 0.35,
            max_distance: 30.0,
            inertia: true,
            damping: 9.0,
            overview_margin: 1.25,
            fly_duration_ms: 320,
            twist: TwistMode::Roll,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct TouchConfig {
    pub edge_width_px: f32,
    pub tap_timeout_ms: u64,
    pub double_tap_ms: u64,
    pub long_press_ms: u64,
    pub slop_px: f32,
    pub multi_slop_px: f32,
    pub min_target_px: f32,
    pub palm_rejection_mm: f32,
    pub reserve_multitouch: bool,
}

impl Default for TouchConfig {
    fn default() -> Self {
        Self {
            edge_width_px: 26.0,
            tap_timeout_ms: 500,
            double_tap_ms: 300,
            long_press_ms: 550,
            slop_px: 8.0,
            multi_slop_px: 14.0,
            min_target_px: 44.0,
            palm_rejection_mm: 25.0,
            reserve_multitouch: true,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct MouseConfig {
    pub orbit_sensitivity: f32,
    pub wheel_zoom: f32,
    pub natural_scroll: bool,
}

impl Default for MouseConfig {
    fn default() -> Self {
        Self {
            orbit_sensitivity: 0.006,
            wheel_zoom: 0.12,
            natural_scroll: true,
        }
    }
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct InputConfig {
    pub touch: TouchConfig,
    pub mouse: MouseConfig,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct KeyboardConfig {
    /// Modifier used for the temporary navigate layer: holding it makes even a
    /// drag on a window or gizmo rotate the camera.
    pub navigate_mod: String,
    pub toggle_mode_binding: String,
    pub overview_binding: String,
    pub focus_next_binding: String,
    pub focus_prev_binding: String,
    pub close_binding: String,
    pub launcher_binding: String,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct WindowRule {
    pub name: String,
    pub app_id: Option<String>,
    pub title: Option<String>,
    pub role: Option<String>,
    pub layout: Option<String>,
    pub billboard: Option<Billboard>,
    pub anchor: Option<Anchor>,
    pub position: Option<[f32; 3]>,
    pub height: Option<f32>,
    pub opacity: Option<f32>,
    pub z_priority: Option<i32>,
    pub workspace: Option<u32>,
    pub pinned: bool,
    /// Name of a script with `fn matches(app_id, title, role) -> bool`.
    pub script: Option<String>,
}

impl WindowRule {
    pub fn matches(&self, app_id: &str, title: &str, role: &str) -> bool {
        glob_matches(self.app_id.as_deref(), app_id)
            && glob_matches(self.title.as_deref(), title)
            && glob_matches(self.role.as_deref(), role)
    }
}

fn glob_matches(pattern: Option<&str>, value: &str) -> bool {
    let Some(pattern) = pattern else {
        return true;
    };
    if pattern == "*" || pattern == value {
        return true;
    }
    if let Some(prefix) = pattern.strip_suffix('*') {
        return value.starts_with(prefix);
    }
    if let Some(suffix) = pattern.strip_prefix('*') {
        return value.ends_with(suffix);
    }
    false
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct ScriptConfig {
    pub path: String,
    pub function: String,
    /// Scripts run in-process in a Rhai sandbox. Kept explicit because a
    /// trusted config can opt into larger operation budgets.
    pub max_operations: u64,
}

impl Default for ScriptConfig {
    fn default() -> Self {
        Self {
            path: String::new(),
            function: "matches".into(),
            max_operations: 100_000,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct ShaderConfig {
    pub path: String,
    pub stage: String,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PanelMode {
    Flat,
    Arc,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct PanelConfig {
    pub mode: PanelMode,
    pub radius: f32,
    pub width: f32,
    pub height: f32,
    pub distance: f32,
    pub touch_target_px: f32,
}

impl Default for PanelConfig {
    fn default() -> Self {
        Self {
            mode: PanelMode::Arc,
            radius: 2.6,
            width: 1.9,
            height: 0.16,
            distance: 1.2,
            touch_target_px: 44.0,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct NotificationConfig {
    pub billboard: bool,
    pub distance: f32,
    pub max_visible: u32,
    pub timeout_ms: u64,
}

impl Default for NotificationConfig {
    fn default() -> Self {
        Self {
            billboard: true,
            distance: 1.5,
            max_visible: 4,
            timeout_ms: 6000,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct LauncherConfig {
    pub columns: u32,
    pub distance: f32,
    pub icon_size: f32,
    pub touch_target_px: f32,
}

impl Default for LauncherConfig {
    fn default() -> Self {
        Self {
            columns: 5,
            distance: 1.8,
            icon_size: 0.22,
            touch_target_px: 48.0,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct WallpaperConfig {
    /// `"2d"` or `"skybox"`.
    pub kind: String,
    pub path: Option<String>,
    pub colour: [f32; 3],
}

impl Default for WallpaperConfig {
    fn default() -> Self {
        Self {
            kind: "skybox".into(),
            path: None,
            colour: [0.035, 0.045, 0.075],
        }
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct DeConfig {
    pub panel: PanelConfig,
    pub notifications: NotificationConfig,
    pub launcher: LauncherConfig,
    pub wallpaper: WallpaperConfig,
    pub lock_on_suspend: bool,
}

impl Default for DeConfig {
    fn default() -> Self {
        Self {
            panel: PanelConfig::default(),
            notifications: NotificationConfig::default(),
            launcher: LauncherConfig::default(),
            wallpaper: WallpaperConfig::default(),
            lock_on_suspend: true,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Config {
    pub general: GeneralConfig,
    pub camera: CameraConfig,
    pub input: InputConfig,
    pub keyboard: KeyboardConfig,
    pub layouts: BTreeMap<String, Layout>,
    pub rules: Vec<WindowRule>,
    pub gestures: Vec<GestureBinding>,
    pub scripts: BTreeMap<String, ScriptConfig>,
    pub shaders: BTreeMap<String, ShaderConfig>,
    pub de: DeConfig,
}

impl Default for Config {
    fn default() -> Self {
        let mut layouts = BTreeMap::new();
        layouts.insert("arc-wall".into(), Layout::ArcWall(ArcWallLayout::default()));
        layouts.insert("grid".into(), Layout::Grid(GridLayout::default()));
        layouts.insert("ring".into(), Layout::Ring(RingLayout::default()));
        layouts.insert("stack".into(), Layout::Stack(StackLayout::default()));
        layouts.insert(
            "focus".into(),
            Layout::FocusContext(FocusContextLayout::default()),
        );
        Self {
            general: GeneralConfig::default(),
            camera: CameraConfig::default(),
            input: InputConfig::default(),
            keyboard: KeyboardConfig {
                navigate_mod: "Super".into(),
                toggle_mode_binding: "Super+Space".into(),
                overview_binding: "Super+Tab".into(),
                focus_next_binding: "Super+Right".into(),
                focus_prev_binding: "Super+Left".into(),
                close_binding: "Super+Q".into(),
                launcher_binding: "Super+D".into(),
            },
            layouts,
            rules: Vec::new(),
            gestures: default_gesture_bindings(),
            scripts: BTreeMap::new(),
            shaders: BTreeMap::new(),
            de: DeConfig::default(),
        }
    }
}

impl Config {
    pub fn gesture_map(&self) -> GestureMap {
        GestureMap {
            bindings: self.gestures.clone(),
        }
    }

    pub fn layout_named(&self, name: &str) -> Option<&Layout> {
        self.layouts.get(name)
    }

    /// First matching rule. Script predicates are evaluated by the caller;
    /// rules with a `script` set are skipped until `script_matches` is true.
    pub fn matching_rule(&self, app_id: &str, title: &str, role: &str) -> Option<&WindowRule> {
        self.rules
            .iter()
            .find(|r| r.script.is_none() && r.matches(app_id, title, role))
    }
}

fn default_gesture_bindings() -> Vec<GestureBinding> {
    use GestureAction as A;
    use GestureArea as R;
    use GestureKind as K;
    vec![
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
    ]
}

// ---------------------------------------------------------------------------
// Parser

struct Ctx<'a> {
    source: &'a str,
    diagnostics: Vec<Diagnostic>,
}

impl<'a> Ctx<'a> {
    fn new(source: &'a str) -> Self {
        Self {
            source,
            diagnostics: Vec::new(),
        }
    }

    fn error_at(&mut self, offset: usize, message: impl Into<String>) {
        let (line, column) = line_col(self.source, offset);
        self.diagnostics.push(Diagnostic {
            severity: Severity::Error,
            line,
            column,
            message: message.into(),
            help: None,
        });
    }

    fn error(&mut self, node: &KdlNode, message: impl Into<String>) {
        self.error_at(node.span().offset(), message);
    }

    fn error_help(&mut self, node: &KdlNode, message: impl Into<String>, help: impl Into<String>) {
        let (line, column) = line_col(self.source, node.span().offset());
        self.diagnostics.push(Diagnostic {
            severity: Severity::Error,
            line,
            column,
            message: message.into(),
            help: Some(help.into()),
        });
    }

    fn finish(self) -> Result<(), ConfigError> {
        if self.diagnostics.is_empty() {
            Ok(())
        } else {
            Err(ConfigError::new(self.diagnostics))
        }
    }
}

fn line_col(source: &str, offset: usize) -> (usize, usize) {
    let mut line = 1;
    let mut column = 1;
    for (i, ch) in source.chars().enumerate() {
        if i >= offset {
            break;
        }
        if ch == '\n' {
            line += 1;
            column = 1;
        } else {
            column += 1;
        }
    }
    (line, column)
}

fn prop<'a>(node: &'a KdlNode, name: &str) -> Option<&'a kdl::KdlValue> {
    node.entries()
        .iter()
        .find(|e| e.name().map(|n| n.value()) == Some(name))
        .map(|e| e.value())
}

fn positional(node: &KdlNode, index: usize) -> Option<&kdl::KdlValue> {
    node.entries()
        .iter()
        .filter(|e| e.name().is_none())
        .nth(index)
        .map(|e| e.value())
}

fn entry_offset(node: &KdlNode, name: Option<&str>) -> usize {
    node.entries()
        .iter()
        .find(|e| e.name().map(|n| n.value()) == name)
        .map(|e| e.span().offset())
        .unwrap_or_else(|| node.span().offset())
}

fn opt_string(ctx: &mut Ctx, node: &KdlNode, name: &str) -> Option<String> {
    match prop(node, name) {
        Some(v) => match v.as_string() {
            Some(s) => Some(s.to_string()),
            None => {
                ctx.error_at(
                    entry_offset(node, Some(name)),
                    format!("`{name}` must be a string"),
                );
                None
            }
        },
        None => None,
    }
}

fn opt_f32(ctx: &mut Ctx, node: &KdlNode, name: &str) -> Option<f32> {
    match prop(node, name) {
        Some(v) => number(v).map(|n| n as f32).or_else(|| {
            ctx.error_at(
                entry_offset(node, Some(name)),
                format!("`{name}` must be a number"),
            );
            None
        }),
        None => None,
    }
}

fn opt_u32(ctx: &mut Ctx, node: &KdlNode, name: &str) -> Option<u32> {
    match prop(node, name) {
        Some(v) => number(v)
            .filter(|n| *n >= 0.0)
            .map(|n| n as u32)
            .or_else(|| {
                ctx.error_at(
                    entry_offset(node, Some(name)),
                    format!("`{name}` must be a non-negative integer"),
                );
                None
            }),
        None => None,
    }
}

fn opt_u64(ctx: &mut Ctx, node: &KdlNode, name: &str) -> Option<u64> {
    match prop(node, name) {
        Some(v) => number(v)
            .filter(|n| *n >= 0.0)
            .map(|n| n as u64)
            .or_else(|| {
                ctx.error_at(
                    entry_offset(node, Some(name)),
                    format!("`{name}` must be a non-negative integer"),
                );
                None
            }),
        None => None,
    }
}

fn opt_bool(ctx: &mut Ctx, node: &KdlNode, name: &str) -> Option<bool> {
    match prop(node, name) {
        Some(v) => match v.as_bool() {
            Some(b) => Some(b),
            None => {
                ctx.error_at(
                    entry_offset(node, Some(name)),
                    format!("`{name}` must be a boolean"),
                );
                None
            }
        },
        None => None,
    }
}

fn number(v: &kdl::KdlValue) -> Option<f64> {
    v.as_float().or_else(|| v.as_integer().map(|i| i as f64))
}

fn check_entries(ctx: &mut Ctx, node: &KdlNode, allowed: &[&str], positional_allowed: usize) {
    let positional_count = node.entries().iter().filter(|e| e.name().is_none()).count();
    if positional_count != positional_allowed {
        ctx.error(
            node,
            format!(
                "`{}` expects {positional_allowed} positional argument(s), got {positional_count}",
                node.name().value()
            ),
        );
    }
    for entry in node.entries() {
        if let Some(name) = entry.name() {
            if !allowed.contains(&name.value()) {
                ctx.error_at(
                    entry.span().offset(),
                    format!("unknown setting `{}`", name.value()),
                );
            }
        }
    }
}

fn block_of<'a>(ctx: &mut Ctx, node: &'a KdlNode) -> Option<&'a KdlDocument> {
    match node.children() {
        Some(doc) => Some(doc),
        None => {
            ctx.error(node, format!("`{}` requires a block", node.name().value()));
            None
        }
    }
}

fn parse_vec3_args(ctx: &mut Ctx, node: &KdlNode) -> Option<[f32; 3]> {
    let values: Vec<f32> = node
        .entries()
        .iter()
        .filter(|e| e.name().is_none())
        .filter_map(|e| number(e.value()).map(|n| n as f32))
        .collect();
    if values.len() == 3 {
        Some([values[0], values[1], values[2]])
    } else {
        ctx.error(node, "expected three positional numbers");
        None
    }
}

fn parse_config_document(source: &str) -> Result<Config, ConfigError> {
    let doc = match KdlDocument::parse(source) {
        Ok(d) => d,
        Err(e) => {
            let mut ctx = Ctx::new(source);
            for d in &e.diagnostics {
                let msg = d
                    .message
                    .clone()
                    .or_else(|| d.label.clone())
                    .unwrap_or_else(|| "invalid KDL".into());
                let offset = d.span.offset();
                let (line, column) = line_col(source, offset);
                ctx.diagnostics.push(Diagnostic {
                    severity: Severity::Error,
                    line,
                    column,
                    message: msg,
                    help: d.help.clone(),
                });
            }
            if ctx.diagnostics.is_empty() {
                ctx.error_at(0, format!("KDL parse error: {e}"));
            }
            return Err(ConfigError::new(ctx.diagnostics));
        }
    };
    let mut ctx = Ctx::new(source);
    let mut cfg = Config::default();
    let mut layout_names = BTreeSet::new();
    let mut rule_names = BTreeSet::new();
    let mut script_names = BTreeSet::new();
    let mut shader_names = BTreeSet::new();
    let mut seen_sections = BTreeSet::new();

    // Default layout set is replaced if the file declares layouts.
    cfg.layouts.clear();
    cfg.rules.clear();
    cfg.gestures.clear();
    cfg.scripts.clear();
    cfg.shaders.clear();

    for node in doc.nodes() {
        match node.name().value() {
            "general" => {
                if !seen_sections.insert("general") {
                    ctx.error(node, "duplicate `general` section");
                }
                parse_general(&mut ctx, node, &mut cfg);
            }
            "camera" => {
                if !seen_sections.insert("camera") {
                    ctx.error(node, "duplicate `camera` section");
                }
                parse_camera(&mut ctx, node, &mut cfg);
            }
            "input" => {
                if !seen_sections.insert("input") {
                    ctx.error(node, "duplicate `input` section");
                }
                parse_input(&mut ctx, node, &mut cfg);
            }
            "keyboard" => {
                if !seen_sections.insert("keyboard") {
                    ctx.error(node, "duplicate `keyboard` section");
                }
                parse_keyboard(&mut ctx, node, &mut cfg);
            }
            "layout" => {
                if let Some(name) = positional(node, 0).and_then(|v| v.as_string()) {
                    if !layout_names.insert(name.to_string()) {
                        ctx.error(node, format!("duplicate layout name `{name}`"));
                    } else if let Some(layout) = parse_layout(&mut ctx, node) {
                        cfg.layouts.insert(name.to_string(), layout);
                    }
                } else {
                    ctx.error(node, "`layout` requires a name string");
                }
            }
            "rule" => {
                if let Some(name) = positional(node, 0).and_then(|v| v.as_string()) {
                    if !rule_names.insert(name.to_string()) {
                        ctx.error(node, format!("duplicate rule name `{name}`"));
                    } else if let Some(rule) = parse_rule(&mut ctx, node, name) {
                        cfg.rules.push(rule);
                    }
                } else {
                    ctx.error(node, "`rule` requires a name string");
                }
            }
            "gesture" => {
                if let Some(binding) = parse_gesture(&mut ctx, node) {
                    cfg.gestures.push(binding);
                }
            }
            "script" => {
                if let Some(name) = positional(node, 0).and_then(|v| v.as_string()) {
                    if !script_names.insert(name.to_string()) {
                        ctx.error(node, format!("duplicate script name `{name}`"));
                    } else if let Some(script) = parse_script(&mut ctx, node) {
                        cfg.scripts.insert(name.to_string(), script);
                    }
                } else {
                    ctx.error(node, "`script` requires a name string");
                }
            }
            "shader" => {
                if let Some(name) = positional(node, 0).and_then(|v| v.as_string()) {
                    if !shader_names.insert(name.to_string()) {
                        ctx.error(node, format!("duplicate shader name `{name}`"));
                    } else if let Some(shader) = parse_shader(&mut ctx, node) {
                        cfg.shaders.insert(name.to_string(), shader);
                    }
                } else {
                    ctx.error(node, "`shader` requires a name string");
                }
            }
            "de" => {
                if !seen_sections.insert("de") {
                    ctx.error(node, "duplicate `de` section");
                }
                parse_de(&mut ctx, node, &mut cfg);
            }
            other => {
                ctx.error_help(
                    node,
                    format!("unknown top-level section `{other}`"),
                    "known sections: general, camera, input, keyboard, layout, rule, gesture, script, shader, de",
                );
            }
        }
    }
    if cfg.layouts.is_empty() {
        cfg.layouts
            .insert("arc-wall".into(), Layout::ArcWall(ArcWallLayout::default()));
    }
    if cfg.gestures.is_empty() {
        cfg.gestures = default_gesture_bindings();
    }
    // Cross references.
    for rule in &cfg.rules {
        if let Some(layout) = &rule.layout {
            if !cfg.layouts.contains_key(layout) {
                ctx.error_at(
                    0,
                    format!("rule `{}` references unknown layout `{layout}`", rule.name),
                );
            }
        }
        if let Some(script) = &rule.script {
            if !cfg.scripts.contains_key(script) {
                ctx.error_at(
                    0,
                    format!("rule `{}` references unknown script `{script}`", rule.name),
                );
            }
        }
    }
    {
        let layout = cfg.general.startup_layout.clone();
        if !cfg.layouts.contains_key(&layout) {
            ctx.error_at(
                0,
                format!("general.startup-layout `{layout}` is not declared"),
            );
        }
    }
    ctx.finish()?;
    validate(&cfg)?;
    Ok(cfg)
}

fn parse_general(ctx: &mut Ctx, node: &KdlNode, cfg: &mut Config) {
    check_entries(ctx, node, &[], 0);
    let Some(children) = block_of(ctx, node) else {
        return;
    };
    for child in children.nodes() {
        match child.name().value() {
            "workspace-count" => {
                check_entries(ctx, child, &[], 1);
                if let Some(n) = positional(child, 0).and_then(number) {
                    cfg.general.workspace_count = n as u32;
                } else {
                    ctx.error(child, "workspace-count requires a number");
                }
            }
            "startup-layout" => {
                check_entries(ctx, child, &[], 1);
                if let Some(s) = positional(child, 0).and_then(|v| v.as_string()) {
                    cfg.general.startup_layout = s.into();
                } else {
                    ctx.error(child, "startup-layout requires a string");
                }
            }
            "animations" => {
                check_entries(ctx, child, &[], 1);
                if let Some(v) = positional(child, 0).and_then(|v| v.as_bool()) {
                    cfg.general.animations = v;
                } else {
                    ctx.error(child, "animations requires true or false");
                }
            }
            "animation-duration-ms" => {
                check_entries(ctx, child, &[], 1);
                if let Some(v) = positional(child, 0).and_then(number) {
                    cfg.general.animation_duration_ms = v.max(0.0) as u64;
                }
            }
            "default-window-height" => {
                check_entries(ctx, child, &[], 1);
                if let Some(v) = positional(child, 0).and_then(number) {
                    cfg.general.default_window_height = v as f32;
                }
            }
            "theme" => {
                check_entries(ctx, child, &[], 1);
                if let Some(s) = positional(child, 0).and_then(|v| v.as_string()) {
                    cfg.general.theme = s.into();
                }
            }
            other => ctx.error(child, format!("unknown general setting `{other}`")),
        }
    }
}

fn parse_camera(ctx: &mut Ctx, node: &KdlNode, cfg: &mut Config) {
    check_entries(ctx, node, &[], 0);
    let Some(children) = block_of(ctx, node) else {
        return;
    };
    for child in children.nodes() {
        let name = child.name().value();
        check_entries(ctx, child, &[], 1);
        let value = positional(child, 0);
        match name {
            "fov-deg" => {
                if let Some(v) = value.and_then(number) {
                    cfg.camera.fov_deg = v as f32;
                }
            }
            "distance" => {
                if let Some(v) = value.and_then(number) {
                    cfg.camera.distance = v as f32;
                }
            }
            "pitch-deg" => {
                if let Some(v) = value.and_then(number) {
                    cfg.camera.pitch_deg = v as f32;
                }
            }
            "min-distance" => {
                if let Some(v) = value.and_then(number) {
                    cfg.camera.min_distance = v as f32;
                }
            }
            "max-distance" => {
                if let Some(v) = value.and_then(number) {
                    cfg.camera.max_distance = v as f32;
                }
            }
            "inertia" => {
                if let Some(v) = value.and_then(|v| v.as_bool()) {
                    cfg.camera.inertia = v;
                }
            }
            "damping" => {
                if let Some(v) = value.and_then(number) {
                    cfg.camera.damping = v as f32;
                }
            }
            "overview-margin" => {
                if let Some(v) = value.and_then(number) {
                    cfg.camera.overview_margin = v as f32;
                }
            }
            "fly-duration-ms" => {
                if let Some(v) = value.and_then(number) {
                    cfg.camera.fly_duration_ms = v as u64;
                }
            }
            "twist" => {
                if let Some(v) = value.and_then(|v| v.as_string()) {
                    cfg.camera.twist = match v {
                        "roll" => TwistMode::Roll,
                        "orbit" => TwistMode::Orbit,
                        "disabled" => TwistMode::Disabled,
                        _ => {
                            ctx.error_help(
                                child,
                                format!("unknown twist mode `{v}`"),
                                "roll | orbit | disabled",
                            );
                            TwistMode::Roll
                        }
                    };
                }
            }
            other => ctx.error(child, format!("unknown camera setting `{other}`")),
        }
    }
}

fn parse_input(ctx: &mut Ctx, node: &KdlNode, cfg: &mut Config) {
    check_entries(ctx, node, &[], 0);
    let Some(children) = block_of(ctx, node) else {
        return;
    };
    for child in children.nodes() {
        match child.name().value() {
            "touch" => {
                check_entries(
                    ctx,
                    child,
                    &[
                        "edge-width-px",
                        "tap-timeout-ms",
                        "double-tap-ms",
                        "long-press-ms",
                        "slop-px",
                        "multi-slop-px",
                        "min-target-px",
                        "palm-rejection-mm",
                        "reserve-multitouch",
                    ],
                    0,
                );
                let Some(block) = block_of(ctx, child) else {
                    continue;
                };
                for e in block.nodes() {
                    let name = e.name().value();
                    check_entries(ctx, e, &[], 1);
                    let v = positional(e, 0);
                    match name {
                        "edge-width-px" => {
                            cfg.input.touch.edge_width_px =
                                v.and_then(number).unwrap_or(26.0) as f32
                        }
                        "tap-timeout-ms" => {
                            cfg.input.touch.tap_timeout_ms =
                                v.and_then(number).unwrap_or(500.0) as u64
                        }
                        "double-tap-ms" => {
                            cfg.input.touch.double_tap_ms =
                                v.and_then(number).unwrap_or(300.0) as u64
                        }
                        "long-press-ms" => {
                            cfg.input.touch.long_press_ms =
                                v.and_then(number).unwrap_or(550.0) as u64
                        }
                        "slop-px" => {
                            cfg.input.touch.slop_px = v.and_then(number).unwrap_or(8.0) as f32
                        }
                        "multi-slop-px" => {
                            cfg.input.touch.multi_slop_px =
                                v.and_then(number).unwrap_or(14.0) as f32
                        }
                        "min-target-px" => {
                            cfg.input.touch.min_target_px =
                                v.and_then(number).unwrap_or(44.0) as f32
                        }
                        "palm-rejection-mm" => {
                            cfg.input.touch.palm_rejection_mm =
                                v.and_then(number).unwrap_or(25.0) as f32
                        }
                        "reserve-multitouch" => {
                            cfg.input.touch.reserve_multitouch =
                                v.and_then(|v| v.as_bool()).unwrap_or(true)
                        }
                        other => ctx.error(e, format!("unknown touch setting `{other}`")),
                    }
                }
            }
            "mouse" => {
                check_entries(
                    ctx,
                    child,
                    &["orbit-sensitivity", "wheel-zoom", "natural-scroll"],
                    0,
                );
                let Some(block) = block_of(ctx, child) else {
                    continue;
                };
                for e in block.nodes() {
                    let name = e.name().value();
                    check_entries(ctx, e, &[], 1);
                    let v = positional(e, 0);
                    match name {
                        "orbit-sensitivity" => {
                            cfg.input.mouse.orbit_sensitivity =
                                v.and_then(number).unwrap_or(0.006) as f32
                        }
                        "wheel-zoom" => {
                            cfg.input.mouse.wheel_zoom = v.and_then(number).unwrap_or(0.12) as f32
                        }
                        "natural-scroll" => {
                            cfg.input.mouse.natural_scroll =
                                v.and_then(|v| v.as_bool()).unwrap_or(true)
                        }
                        other => ctx.error(e, format!("unknown mouse setting `{other}`")),
                    }
                }
            }
            other => ctx.error(child, format!("unknown input section `{other}`")),
        }
    }
}

fn parse_keyboard(ctx: &mut Ctx, node: &KdlNode, cfg: &mut Config) {
    check_entries(ctx, node, &[], 0);
    let Some(children) = block_of(ctx, node) else {
        return;
    };
    for child in children.nodes() {
        check_entries(ctx, child, &[], 1);
        let Some(v) = positional(child, 0).and_then(|v| v.as_string()) else {
            ctx.error(
                child,
                format!("`{}` requires a string", child.name().value()),
            );
            continue;
        };
        match child.name().value() {
            "navigate-mod" => cfg.keyboard.navigate_mod = v.into(),
            "toggle-mode" => cfg.keyboard.toggle_mode_binding = v.into(),
            "overview" => cfg.keyboard.overview_binding = v.into(),
            "focus-next" => cfg.keyboard.focus_next_binding = v.into(),
            "focus-prev" => cfg.keyboard.focus_prev_binding = v.into(),
            "close" => cfg.keyboard.close_binding = v.into(),
            "launcher" => cfg.keyboard.launcher_binding = v.into(),
            other => ctx.error(child, format!("unknown keyboard setting `{other}`")),
        }
    }
}

fn parse_layout(ctx: &mut Ctx, node: &KdlNode) -> Option<Layout> {
    check_entries(ctx, node, &[], 1);
    let children = block_of(ctx, node)?;
    let mut ty: Option<String> = None;
    for child in children.nodes() {
        if child.name().value() == "type" {
            ty = positional(child, 0)
                .and_then(|v| v.as_string())
                .map(str::to_string);
            break;
        }
    }
    let Some(ty) = ty else {
        ctx.error(
            node,
            "layout requires a `type` child (e.g. type \"arc-wall\")",
        );
        return None;
    };
    match ty.as_str() {
        "free" => Some(Layout::Free),
        "grid" => {
            let mut l = GridLayout::default();
            for child in children.nodes() {
                let name = child.name().value();
                if name == "type" {
                    continue;
                }
                match name {
                    "columns" => {
                        check_entries(ctx, child, &[], 1);
                        l.columns = positional(child, 0).and_then(number).unwrap_or(4.0) as usize;
                    }
                    "spacing" => {
                        check_entries(ctx, child, &[], 1);
                        l.spacing = positional(child, 0).and_then(number).unwrap_or(0.28) as f32;
                    }
                    "height" => {
                        check_entries(ctx, child, &[], 1);
                        l.height = positional(child, 0).and_then(number).unwrap_or(1.0) as f32;
                    }
                    "origin" => {
                        check_entries(ctx, child, &[], 3);
                        if let Some(v) = parse_vec3_args(ctx, child) {
                            l.origin = v.into();
                        }
                    }
                    other => ctx.error(child, format!("unknown grid setting `{other}`")),
                }
            }
            Some(Layout::Grid(l))
        }
        "arc-wall" => {
            let mut l = ArcWallLayout::default();
            for child in children.nodes() {
                let name = child.name().value();
                if name == "type" {
                    continue;
                }
                match name {
                    "centre" | "center" => {
                        check_entries(ctx, child, &[], 3);
                        if let Some(v) = parse_vec3_args(ctx, child) {
                            l.centre = v.into();
                        }
                    }
                    "radius" => {
                        check_entries(ctx, child, &[], 1);
                        l.radius = positional(child, 0).and_then(number).unwrap_or(3.0) as f32;
                    }
                    "start-deg" => {
                        check_entries(ctx, child, &[], 1);
                        l.start_deg = positional(child, 0).and_then(number).unwrap_or(-60.0) as f32;
                    }
                    "end-deg" => {
                        check_entries(ctx, child, &[], 1);
                        l.end_deg = positional(child, 0).and_then(number).unwrap_or(60.0) as f32;
                    }
                    "elevation" => {
                        check_entries(ctx, child, &[], 1);
                        l.elevation = positional(child, 0).and_then(number).unwrap_or(1.55) as f32;
                    }
                    "window-height" | "height" => {
                        check_entries(ctx, child, &[], 1);
                        l.height = positional(child, 0).and_then(number).unwrap_or(1.0) as f32;
                    }
                    "gap" => {
                        check_entries(ctx, child, &[], 1);
                        l.gap = positional(child, 0).and_then(number).unwrap_or(0.12) as f32;
                    }
                    "tilt-deg" => {
                        check_entries(ctx, child, &[], 1);
                        l.tilt_deg = positional(child, 0).and_then(number).unwrap_or(0.0) as f32;
                    }
                    "facing" => {
                        check_entries(ctx, child, &[], 1);
                        l.facing = parse_facing(ctx, child);
                    }
                    other => ctx.error(child, format!("unknown arc-wall setting `{other}`")),
                }
            }
            Some(Layout::ArcWall(l))
        }
        "ring" => {
            let mut l = RingLayout::default();
            for child in children.nodes() {
                let name = child.name().value();
                if name == "type" {
                    continue;
                }
                match name {
                    "centre" | "center" => {
                        check_entries(ctx, child, &[], 3);
                        if let Some(v) = parse_vec3_args(ctx, child) {
                            l.centre = v.into();
                        }
                    }
                    "radius" => {
                        check_entries(ctx, child, &[], 1);
                        l.radius = positional(child, 0).and_then(number).unwrap_or(4.0) as f32;
                    }
                    "elevation" => {
                        check_entries(ctx, child, &[], 1);
                        l.elevation = positional(child, 0).and_then(number).unwrap_or(1.55) as f32;
                    }
                    "window-height" | "height" => {
                        check_entries(ctx, child, &[], 1);
                        l.height = positional(child, 0).and_then(number).unwrap_or(1.0) as f32;
                    }
                    "gap" => {
                        check_entries(ctx, child, &[], 1);
                        l.gap = positional(child, 0).and_then(number).unwrap_or(0.1) as f32;
                    }
                    "phase-deg" => {
                        check_entries(ctx, child, &[], 1);
                        l.phase_deg = positional(child, 0).and_then(number).unwrap_or(0.0) as f32;
                    }
                    "facing" => {
                        check_entries(ctx, child, &[], 1);
                        l.facing = parse_facing(ctx, child);
                    }
                    other => ctx.error(child, format!("unknown ring setting `{other}`")),
                }
            }
            Some(Layout::Ring(l))
        }
        "stack" => {
            let mut l = StackLayout::default();
            for child in children.nodes() {
                let name = child.name().value();
                if name == "type" {
                    continue;
                }
                match name {
                    "origin" => {
                        check_entries(ctx, child, &[], 3);
                        if let Some(v) = parse_vec3_args(ctx, child) {
                            l.origin = v.into();
                        }
                    }
                    "height" => {
                        check_entries(ctx, child, &[], 1);
                        l.height = positional(child, 0).and_then(number).unwrap_or(1.0) as f32;
                    }
                    "offset-x" => {
                        check_entries(ctx, child, &[], 1);
                        l.offset_x = positional(child, 0).and_then(number).unwrap_or(0.16) as f32;
                    }
                    "offset-y" => {
                        check_entries(ctx, child, &[], 1);
                        l.offset_y = positional(child, 0).and_then(number).unwrap_or(0.1) as f32;
                    }
                    "offset-z" => {
                        check_entries(ctx, child, &[], 1);
                        l.offset_z = positional(child, 0).and_then(number).unwrap_or(-0.12) as f32;
                    }
                    "yaw-deg" => {
                        check_entries(ctx, child, &[], 1);
                        l.yaw_deg = positional(child, 0).and_then(number).unwrap_or(-6.0) as f32;
                    }
                    other => ctx.error(child, format!("unknown stack setting `{other}`")),
                }
            }
            Some(Layout::Stack(l))
        }
        "focus-context" => {
            let mut l = FocusContextLayout::default();
            for child in children.nodes() {
                let name = child.name().value();
                if name == "type" {
                    continue;
                }
                match name {
                    "origin" => {
                        check_entries(ctx, child, &[], 3);
                        if let Some(v) = parse_vec3_args(ctx, child) {
                            l.origin = v.into();
                        }
                    }
                    "height" => {
                        check_entries(ctx, child, &[], 1);
                        l.height = positional(child, 0).and_then(number).unwrap_or(1.0) as f32;
                    }
                    "spread" => {
                        check_entries(ctx, child, &[], 1);
                        l.spread = positional(child, 0).and_then(number).unwrap_or(1.25) as f32;
                    }
                    "depth" => {
                        check_entries(ctx, child, &[], 1);
                        l.depth = positional(child, 0).and_then(number).unwrap_or(0.75) as f32;
                    }
                    "scale-falloff" => {
                        check_entries(ctx, child, &[], 1);
                        l.scale_falloff =
                            positional(child, 0).and_then(number).unwrap_or(0.22) as f32;
                    }
                    other => ctx.error(child, format!("unknown focus-context setting `{other}`")),
                }
            }
            Some(Layout::FocusContext(l))
        }
        other => {
            ctx.error_help(
                node,
                format!("unknown layout type `{other}`"),
                "free | grid | arc-wall | ring | stack | focus-context",
            );
            None
        }
    }
}

fn parse_facing(ctx: &mut Ctx, node: &KdlNode) -> Facing {
    match positional(node, 0).and_then(|v| v.as_string()) {
        Some("inward") => Facing::Inward,
        Some("outward") => Facing::Outward,
        Some(other) => {
            ctx.error_help(
                node,
                format!("unknown facing `{other}`"),
                "inward | outward",
            );
            Facing::Inward
        }
        None => {
            ctx.error(node, "facing requires `inward` or `outward`");
            Facing::Inward
        }
    }
}

fn parse_rule(ctx: &mut Ctx, node: &KdlNode, name: &str) -> Option<WindowRule> {
    check_entries(ctx, node, &[], 1);
    let children = block_of(ctx, node)?;
    let mut rule = WindowRule {
        name: name.into(),
        app_id: None,
        title: None,
        role: None,
        layout: None,
        billboard: None,
        anchor: None,
        position: None,
        height: None,
        opacity: None,
        z_priority: None,
        workspace: None,
        pinned: false,
        script: None,
    };
    for child in children.nodes() {
        match child.name().value() {
            "match" => {
                check_entries(ctx, child, &["app-id", "title", "role"], 0);
                rule.app_id = opt_string(ctx, child, "app-id");
                rule.title = opt_string(ctx, child, "title");
                rule.role = opt_string(ctx, child, "role");
            }
            "layout" => {
                check_entries(ctx, child, &[], 1);
                rule.layout = positional(child, 0)
                    .and_then(|v| v.as_string())
                    .map(str::to_string);
            }
            "billboard" => {
                check_entries(ctx, child, &[], 1);
                rule.billboard = match positional(child, 0).and_then(|v| v.as_string()) {
                    Some("none") => Some(Billboard::None),
                    Some("face-camera" | "face_camera") => Some(Billboard::FaceCamera),
                    Some("cylindrical") => Some(Billboard::Cylindrical),
                    Some(other) => {
                        ctx.error_help(
                            child,
                            format!("unknown billboard mode `{other}`"),
                            "none | face-camera | cylindrical",
                        );
                        None
                    }
                    None => None,
                };
            }
            "anchor" => {
                check_entries(ctx, child, &[], 2);
                let vals: Vec<f32> = child
                    .entries()
                    .iter()
                    .filter(|e| e.name().is_none())
                    .filter_map(|e| number(e.value()).map(|n| n as f32))
                    .collect();
                if vals.len() == 2 {
                    match Anchor::new(vals[0], vals[1]) {
                        Ok(a) => rule.anchor = Some(a),
                        Err(e) => ctx.error(child, e.to_string()),
                    }
                } else {
                    ctx.error(child, "anchor requires two numbers in [0,1]");
                }
            }
            "position" => {
                check_entries(ctx, child, &[], 3);
                rule.position = parse_vec3_args(ctx, child);
            }
            "height" => {
                check_entries(ctx, child, &[], 1);
                rule.height = positional(child, 0).and_then(number).map(|n| n as f32);
            }
            "opacity" => {
                check_entries(ctx, child, &[], 1);
                rule.opacity = positional(child, 0).and_then(number).map(|n| n as f32);
            }
            "z-priority" => {
                check_entries(ctx, child, &[], 1);
                rule.z_priority = positional(child, 0).and_then(number).map(|n| n as i32);
            }
            "workspace" => {
                check_entries(ctx, child, &[], 1);
                rule.workspace = positional(child, 0).and_then(number).map(|n| n as u32);
            }
            "pinned" => {
                check_entries(ctx, child, &[], 1);
                rule.pinned = positional(child, 0)
                    .and_then(|v| v.as_bool())
                    .unwrap_or(false);
            }
            "script" => {
                check_entries(ctx, child, &[], 1);
                rule.script = positional(child, 0)
                    .and_then(|v| v.as_string())
                    .map(str::to_string);
            }
            other => ctx.error(child, format!("unknown rule setting `{other}`")),
        }
    }
    Some(rule)
}

fn parse_gesture(ctx: &mut Ctx, node: &KdlNode) -> Option<GestureBinding> {
    check_entries(ctx, node, &["area", "action", "enabled", "edge"], 2);
    let fingers = positional(node, 0).and_then(number)? as u8;
    let kind = match positional(node, 1).and_then(|v| v.as_string()) {
        Some("tap") => GestureKind::Tap,
        Some("double-tap") => GestureKind::DoubleTap,
        Some("long-press") => GestureKind::LongPress,
        Some("swipe") => GestureKind::Swipe,
        Some("edge-swipe") => GestureKind::EdgeSwipe,
        Some(other) => {
            ctx.error_help(
                node,
                format!("unknown gesture `{other}`"),
                "tap, double-tap, long-press, swipe, edge-swipe",
            );
            return None;
        }
        None => {
            ctx.error(node, "gesture requires a kind, e.g. `gesture 3 tap`");
            return None;
        }
    };
    if !(1..=5).contains(&fingers) {
        ctx.error(node, "gesture finger count must be between 1 and 5");
    }
    let area = match opt_string(ctx, node, "area").as_deref() {
        Some("background") => GestureArea::Background,
        Some("window") => GestureArea::Window,
        Some("shell") => GestureArea::Shell,
        Some("any") | None => GestureArea::Any,
        Some(other) => {
            ctx.error_help(
                node,
                format!("unknown gesture area `{other}`"),
                "background | window | shell | any",
            );
            GestureArea::Any
        }
    };
    let action = match opt_string(ctx, node, "action").as_deref() {
        Some(a) => parse_gesture_action(ctx, node, a)?,
        None => {
            ctx.error(node, "gesture requires `action=\"…\"`");
            return None;
        }
    };
    let enabled = opt_bool(ctx, node, "enabled").unwrap_or(true);
    Some(GestureBinding {
        kind,
        fingers,
        area,
        action,
        enabled,
    })
}

fn parse_gesture_action(ctx: &mut Ctx, node: &KdlNode, name: &str) -> Option<GestureAction> {
    let action = match name {
        "clear-selection" => GestureAction::ClearSelection,
        "open-gizmo" => GestureAction::OpenGizmo,
        "focus-window" => GestureAction::FocusWindow,
        "focus-next" => GestureAction::FocusNext,
        "focus-prev" => GestureAction::FocusPrev,
        "overview" => GestureAction::Overview,
        "toggle-mode" => GestureAction::ToggleMode,
        "workspace-next" => GestureAction::WorkspaceNext,
        "workspace-prev" => GestureAction::WorkspacePrev,
        "launcher" => GestureAction::Launcher,
        "notifications" => GestureAction::Notifications,
        "back" => GestureAction::Back,
        "undo" => GestureAction::Undo,
        "reset-camera" => GestureAction::ResetCamera,
        "context-menu" => GestureAction::ContextMenu,
        "shell-activate" => GestureAction::ShellActivate,
        other => {
            ctx.error_help(
                node,
                format!("unknown gesture action `{other}`"),
                "overview, toggle-mode, workspace-next, workspace-prev, launcher, notifications, undo, reset-camera, …",
            );
            return None;
        }
    };
    Some(action)
}

fn parse_script(ctx: &mut Ctx, node: &KdlNode) -> Option<ScriptConfig> {
    check_entries(ctx, node, &["path", "function", "max-operations"], 1);
    let path = match opt_string(ctx, node, "path") {
        Some(path) => path,
        None => {
            ctx.error(node, "script requires `path=\"…\"`");
            return None;
        }
    };
    let function = opt_string(ctx, node, "function").unwrap_or_else(|| "matches".into());
    let max_operations = opt_u64(ctx, node, "max-operations").unwrap_or(100_000);
    Some(ScriptConfig {
        path,
        function,
        max_operations,
    })
}

fn parse_shader(ctx: &mut Ctx, node: &KdlNode) -> Option<ShaderConfig> {
    check_entries(ctx, node, &["path", "stage"], 1);
    let path = match opt_string(ctx, node, "path") {
        Some(path) => path,
        None => {
            ctx.error(node, "shader requires `path=\"…\"`");
            return None;
        }
    };
    let stage = opt_string(ctx, node, "stage").unwrap_or_else(|| "fragment".into());
    Some(ShaderConfig { path, stage })
}

fn parse_de(ctx: &mut Ctx, node: &KdlNode, cfg: &mut Config) {
    check_entries(ctx, node, &[], 0);
    let Some(children) = block_of(ctx, node) else {
        return;
    };
    for child in children.nodes() {
        match child.name().value() {
            "panel" => {
                check_entries(
                    ctx,
                    child,
                    &[
                        "mode",
                        "radius",
                        "width",
                        "height",
                        "distance",
                        "touch-target-px",
                    ],
                    0,
                );
                if let Some(mode) = opt_string(ctx, child, "mode") {
                    cfg.de.panel.mode = match mode.as_str() {
                        "flat" => PanelMode::Flat,
                        "arc" => PanelMode::Arc,
                        _ => PanelMode::Arc,
                    };
                }
                cfg.de.panel.radius = opt_f32(ctx, child, "radius").unwrap_or(cfg.de.panel.radius);
                cfg.de.panel.width = opt_f32(ctx, child, "width").unwrap_or(cfg.de.panel.width);
                cfg.de.panel.height = opt_f32(ctx, child, "height").unwrap_or(cfg.de.panel.height);
                cfg.de.panel.distance =
                    opt_f32(ctx, child, "distance").unwrap_or(cfg.de.panel.distance);
                cfg.de.panel.touch_target_px =
                    opt_f32(ctx, child, "touch-target-px").unwrap_or(cfg.de.panel.touch_target_px);
            }
            "notifications" => {
                check_entries(
                    ctx,
                    child,
                    &["billboard", "distance", "max-visible", "timeout-ms"],
                    0,
                );
                cfg.de.notifications.billboard =
                    opt_bool(ctx, child, "billboard").unwrap_or(cfg.de.notifications.billboard);
                cfg.de.notifications.distance =
                    opt_f32(ctx, child, "distance").unwrap_or(cfg.de.notifications.distance);
                cfg.de.notifications.max_visible =
                    opt_u32(ctx, child, "max-visible").unwrap_or(cfg.de.notifications.max_visible);
                cfg.de.notifications.timeout_ms =
                    opt_u64(ctx, child, "timeout-ms").unwrap_or(cfg.de.notifications.timeout_ms);
            }
            "launcher" => {
                check_entries(
                    ctx,
                    child,
                    &["columns", "distance", "icon-size", "touch-target-px"],
                    0,
                );
                cfg.de.launcher.columns =
                    opt_u32(ctx, child, "columns").unwrap_or(cfg.de.launcher.columns);
                cfg.de.launcher.distance =
                    opt_f32(ctx, child, "distance").unwrap_or(cfg.de.launcher.distance);
                cfg.de.launcher.icon_size =
                    opt_f32(ctx, child, "icon-size").unwrap_or(cfg.de.launcher.icon_size);
                cfg.de.launcher.touch_target_px = opt_f32(ctx, child, "touch-target-px")
                    .unwrap_or(cfg.de.launcher.touch_target_px);
            }
            "wallpaper" => {
                check_entries(ctx, child, &["kind", "path", "colour"], 0);
                if let Some(kind) = opt_string(ctx, child, "kind") {
                    cfg.de.wallpaper.kind = kind;
                }
                cfg.de.wallpaper.path = opt_string(ctx, child, "path");
                if let Some(v) = prop(child, "colour") {
                    let _ = v;
                    let vals: Vec<f32> = child
                        .entries()
                        .iter()
                        .filter(|e| e.name().is_none())
                        .filter_map(|e| number(e.value()).map(|n| n as f32))
                        .collect();
                    if vals.len() == 3 {
                        cfg.de.wallpaper.colour = [vals[0], vals[1], vals[2]];
                    } else {
                        ctx.error(child, "wallpaper colour must be three numbers");
                    }
                }
            }
            "lock-on-suspend" => {
                check_entries(ctx, child, &[], 1);
                cfg.de.lock_on_suspend = positional(child, 0)
                    .and_then(|v| v.as_bool())
                    .unwrap_or(true);
            }
            other => ctx.error(child, format!("unknown desktop setting `{other}`")),
        }
    }
}

// ---------------------------------------------------------------------------
// Validation

pub fn validate(cfg: &Config) -> Result<(), ConfigError> {
    let mut errors = Vec::new();
    let mut push = |message: String| {
        errors.push(Diagnostic {
            severity: Severity::Error,
            line: 1,
            column: 1,
            message,
            help: None,
        });
    };
    if cfg.general.workspace_count == 0 || cfg.general.workspace_count > 64 {
        push("general.workspace-count must be in 1..=64".into());
    }
    if !(15.0..=120.0).contains(&cfg.camera.fov_deg) {
        push("camera.fov-deg must be in 15..=120".into());
    }
    if cfg.camera.min_distance < 0.05
        || cfg.camera.max_distance <= cfg.camera.min_distance
        || cfg.camera.max_distance > 500.0
    {
        push("camera distances must satisfy 0.05 <= min < max <= 500".into());
    }
    if cfg.camera.damping < 0.0 || !cfg.camera.damping.is_finite() {
        push("camera.damping must be finite and >= 0".into());
    }
    if cfg.camera.overview_margin < 1.0 {
        push("camera.overview-margin must be >= 1.0".into());
    }
    if cfg.input.touch.min_target_px < 24.0 {
        push("input.touch.min-target-px must be >= 24 (WCAG 2.2 minimum)".into());
    }
    if cfg.input.touch.slop_px < 1.0 || cfg.input.touch.multi_slop_px < 1.0 {
        push("touch slop must be positive".into());
    }
    for (name, layout) in &cfg.layouts {
        match layout {
            Layout::ArcWall(l) => {
                if l.radius <= 0.05 || l.height <= 0.05 {
                    push(format!(
                        "layout `{name}`: radius and height must be positive"
                    ));
                }
                if (l.end_deg - l.start_deg).abs() < 1.0 {
                    push(format!(
                        "layout `{name}`: start-deg and end-deg are too close"
                    ));
                }
            }
            Layout::Ring(l) => {
                if l.radius <= 0.05 || l.height <= 0.05 {
                    push(format!(
                        "layout `{name}`: radius and height must be positive"
                    ));
                }
            }
            Layout::Grid(l) => {
                if l.columns == 0 || l.height <= 0.0 {
                    push(format!(
                        "layout `{name}`: columns must be > 0 and height > 0"
                    ));
                }
            }
            Layout::Stack(l) => {
                if l.height <= 0.0 {
                    push(format!("layout `{name}`: height must be positive"));
                }
            }
            Layout::FocusContext(l) => {
                if l.spread <= 0.0 || l.height <= 0.0 {
                    push(format!(
                        "layout `{name}`: spread and height must be positive"
                    ));
                }
            }
            Layout::Free => {}
        }
    }
    for rule in &cfg.rules {
        if let Some(p) = &rule.position {
            if !p.iter().all(|v| v.is_finite()) {
                push(format!("rule `{}`: position must be finite", rule.name));
            }
        }
        if let Some(opacity) = rule.opacity {
            if !(0.0..=1.0).contains(&opacity) {
                push(format!("rule `{}`: opacity must be in [0,1]", rule.name));
            }
        }
    }
    if cfg.gestures.is_empty() {
        push("at least one gesture binding is required".into());
    }
    for g in &cfg.gestures {
        if !(1..=5).contains(&g.fingers) {
            push("gesture finger count must be in 1..=5".into());
        }
    }
    if cfg.de.panel.touch_target_px < 44.0 {
        push("de.panel.touch-target-px should be >= 44 for touch-first panels".into());
    }
    if cfg.de.launcher.columns == 0 {
        push("de.launcher.columns must be > 0".into());
    }
    if errors.is_empty() {
        Ok(())
    } else {
        Err(ConfigError::new(errors))
    }
}

// ---------------------------------------------------------------------------
// Public loading / hot reload

pub fn parse_str(source: &str) -> Result<Config, ConfigError> {
    parse_config_document(source)
}

pub fn load(path: &Path) -> Result<Config, ConfigError> {
    let source = fs::read_to_string(path).map_err(|e| {
        ConfigError::new(vec![Diagnostic {
            severity: Severity::Error,
            line: 1,
            column: 1,
            message: format!("cannot read {}: {e}", path.display()),
            help: None,
        }])
    })?;
    let cfg = parse_str(&source)?;
    Ok(cfg)
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct ConfigDiff {
    pub changed_sections: Vec<String>,
    pub added_layouts: Vec<String>,
    pub removed_layouts: Vec<String>,
}

impl ConfigDiff {
    pub fn is_empty(&self) -> bool {
        self.changed_sections.is_empty()
            && self.added_layouts.is_empty()
            && self.removed_layouts.is_empty()
    }
}

#[derive(Clone, Debug)]
#[allow(clippy::large_enum_variant)]
pub enum ReloadOutcome {
    Unchanged,
    Applied {
        config: Config,
        diff: ConfigDiff,
        generation: u64,
    },
    Rejected {
        diagnostics: Vec<Diagnostic>,
        /// The running configuration is retained.
        generation: u64,
    },
}

/// Owns the live configuration and performs atomic hot reloads.
#[derive(Clone, Debug)]
pub struct ConfigManager {
    path: PathBuf,
    source: String,
    config: Config,
    generation: u64,
}

impl ConfigManager {
    pub fn new(path: impl Into<PathBuf>) -> Result<Self, ConfigError> {
        let path = path.into();
        let source = fs::read_to_string(&path).map_err(|e| {
            ConfigError::new(vec![Diagnostic {
                severity: Severity::Error,
                line: 1,
                column: 1,
                message: format!("cannot read {}: {e}", path.display()),
                help: None,
            }])
        })?;
        let config = parse_str(&source)?;
        Ok(Self {
            path,
            source,
            config,
            generation: 1,
        })
    }

    pub fn config(&self) -> &Config {
        &self.config
    }

    pub fn generation(&self) -> u64 {
        self.generation
    }

    pub fn path(&self) -> &Path {
        &self.path
    }

    /// Re-reads the file. A parse/validation failure leaves the running config
    /// untouched and returns diagnostics; this is the rollback guarantee.
    pub fn reload(&mut self) -> ReloadOutcome {
        let source = match fs::read_to_string(&self.path) {
            Ok(s) => s,
            Err(e) => {
                return ReloadOutcome::Rejected {
                    diagnostics: vec![Diagnostic {
                        severity: Severity::Error,
                        line: 1,
                        column: 1,
                        message: format!("cannot read {}: {e}", self.path.display()),
                        help: Some("the previous configuration is still active".into()),
                    }],
                    generation: self.generation,
                };
            }
        };
        if source == self.source {
            return ReloadOutcome::Unchanged;
        }
        match parse_str(&source) {
            Ok(new_config) => {
                let diff = diff_configs(&self.config, &new_config);
                self.config = new_config.clone();
                self.source = source;
                self.generation += 1;
                ReloadOutcome::Applied {
                    config: new_config,
                    diff,
                    generation: self.generation,
                }
            }
            Err(err) => ReloadOutcome::Rejected {
                diagnostics: err.diagnostics,
                generation: self.generation,
            },
        }
    }
}

pub fn diff_configs(old: &Config, new: &Config) -> ConfigDiff {
    let mut changed = Vec::new();
    if old.general != new.general {
        changed.push("general".into());
    }
    if old.camera != new.camera {
        changed.push("camera".into());
    }
    if old.input != new.input {
        changed.push("input".into());
    }
    if old.keyboard != new.keyboard {
        changed.push("keyboard".into());
    }
    if old.rules != new.rules {
        changed.push("rules".into());
    }
    if old.gestures != new.gestures {
        changed.push("gestures".into());
    }
    if old.scripts != new.scripts {
        changed.push("scripts".into());
    }
    if old.shaders != new.shaders {
        changed.push("shaders".into());
    }
    if old.de != new.de {
        changed.push("de".into());
    }
    let old_names: BTreeSet<&String> = old.layouts.keys().collect();
    let new_names: BTreeSet<&String> = new.layouts.keys().collect();
    let added: Vec<String> = new_names
        .difference(&old_names)
        .map(|s| (*s).clone())
        .collect();
    let removed: Vec<String> = old_names
        .difference(&new_names)
        .map(|s| (*s).clone())
        .collect();
    for (name, layout) in &new.layouts {
        if old.layouts.get(name) != Some(layout) && !added.contains(name) {
            changed.push(format!("layout:{name}"));
        }
    }
    ConfigDiff {
        changed_sections: changed,
        added_layouts: added,
        removed_layouts: removed,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    const SAMPLE: &str = r#"
general {
    workspace-count 4
    startup-layout "arc-wall"
    animations #true
    animation-duration-ms 260
    default-window-height 1.0
    theme "tridim-dark"
}
camera {
    fov-deg 52
    distance 3.2
    pitch-deg 14
    min-distance 0.4
    max-distance 28
    inertia #true
    damping 8.5
    overview-margin 1.2
    fly-duration-ms 300
    twist "roll"
}
input {
    touch {
        edge-width-px 26
        tap-timeout-ms 500
        double-tap-ms 300
        long-press-ms 550
        slop-px 8
        multi-slop-px 14
        min-target-px 44
        palm-rejection-mm 25
        reserve-multitouch #true
    }
    mouse {
        orbit-sensitivity 0.006
        wheel-zoom 0.12
        natural-scroll #true
    }
}
keyboard {
    navigate-mod "Super"
    toggle-mode "Super+Space"
    overview "Super+Tab"
    focus-next "Super+Right"
    focus-prev "Super+Left"
    close "Super+Q"
    launcher "Super+D"
}
layout "arc-wall" {
    type "arc-wall"
    centre 0 0 0
    radius 3.0
    start-deg -62
    end-deg 62
    elevation 1.55
    height 1.0
    gap 0.12
    tilt-deg 3
    facing "inward"
}
layout "arc" {
    type "arc-wall"
    radius 4.2
    start-deg -45
    end-deg 45
    elevation 1.35
    height 0.9
    gap 0.06
    facing "inward"
}
layout "grid" {
    type "grid"
    columns 4
    spacing 0.28
    height 1.0
    origin 0 0 0
}
rule "video-pinned" {
    match app-id="mpv" title="*"
    billboard "cylindrical"
    position 0 1.35 1.8
    anchor 0.0 0.5
    height 1.2
    opacity 0.96
    z-priority 5
    pinned #true
    layout "arc"
    script "always"
}
gesture 3 tap area="any" action="overview"
gesture 2 swipe area="background" action="workspace-next"
script "always" path="scripts/always.rhai" function="matches" max-operations=50000
shader "sky" path="shaders/sky.wgsl" stage="fragment"
de {
    panel {
        mode "arc"
        radius 2.6
        width 1.9
        height 0.16
        distance 1.2
        touch-target-px 44
    }
    notifications {
        billboard #true
        distance 1.5
        max-visible 4
        timeout-ms 6000
    }
    launcher {
        columns 5
        distance 1.8
        icon-size 0.22
        touch-target-px 48
    }
    wallpaper {
        kind "skybox"
        path "assets/sky.ktx2"
    }
    lock-on-suspend #true
}
"#;

    #[test]
    fn parses_full_configuration() {
        let cfg = parse_str(SAMPLE).expect("sample config");
        assert_eq!(cfg.general.workspace_count, 4);
        assert_eq!(cfg.camera.fov_deg, 52.0);
        assert_eq!(cfg.camera.twist, TwistMode::Roll);
        assert_eq!(cfg.input.touch.min_target_px, 44.0);
        assert_eq!(cfg.layouts.len(), 3);
        let rules = &cfg.rules;
        assert_eq!(rules.len(), 1);
        assert_eq!(rules[0].name, "video-pinned");
        assert!(rules[0].matches("mpv", "Any video", "toplevel"));
        assert!(!rules[0].matches("firefox", "Docs", "toplevel"));
        assert!(rules[0].pinned);
        assert!(cfg.scripts.contains_key("always"));
        assert!(cfg.gesture_map().bindings.len() >= 2);
    }

    #[test]
    fn unknown_setting_is_located_and_rejected() {
        let source = "camera {\n  fov-deg 50\n  bogus 1\n}\n";
        let err = parse_str(source).unwrap_err();
        assert!(err.diagnostics.iter().any(|d| d.message.contains("bogus")));
        let d = err
            .diagnostics
            .iter()
            .find(|d| d.message.contains("bogus"))
            .unwrap();
        assert_eq!(d.line, 3);
        assert_eq!(d.column, 3);
    }

    #[test]
    fn invalid_values_fail_validation() {
        let source = r#"
camera { fov-deg 3 }
layout "arc-wall" { type "arc-wall" radius 3.0 start-deg -30 end-deg 30 }
"#;
        let err = parse_str(source).unwrap_err();
        assert!(err
            .diagnostics
            .iter()
            .any(|d| d.message.contains("fov-deg")));
    }

    #[test]
    fn hot_reload_applies_and_rolls_back() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("tridim.kdl");
        let mut source = SAMPLE.to_string();
        fs::write(&path, &source).unwrap();
        let mut mgr = ConfigManager::new(&path).unwrap();
        assert_eq!(mgr.generation(), 1);

        source = source.replace("fov-deg 52", "fov-deg 60");
        fs::write(&path, &source).unwrap();
        match mgr.reload() {
            ReloadOutcome::Applied {
                config,
                diff,
                generation,
            } => {
                assert_eq!(config.camera.fov_deg, 60.0);
                assert!(diff.changed_sections.contains(&"camera".to_string()));
                assert_eq!(generation, 2);
            }
            other => panic!("expected applied, got {other:?}"),
        }
        assert_eq!(mgr.config().camera.fov_deg, 60.0);

        let bad = source.replace("fov-deg 60", "fov-deg 999");
        fs::write(&path, &bad).unwrap();
        match mgr.reload() {
            ReloadOutcome::Rejected {
                diagnostics,
                generation,
            } => {
                assert!(!diagnostics.is_empty());
                assert_eq!(generation, 2);
            }
            other => panic!("expected rejected, got {other:?}"),
        }
        // Rollback: the running config is unchanged.
        assert_eq!(mgr.config().camera.fov_deg, 60.0);
        assert_eq!(mgr.generation(), 2);

        // Restoring the exact previous source is a no-op, not a reload.
        fs::write(&path, &source).unwrap();
        assert!(matches!(mgr.reload(), ReloadOutcome::Unchanged));
    }

    #[test]
    fn duplicate_layout_names_are_errors() {
        let source = r#"
layout "a" { type "grid" columns 2 height 1 }
layout "a" { type "grid" columns 2 height 1 }
"#;
        let err = parse_str(source).unwrap_err();
        assert!(err
            .diagnostics
            .iter()
            .any(|d| d.message.contains("duplicate layout")));
    }

    #[test]
    fn rules_use_globs() {
        let rule = WindowRule {
            name: "x".into(),
            app_id: Some("org.mozilla.*".into()),
            title: None,
            role: None,
            layout: None,
            billboard: None,
            anchor: None,
            position: None,
            height: None,
            opacity: None,
            z_priority: None,
            workspace: None,
            pinned: false,
            script: None,
        };
        assert!(rule.matches("org.mozilla.firefox", "x", "toplevel"));
        assert!(!rule.matches("org.gnome.Nautilus", "x", "toplevel"));
    }
}
