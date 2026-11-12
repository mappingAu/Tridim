//! Rhai scripting host for window rules, animation curves, gesture maps and
//! custom layouts.
//!
//! Scripts are trusted configuration: they run in-process, are limited by
//! Rhai operation and allocation budgets, and have no filesystem, network or
//! process APIs. A future `--isolate-scripts` mode will move each script into
//! a worker process; the hook signatures below are designed to survive that
//! move unchanged.
//!
//! All calls are explicit and cached by source path. The compositor reloads a
//! script when its config generation changes or when the file watcher reports
//! a change; no filesystem access happens per input event.

use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};

use glam::{Quat, Vec3};
use rhai::{Array, Dynamic, Engine, Map, Scope, AST};
use thiserror::Error;

use tridim_core::layout::{LayoutItem, Placement};
use tridim_core::scene::{Anchor, NodeId, Transform};

#[derive(Debug, Error)]
pub enum ScriptError {
    #[error("cannot read script {path}: {error}")]
    Io { path: PathBuf, error: String },
    #[error("script {path} is too large ({size} bytes; limit 512 KiB)")]
    TooLarge { path: PathBuf, size: u64 },
    #[error("script {path}: compile error at {line}:{column}: {message}")]
    Compile {
        path: PathBuf,
        line: usize,
        column: usize,
        message: String,
    },
    #[error("script {path}: function `{function}` failed at {line}:{column}: {message}")]
    Runtime {
        path: PathBuf,
        function: String,
        line: usize,
        column: usize,
        message: String,
    },
    #[error("script {path}: function `{function}` returned an invalid value: {message}")]
    BadResult {
        path: PathBuf,
        function: String,
        message: String,
    },
    #[error("script `{0}` is not loaded")]
    NotLoaded(String),
}

#[derive(Clone, Debug)]
struct Unit {
    path: PathBuf,
    source: String,
    ast: AST,
    function: String,
    max_operations: u64,
}

/// Long-lived Rhai engine with one compiled AST per named script.
pub struct ScriptHost {
    engine: Engine,
    units: BTreeMap<String, Unit>,
    base_dir: PathBuf,
}

impl std::fmt::Debug for ScriptHost {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ScriptHost")
            .field("scripts", &self.units.keys().collect::<Vec<_>>())
            .field("base_dir", &self.base_dir)
            .finish()
    }
}

impl Default for ScriptHost {
    fn default() -> Self {
        Self::new(PathBuf::new())
    }
}

impl ScriptHost {
    pub fn new(base_dir: impl Into<PathBuf>) -> Self {
        let mut engine = Engine::new();
        engine.set_max_operations(100_000);
        engine.set_max_call_levels(24);
        engine.set_max_expr_depths(48, 48);
        engine.set_max_string_size(64 * 1024);
        engine.set_max_array_size(16 * 1024);
        engine.set_max_map_size(16 * 1024);
        engine.set_max_modules(0);
        Self {
            engine,
            units: BTreeMap::new(),
            base_dir: base_dir.into(),
        }
    }

    pub fn set_base_dir(&mut self, dir: impl Into<PathBuf>) {
        self.base_dir = dir.into();
    }

    pub fn loaded(&self) -> impl Iterator<Item = (&str, &Path)> {
        self.units
            .iter()
            .map(|(name, unit)| (name.as_str(), unit.path.as_path()))
    }

    /// Loads or reloads a named script. `path` is resolved relative to the
    /// host base directory unless absolute.
    pub fn load(
        &mut self,
        name: &str,
        path: &str,
        function: &str,
        max_operations: u64,
    ) -> Result<(), ScriptError> {
        let path = self.resolve(path);
        let meta = fs::metadata(&path).map_err(|e| ScriptError::Io {
            path: path.clone(),
            error: e.to_string(),
        })?;
        if meta.len() > 512 * 1024 {
            return Err(ScriptError::TooLarge {
                path,
                size: meta.len(),
            });
        }
        let source = fs::read_to_string(&path).map_err(|e| ScriptError::Io {
            path: path.clone(),
            error: e.to_string(),
        })?;
        if let Some(unit) = self.units.get(name) {
            if unit.path == path && unit.source == source && unit.function == function {
                return Ok(());
            }
        }
        self.engine.set_max_operations(max_operations.max(1_000));
        let ast = self.engine.compile(&source).map_err(|e| {
            let pos = e.position();
            ScriptError::Compile {
                path: path.clone(),
                line: pos.line().unwrap_or(0),
                column: pos.position().unwrap_or(0),
                message: e.to_string(),
            }
        })?;
        self.units.insert(
            name.to_string(),
            Unit {
                path,
                source,
                ast,
                function: function.to_string(),
                max_operations: max_operations.max(1_000),
            },
        );
        Ok(())
    }

