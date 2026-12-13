use crate::shake::ShakeConfig;
use serde::{Deserialize, Serialize};
use std::io;
use std::path::{Path, PathBuf};
use thiserror::Error;

/// Errors returned while loading or saving persisted configuration.
#[derive(Debug, Error)]
pub enum ConfigError {
    #[error("I/O error: {0}")]
    Io(#[from] io::Error),
    #[error("JSON serialization error: {0}")]
    Json(#[from] serde_json::Error),
}

/// Curated ergonomic global shortcut presets offered in the inline Settings panel.
pub const HOTKEY_PRESETS: [&str; 4] = [
    "Ctrl+Alt+Space",
    "Ctrl+Shift+Space",
    "Alt+Shift+S",
    "Ctrl+Alt+S",
];

/// Returns the next curated global shortcut preset after `current`.
pub fn next_hotkey_preset(current: &str) -> &'static str {
    let idx = HOTKEY_PRESETS
        .iter()
        .position(|p| p.eq_ignore_ascii_case(current.trim()))
        .map(|i| (i + 1) % HOTKEY_PRESETS.len())
        .unwrap_or(0);
    HOTKEY_PRESETS[idx]
}

/// User interface language preference (auto-detected from Windows UI language by default).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub enum UiLanguage {
    #[default]
    Auto,
    English,
    French,
}

impl UiLanguage {
    pub const ALL: [Self; 3] = [Self::Auto, Self::English, Self::French];

    pub fn short_label(self) -> &'static str {
        match self {
            Self::Auto => "Auto",
            Self::English => "EN",
            Self::French => "FR",
        }
    }
}

/// Persisted user configuration (`%APPDATA%\Stow\config.json`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct AppConfig {
    pub shake_enabled: bool,
    pub shake: ShakeConfig,
    /// Global summon hotkey descriptor, e.g. `"Ctrl+Alt+Space"`.
    pub hotkey: String,
    pub launch_at_startup: bool,
    pub auto_hide_after_drag_out: bool,
    pub language: UiLanguage,
}

impl Default for AppConfig {
    fn default() -> Self {
        Self {
            shake_enabled: true,
            shake: ShakeConfig::default(),
            hotkey: "Ctrl+Alt+Space".to_owned(),
            launch_at_startup: false,
            auto_hide_after_drag_out: true,
            language: UiLanguage::Auto,
        }
    }
}

impl AppConfig {
    /// Returns the default per-user configuration file path.
    pub fn default_path() -> PathBuf {
        if let Some(appdata) = std::env::var_os("APPDATA") {
            return PathBuf::from(appdata).join("Stow").join("config.json");
        }
        std::env::temp_dir().join("Stow").join("config.json")
    }

    /// Loads config from `path`, falling back to `AppConfig::default()` if the
    /// file does not exist yet.
    pub fn load_or_default(path: &Path) -> Result<Self, ConfigError> {
        match std::fs::read_to_string(path) {
            Ok(raw) => Ok(serde_json::from_str(&raw)?),
            Err(err) if err.kind() == io::ErrorKind::NotFound => Ok(Self::default()),
            Err(err) => Err(ConfigError::Io(err)),
        }
    }

    /// Atomically writes configuration to `path` (temp file + rename).
    pub fn save(&self, path: &Path) -> Result<(), ConfigError> {
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent)?;
        }
        let json = serde_json::to_string_pretty(self)?;
        let tmp_path = path.with_extension("json.tmp");
        std::fs::write(&tmp_path, json)?;
        // On Windows, `rename` fails if the destination exists, so replace safely.
        if path.exists() {
            let _ = std::fs::remove_file(path);
        }
        std::fs::rename(&tmp_path, path)?;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn load_missing_returns_default() {
        let path =
            std::env::temp_dir().join(format!("stow-config-missing-{}.json", std::process::id()));
        let _ = std::fs::remove_file(&path);
        let cfg = AppConfig::load_or_default(&path).expect("load default");
        assert_eq!(cfg, AppConfig::default());
    }

    #[test]
    fn round_trip_save_and_load() {
        let dir = std::env::temp_dir().join(format!("stow-config-test-{}", std::process::id()));
        let path = dir.join("config.json");
        let cfg = AppConfig {
            shake_enabled: false,
            hotkey: "Alt+Shift+D".to_owned(),
            shake: ShakeConfig {
                min_reversals: 5,
                ..ShakeConfig::default()
            },
            ..AppConfig::default()
        };

        cfg.save(&path).expect("save config");
        let loaded = AppConfig::load_or_default(&path).expect("reload config");
        assert_eq!(loaded, cfg);

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn hotkey_presets_cycle_cleanly() {
        assert_eq!(next_hotkey_preset("Ctrl+Alt+Space"), "Ctrl+Shift+Space");
        assert_eq!(next_hotkey_preset("Ctrl+Shift+Space"), "Alt+Shift+S");
        assert_eq!(next_hotkey_preset("Alt+Shift+S"), "Ctrl+Alt+S");
        assert_eq!(next_hotkey_preset("Ctrl+Alt+S"), "Ctrl+Alt+Space");
        assert_eq!(next_hotkey_preset("custom"), "Ctrl+Alt+Space");
    }
}
