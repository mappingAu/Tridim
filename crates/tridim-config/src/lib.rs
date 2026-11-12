//! Tridim configuration, hot reload and Rhai scripting.
pub mod config;
pub mod script;

pub use config::{
    diff_configs, load, parse_str, validate, CameraConfig, Config, ConfigDiff, ConfigError,
    ConfigManager, DeConfig, Diagnostic, GeneralConfig, InputConfig, KeyboardConfig,
    LauncherConfig, MouseConfig, NotificationConfig, PanelConfig, PanelMode, ReloadOutcome,
    ScriptConfig, Severity, ShaderConfig, TouchConfig, TwistMode, WallpaperConfig, WindowRule,
};
pub use script::{ScriptError, ScriptHost};