    /// Forces a re-read of an already loaded script.
    pub fn reload(&mut self, name: &str) -> Result<(), ScriptError> {
        let Some(unit) = self.units.get(name).cloned() else {
            return Err(ScriptError::NotLoaded(name.into()));
        };
        let (path, function, max_ops) = (
            unit.path.to_string_lossy().to_string(),
            unit.function.clone(),
            unit.max_operations,
        );
        // Remove before loading so an unchanged source still rebuilds after an
        // explicit reload request.
        self.units.remove(name);
        self.load(name, &path, &function, max_ops)
    }

    fn resolve(&self, path: &str) -> PathBuf {
        let p = Path::new(path);
        if p.is_absolute() {
            p.to_path_buf()
        } else {
            self.base_dir.join(p)
        }
    }

    fn unit(&self, name: &str) -> Result<&Unit, ScriptError> {
        self.units
            .get(name)
            .ok_or_else(|| ScriptError::NotLoaded(name.into()))
    }

    fn call(
        &mut self,
        name: &str,
        function: &str,
        args: impl rhai::FuncArgs,
    ) -> Result<Dynamic, ScriptError> {
        let unit = self.unit(name)?;
        let path = unit.path.clone();
        let ast = unit.ast.clone();
        let function = function.to_string();
        let max_ops = unit.max_operations;
        self.engine.set_max_operations(max_ops);
        let mut scope = Scope::new();
        self.engine
            .call_fn::<Dynamic>(&mut scope, &ast, &function, args)
            .map_err(|e| {
                let pos = e.position();
                ScriptError::Runtime {
                    path,
                    function,
                    line: pos.line().unwrap_or(0),
                    column: pos.position().unwrap_or(0),
                    message: e.to_string(),
                }
            })
    }

    /// Window-rule predicate: `fn matches(app_id, title, role) -> bool`.
    pub fn matches(
        &mut self,
        name: &str,
        app_id: &str,
        title: &str,
        role: &str,
    ) -> Result<bool, ScriptError> {
        let function = self.unit(name)?.function.clone();
        let result = self.call(
            name,
            &function,
            (app_id.to_string(), title.to_string(), role.to_string()),
        )?;
        result
            .try_cast::<bool>()
            .ok_or_else(|| ScriptError::BadResult {
                path: self.units[name].path.clone(),
                function,
                message: "expected a bool".into(),
            })
    }

    /// Animation curve: `fn curve(t) -> f64`, where `t` and the result are in
    /// `[0,1]`.
    pub fn curve(&mut self, name: &str, t: f32) -> Result<f32, ScriptError> {
        let result = self.call(name, "curve", (t as f64,))?;
        let value = result
            .try_cast::<f64>()
            .ok_or_else(|| ScriptError::BadResult {
                path: self.units[name].path.clone(),
                function: "curve".into(),
                message: "expected a number".into(),
            })?;
        if !value.is_finite() {
            return Err(ScriptError::BadResult {
                path: self.units[name].path.clone(),
                function: "curve".into(),
                message: "curve returned a non-finite value".into(),
            });
        }
        Ok(value as f32)
    }

