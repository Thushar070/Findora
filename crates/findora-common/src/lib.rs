//! Shared types, settings, and error definitions for Findora.

use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};
use thiserror::Error;

/// Default XDG GlobalShortcuts trigger for Phase 1.
pub const DEFAULT_SHORTCUT_TRIGGER: &str = "CTRL+SHIFT+space";

/// Core error categories shared across Findora crates.
#[derive(Debug, Error, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum FindoraError {
    /// Selected root path is invalid or outside allowed boundaries.
    #[error("invalid root path: {0}")]
    InvalidRoot(String),

    /// Local embedding model is missing or failed verification.
    #[error("model unavailable: {0}")]
    ModelUnavailable(String),

    /// Desktop portal or global shortcut registration failed.
    #[error("desktop integration error: {0}")]
    DesktopIntegration(String),

    /// Invalid configuration or user settings.
    #[error("invalid configuration: {0}")]
    InvalidConfig(String),

    /// Storage or database operation failed.
    #[error("storage error: {0}")]
    Storage(String),
}

/// Metadata describing an embedding model configuration.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ModelSpec {
    pub id: String,
    pub dimensions: usize,
    pub sha256: String,
}

impl ModelSpec {
    /// Returns true if `other` is compatible for vector comparison.
    #[must_use]
    pub fn is_compatible_with(&self, other: &Self) -> bool {
        self.id == other.id && self.dimensions == other.dimensions && self.sha256 == other.sha256
    }
}

/// Status of the global shortcut registration.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum ShortcutStatus {
    Registering,
    Connected { trigger: String },
    Unavailable { reason: String },
}

/// Persisted launcher settings.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct LauncherSettings {
    pub shortcut: String,
    pub start_hidden: bool,
    pub hide_on_blur: bool,
}

impl Default for LauncherSettings {
    fn default() -> Self {
        Self {
            shortcut: DEFAULT_SHORTCUT_TRIGGER.to_string(),
            start_hidden: false,
            hide_on_blur: false,
        }
    }
}

/// Validates a portal shortcut trigger string (non-empty, ASCII printable, no control chars).
pub fn validate_shortcut_trigger(trigger: &str) -> Result<(), FindoraError> {
    if trigger.chars().any(|c| c.is_ascii_control()) {
        return Err(FindoraError::InvalidConfig(
            "shortcut trigger cannot contain control characters".to_string(),
        ));
    }
    let trimmed = trigger.trim();
    if trimmed.is_empty() {
        return Err(FindoraError::InvalidConfig(
            "shortcut trigger cannot be empty".to_string(),
        ));
    }
    if trimmed.len() > 64 {
        return Err(FindoraError::InvalidConfig(
            "shortcut trigger exceeds 64 characters".to_string(),
        ));
    }
    if !trimmed.is_ascii() {
        return Err(FindoraError::InvalidConfig(
            "shortcut trigger must contain ASCII characters only".to_string(),
        ));
    }
    Ok(())
}

/// Resolves the default local settings file path under XDG config directory.
#[must_use]
pub fn default_settings_path() -> PathBuf {
    if let Some(xdg) = std::env::var_os("XDG_CONFIG_HOME")
        && !xdg.is_empty()
    {
        return PathBuf::from(xdg).join("findora").join("settings.json");
    }
    if let Some(home) = std::env::var_os("HOME")
        && !home.is_empty()
    {
        return PathBuf::from(home)
            .join(".config")
            .join("findora")
            .join("settings.json");
    }
    PathBuf::from("findora-settings.json")
}

/// Loads launcher settings from `path`, returning defaults if the file does not exist.
pub fn load_settings(path: &Path) -> Result<LauncherSettings, FindoraError> {
    if !path.exists() {
        return Ok(LauncherSettings::default());
    }
    let raw = std::fs::read_to_string(path).map_err(|e| {
        FindoraError::InvalidConfig(format!("failed to read {}: {e}", path.display()))
    })?;
    let parsed: LauncherSettings = serde_json::from_str(&raw).map_err(|e| {
        FindoraError::InvalidConfig(format!("failed to parse {}: {e}", path.display()))
    })?;
    validate_shortcut_trigger(&parsed.shortcut)?;
    Ok(parsed)
}

/// Saves launcher settings to `path`, creating parent directories as needed.
pub fn save_settings(path: &Path, settings: &LauncherSettings) -> Result<(), FindoraError> {
    validate_shortcut_trigger(&settings.shortcut)?;
    if let Some(parent) = path.parent()
        && !parent.as_os_str().is_empty()
    {
        std::fs::create_dir_all(parent).map_err(|e| {
            FindoraError::InvalidConfig(format!("failed to create {}: {e}", parent.display()))
        })?;
    }
    let json = serde_json::to_string_pretty(settings)
        .map_err(|e| FindoraError::InvalidConfig(format!("failed to serialize settings: {e}")))?;
    std::fs::write(path, json).map_err(|e| {
        FindoraError::InvalidConfig(format!("failed to write {}: {e}", path.display()))
    })?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn model_spec_compatibility_requires_matching_id_dims_and_hash() {
        let a = ModelSpec {
            id: "bge-small-en-v1.5".to_string(),
            dimensions: 384,
            sha256: "abc123".to_string(),
        };
        let mut b = a.clone();
        assert!(a.is_compatible_with(&b));

        b.dimensions = 768;
        assert!(!a.is_compatible_with(&b));
    }

    #[test]
    fn error_display_messages_are_clear() {
        let err = FindoraError::ModelUnavailable("missing model.onnx".to_string());
        assert_eq!(err.to_string(), "model unavailable: missing model.onnx");
    }

    #[test]
    fn validate_shortcut_rejects_empty_and_control_chars() {
        assert!(validate_shortcut_trigger("").is_err());
        assert!(validate_shortcut_trigger("   ").is_err());
        assert!(validate_shortcut_trigger("CTRL+A\n").is_err());
        assert!(validate_shortcut_trigger("CTRL+SHIFT+space").is_ok());
    }

    #[test]
    fn settings_roundtrip_persists_and_loads_defaults_when_missing() {
        let dir = std::env::temp_dir().join("findora_common_settings_test");
        let _ = std::fs::remove_dir_all(&dir);
        let path = dir.join("settings.json");

        let missing = load_settings(&path).expect("missing file should return defaults");
        assert_eq!(missing, LauncherSettings::default());

        let custom = LauncherSettings {
            shortcut: "ALT+space".to_string(),
            start_hidden: true,
            hide_on_blur: true,
        };
        save_settings(&path, &custom).expect("save settings should succeed");
        let loaded = load_settings(&path).expect("load settings should succeed");
        assert_eq!(loaded, custom);

        let _ = std::fs::remove_dir_all(&dir);
    }
}