    /// Gesture mapper: `fn map_gesture(kind, fingers, area, dx, dy) -> String`
    /// returning a gesture-action name, or `()` to leave the gesture unmapped.
    pub fn map_gesture(
        &mut self,
        name: &str,
        kind: &str,
        fingers: u8,
        area: &str,
        delta: glam::Vec2,
    ) -> Result<Option<String>, ScriptError> {
        let result = self.call(
            name,
            "map_gesture",
            (
                kind.to_string(),
                i64::from(fingers),
                area.to_string(),
                delta.x as f64,
                delta.y as f64,
            ),
        )?;
        if result.is_unit() {
            return Ok(None);
        }
        result
            .try_cast::<String>()
            .map(Some)
            .ok_or_else(|| ScriptError::BadResult {
                path: self.units[name].path.clone(),
                function: "map_gesture".into(),
                message: "expected a string or ()".into(),
            })
    }

    /// Custom layout: `fn layout(items) -> Array<Map>` with keys
    /// `id, x, y, z, [yaw, pitch, scale]`.
    pub fn layout(
        &mut self,
        name: &str,
        items: &[LayoutItem],
    ) -> Result<Vec<Placement>, ScriptError> {
        let mut input = Array::new();
        for item in items {
            let mut m = Map::new();
            let id = i64::try_from(item.id.0).map_err(|_| ScriptError::BadResult {
                path: self.units[name].path.clone(),
                function: "layout".into(),
                message: "node id exceeds i64".into(),
            })?;
            m.insert("id".into(), Dynamic::from(id));
            m.insert("aspect".into(), Dynamic::from(item.aspect as f64));
            m.insert("height".into(), Dynamic::from(item.height as f64));
            input.push(Dynamic::from(m));
        }
        let result = self.call(name, "layout", (input,))?;
        let array = result
            .try_cast::<Array>()
            .ok_or_else(|| ScriptError::BadResult {
                path: self.units[name].path.clone(),
                function: "layout".into(),
                message: "expected an array of maps".into(),
            })?;
        let mut out = Vec::with_capacity(array.len());
        let mut seen = BTreeMap::<u64, usize>::new();
        for (index, value) in array.into_iter().enumerate() {
            let map = value
                .try_cast::<Map>()
                .ok_or_else(|| ScriptError::BadResult {
                    path: self.units[name].path.clone(),
                    function: "layout".into(),
                    message: format!("entry {index} is not a map"),
                })?;
            let id = map
                .get("id")
                .and_then(|v| v.clone().try_cast::<i64>())
                .ok_or_else(|| bad_layout(name, self, index, "missing integer id"))?;
            if id < 0 {
                return Err(bad_layout(name, self, index, "id must be non-negative"));
            }
            let id = id as u64;
            if !items.iter().any(|i| i.id.0 == id) {
                return Err(bad_layout(
                    name,
                    self,
                    index,
                    "id is not one of the layout items",
                ));
            }
            if seen.insert(id, index).is_some() {
                return Err(bad_layout(name, self, index, "duplicate id"));
            }
            let x = get_f64(&map, "x").unwrap_or(0.0);
            let y = get_f64(&map, "y").unwrap_or(0.0);
            let z = get_f64(&map, "z").unwrap_or(0.0);
            let yaw = get_f64(&map, "yaw").unwrap_or(0.0);
            let pitch = get_f64(&map, "pitch").unwrap_or(0.0);
            let scale = get_f64(&map, "scale").unwrap_or(1.0);
            if ![x, y, z, yaw, pitch, scale].iter().all(|v| v.is_finite()) {
                return Err(bad_layout(name, self, index, "all numbers must be finite"));
            }
            if scale.abs() < 1.0e-4 {
                return Err(bad_layout(name, self, index, "scale must be non-zero"));
            }
            out.push(Placement {
                id: NodeId(id),
                transform: Transform {
                    translation: Vec3::new(x as f32, y as f32, z as f32),
                    rotation: Quat::from_rotation_y(yaw as f32)
                        * Quat::from_rotation_x(pitch as f32),
                    scale: Vec3::splat(scale as f32),
                },
                anchor: Anchor::CENTER,
            });
        }
        if out.len() != items.len() {
            return Err(ScriptError::BadResult {
                path: self.units[name].path.clone(),
                function: "layout".into(),
                message: format!(
                    "layout returned {} placements for {} items",
                    out.len(),
                    items.len()
                ),
            });
        }
        Ok(out)
    }
}

fn get_f64(map: &Map, key: &str) -> Option<f64> {
    map.get(key).and_then(|v| v.clone().try_cast::<f64>())
}

fn bad_layout(name: &str, host: &ScriptHost, index: usize, message: &str) -> ScriptError {
    ScriptError::BadResult {
        path: host
            .units
            .get(name)
            .map(|u| u.path.clone())
            .unwrap_or_default(),
        function: "layout".into(),
        message: format!("entry {index}: {message}"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write;

    fn write_script(dir: &tempfile::TempDir, name: &str, source: &str) -> PathBuf {
        let path = dir.path().join(name);
        let mut f = fs::File::create(&path).unwrap();
        f.write_all(source.as_bytes()).unwrap();
        path
    }

    #[test]
    fn rule_and_curve_scripts() {
        let dir = tempfile::tempdir().unwrap();
        write_script(
            &dir,
            "rule.rhai",
            r#"fn matches(app_id, title, role) { app_id == "mpv" || title.contains("Video") }"#,
        );
        write_script(
            &dir,
            "curve.rhai",
            r#"fn curve(t) { 1.0 - (1.0 - t) * (1.0 - t) }"#,
        );
        let mut host = ScriptHost::new(dir.path());
        host.load("rule", "rule.rhai", "matches", 20_000).unwrap();
        host.load("curve", "curve.rhai", "curve", 20_000).unwrap();
        assert!(host.matches("rule", "mpv", "whatever", "toplevel").unwrap());
        assert!(host
            .matches("rule", "firefox", "Video call", "toplevel")
            .unwrap());
        assert!(!host.matches("rule", "firefox", "Docs", "toplevel").unwrap());
        let v = host.curve("curve", 0.5).unwrap();
        assert!((v - 0.75).abs() < 1e-6);
    }

    #[test]
    fn custom_layout_returns_placements() {
        let dir = tempfile::tempdir().unwrap();
        write_script(
            &dir,
            "layout.rhai",
            r#"
fn layout(items) {
    let out = [];
    for i in 0..items.len() {
        let item = items[i];
        out.push(#{ id: item["id"], x: i * 1.5, y: 0.2, z: -i * 0.5, yaw: 0.3, pitch: 0.0, scale: 1.0 });
    }
    out
}
"#,
        );
        let mut host = ScriptHost::new(dir.path());
        host.load("wall", "layout.rhai", "layout", 50_000).unwrap();
        let items = vec![
            LayoutItem::new(NodeId(1), 1.6),
            LayoutItem::new(NodeId(2), 1.6),
            LayoutItem::new(NodeId(3), 1.6),
        ];
        let placements = host.layout("wall", &items).unwrap();
        assert_eq!(placements.len(), 3);
        assert_eq!(placements[0].id, NodeId(1));
        assert!((placements[1].transform.translation.x - 1.5).abs() < 1e-6);
        assert!((placements[2].transform.translation.z + 1.0).abs() < 1e-6);
    }

    #[test]
    fn bad_layout_is_diagnosed() {
        let dir = tempfile::tempdir().unwrap();
        write_script(
            &dir,
            "bad.rhai",
            r#"fn layout(items) { [#{ id: 999, x: 0.0 }] }"#,
        );
        let mut host = ScriptHost::new(dir.path());
        host.load("bad", "bad.rhai", "layout", 10_000).unwrap();
        let items = vec![LayoutItem::new(NodeId(1), 1.0)];
        let err = host.layout("bad", &items).unwrap_err();
        assert!(err.to_string().contains("id"), "{err}");
    }

    #[test]
    fn operation_budget_stops_runaway_scripts() {
        let dir = tempfile::tempdir().unwrap();
        write_script(
            &dir,
            "loop.rhai",
            r#"fn matches(a, b, c) { let x = 0; loop { x += 1; } x > 0 }"#,
        );
        let mut host = ScriptHost::new(dir.path());
        host.load("loop", "loop.rhai", "matches", 5_000).unwrap();
        let err = host.matches("loop", "a", "b", "c").unwrap_err();
        assert!(matches!(err, ScriptError::Runtime { .. }), "{err}");
    }
}
