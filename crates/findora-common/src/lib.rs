//! Shared types, settings, and error definitions for Findora.

use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};
use thiserror::Error;

/// Default XDG GlobalShortcuts trigger for Phase 1.
pub const DEFAULT_SHORTCUT_TRIGGER: &str = "CTRL+SHIFT+space";

/// Default local embedding model identifier (Phase 4).
pub const DEFAULT_MODEL_ID: &str = "BAAI/bge-small-en-v1.5";
/// Default local embedding model version.
pub const DEFAULT_MODEL_VERSION: &str = "1.5";
/// Default local embedding vector dimensions.
pub const DEFAULT_MODEL_DIMS: usize = 384;
/// Verified SHA-256 of `BAAI/bge-small-en-v1.5/onnx/model.onnx`.
pub const DEFAULT_MODEL_ONNX_SHA256: &str =
    "828e1496d7fabb79cfa4dcd84fa38625c0d3d21da474a00f08db0f559940cf35";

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

    /// Filesystem discovery or traversal error.
    #[error("filesystem error: {0}")]
    Filesystem(String),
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
    Disabled,
    Registering,
    Connected { trigger: String },
    Unavailable { reason: String },
}

/// Rule matching kind for user-configured exclusions.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ExclusionRuleType {
    ExactPath,
    FileName,
    DirName,
    Extension,
    Glob,
}

/// Single user-defined exclusion rule.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct ExclusionRule {
    pub id: String,
    pub enabled: bool,
    pub rule_type: ExclusionRuleType,
    pub pattern: String,
    pub case_sensitive: bool,
    pub description: Option<String>,
}

impl Default for ExclusionRule {
    fn default() -> Self {
        Self {
            id: String::new(),
            enabled: true,
            rule_type: ExclusionRuleType::FileName,
            pattern: String::new(),
            case_sensitive: true,
            description: None,
        }
    }
}

/// Configurable directory and file exclusion rules.
/// By default, NO files or directories (including `.env` or secret patterns) are silently excluded.
/// Users can explicitly apply [`ExclusionConfig::recommended()`] or add custom rules.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct ExclusionConfig {
    pub excluded_dirs: Vec<String>,
    pub excluded_files: Vec<String>,
    pub excluded_extensions: Vec<String>,
    pub excluded_prefixes: Vec<String>,
    pub rules: Vec<ExclusionRule>,
}

impl ExclusionConfig {
    /// Returns an explicit recommended exclusion preset for user review & confirmation.
    /// Never applied silently without user confirmation.
    #[must_use]
    pub fn recommended() -> Self {
        let mut rules = Vec::new();
        let dir_items = [
            (".git", "Git repository metadata"),
            ("node_modules", "Node.js dependencies"),
            ("target", "Rust Cargo build artifacts"),
            ("dist", "Frontend build output"),
            ("build", "Build output directory"),
            (".venv", "Python virtual environment"),
            ("venv", "Python virtual environment"),
            ("__pycache__", "Python bytecode cache"),
            (".cache", "Local tool caches"),
        ];
        for (idx, (pat, desc)) in dir_items.iter().enumerate() {
            rules.push(ExclusionRule {
                id: format!("rec-dir-{idx}"),
                enabled: true,
                rule_type: ExclusionRuleType::DirName,
                pattern: (*pat).to_string(),
                case_sensitive: true,
                description: Some((*desc).to_string()),
            });
        }
        let file_items = [
            (".env", "Environment variables file (may contain secrets)"),
            ("id_rsa", "SSH private key"),
            ("id_ed25519", "SSH private key"),
            ("credentials.json", "Credentials file"),
            ("secrets.json", "Secrets file"),
        ];
        for (idx, (pat, desc)) in file_items.iter().enumerate() {
            rules.push(ExclusionRule {
                id: format!("rec-file-{idx}"),
                enabled: true,
                rule_type: ExclusionRuleType::FileName,
                pattern: (*pat).to_string(),
                case_sensitive: true,
                description: Some((*desc).to_string()),
            });
        }
        let glob_items = [(".env.*", "Environment variant files (may contain secrets)")];
        for (idx, (pat, desc)) in glob_items.iter().enumerate() {
            rules.push(ExclusionRule {
                id: format!("rec-glob-{idx}"),
                enabled: true,
                rule_type: ExclusionRuleType::Glob,
                pattern: (*pat).to_string(),
                case_sensitive: true,
                description: Some((*desc).to_string()),
            });
        }
        let ext_items = [
            ("pem", "Certificate / private key"),
            ("key", "Private key file"),
            ("p12", "PKCS#12 certificate bundle"),
            ("pfx", "PFX certificate bundle"),
            ("kdbx", "KeePass password database"),
        ];
        for (idx, (pat, desc)) in ext_items.iter().enumerate() {
            rules.push(ExclusionRule {
                id: format!("rec-ext-{idx}"),
                enabled: true,
                rule_type: ExclusionRuleType::Extension,
                pattern: (*pat).to_string(),
                case_sensitive: false,
                description: Some((*desc).to_string()),
            });
        }
        Self {
            excluded_dirs: Vec::new(),
            excluded_files: Vec::new(),
            excluded_extensions: Vec::new(),
            excluded_prefixes: Vec::new(),
            rules,
        }
    }
}

/// Pooling strategy for local ONNX embedding models.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ModelPooling {
    #[default]
    Auto,
    Cls,
    Mean,
}

/// Configurable local ONNX embedding model profile.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct ModelProfile {
    pub model_id: String,
    pub model_dir: Option<String>,
    pub expected_sha256: Option<String>,
    pub pooling: ModelPooling,
    pub normalize: bool,
    pub query_prefix: Option<String>,
    pub max_length: usize,
}

impl Default for ModelProfile {
    fn default() -> Self {
        Self {
            model_id: DEFAULT_MODEL_ID.to_string(),
            model_dir: None,
            expected_sha256: Some(DEFAULT_MODEL_ONNX_SHA256.to_string()),
            pooling: ModelPooling::Auto,
            normalize: true,
            query_prefix: Some(
                "Represent this sentence for searching relevant passages: ".to_string(),
            ),
            max_length: 512,
        }
    }
}

/// Document chunking configuration.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ChunkConfig {
    pub chunk_chars: usize,
    pub overlap_chars: usize,
    pub min_chunk_chars: usize,
}

impl Default for ChunkConfig {
    fn default() -> Self {
        Self {
            chunk_chars: 800,
            overlap_chars: 160,
            min_chunk_chars: 40,
        }
    }
}

/// UI color theme preference.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ThemePreference {
    #[default]
    System,
    Dark,
    Light,
}

/// Persisted launcher settings.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct LauncherSettings {
    pub shortcut_enabled: bool,
    pub shortcut: String,
    pub start_hidden: bool,
    pub hide_on_blur: bool,
    pub hide_after_open: bool,
    pub default_search_mode: SearchMode,
    pub search_result_limit: usize,
    pub theme: ThemePreference,
    pub onboarding_completed: bool,
    pub exclusions: ExclusionConfig,
    pub model_dir: Option<String>,
    pub expected_model_sha256: Option<String>,
    pub model_profile: ModelProfile,
    pub embedding_batch_size: usize,
    pub chunk_config: ChunkConfig,
    pub monitoring_enabled: bool,
    pub debounce_ms: u64,
}

impl Default for LauncherSettings {
    fn default() -> Self {
        Self {
            shortcut_enabled: false,
            shortcut: String::new(),
            start_hidden: false,
            hide_on_blur: false,
            hide_after_open: false,
            default_search_mode: SearchMode::Hybrid,
            search_result_limit: 25,
            theme: ThemePreference::System,
            onboarding_completed: false,
            exclusions: ExclusionConfig::default(),
            model_dir: None,
            expected_model_sha256: None,
            model_profile: ModelProfile::default(),
            embedding_batch_size: 16,
            chunk_config: ChunkConfig::default(),
            monitoring_enabled: false,
            debounce_ms: 250,
        }
    }
}

/// Lifecycle status of an indexed root.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RootStatus {
    Idle,
    Scanning,
    Paused,
    Completed,
    Failed,
}

impl RootStatus {
    /// Returns the database string representation.
    #[must_use]
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Idle => "idle",
            Self::Scanning => "scanning",
            Self::Paused => "paused",
            Self::Completed => "completed",
            Self::Failed => "failed",
        }
    }

    /// Parses a status from its database string representation.
    #[must_use]
    pub fn from_db(s: &str) -> Self {
        match s {
            "scanning" => Self::Scanning,
            "paused" => Self::Paused,
            "completed" => Self::Completed,
            "failed" => Self::Failed,
            _ => Self::Idle,
        }
    }
}

/// Summary of an indexed root exposed to the UI.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RootSummary {
    pub id: i64,
    pub path: String,
    pub display_name: String,
    pub status: RootStatus,
    pub paused: bool,
    pub last_scan_at: Option<i64>,
    pub file_count: i64,
    pub dir_count: i64,
    pub last_error: Option<String>,
}

/// Real-time scan progress event emitted to the frontend.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ScanProgressEvent {
    pub root_id: i64,
    pub status: RootStatus,
    pub files_discovered: i64,
    pub dirs_discovered: i64,
    pub errors_count: i64,
    pub message: Option<String>,
}

/// Discovered filesystem entry kind.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum EntryType {
    File,
    Directory,
    Symlink,
}

impl EntryType {
    #[must_use]
    pub fn as_str(self) -> &'static str {
        match self {
            Self::File => "file",
            Self::Directory => "dir",
            Self::Symlink => "symlink",
        }
    }

    #[must_use]
    pub fn from_db(s: &str) -> Self {
        match s {
            "dir" => Self::Directory,
            "symlink" => Self::Symlink,
            _ => Self::File,
        }
    }
}

/// Resource bounds for local content extraction.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ExtractionConfig {
    pub max_file_bytes: u64,
    pub max_extracted_chars: usize,
    pub max_pdf_pages: usize,
}

impl Default for ExtractionConfig {
    fn default() -> Self {
        Self {
            max_file_bytes: 10 * 1024 * 1024,
            max_extracted_chars: 200_000,
            max_pdf_pages: 200,
        }
    }
}

/// Structured metadata filters for search queries.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct SearchFilters {
    pub root_id: Option<i64>,
    pub extension: Option<String>,
    pub entry_type: Option<EntryType>,
    pub min_size_bytes: Option<i64>,
    pub max_size_bytes: Option<i64>,
    pub modified_after_ts: Option<i64>,
}

/// Primary signal that matched a search result.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum MatchCategory {
    ExactFilename,
    FilenamePrefix,
    FilenameSubstring,
    RelativePath,
    SymbolExact,
    SymbolSignature,
    DocumentHeading,
    ImportMatch,
    FullText,
    Semantic,
    Hybrid,
    MetadataFilter,
}

/// Search execution mode.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SearchMode {
    #[default]
    Hybrid,
    KeywordOnly,
    SemanticOnly,
}

/// Local embedding model availability and verification status.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ModelStatus {
    pub installed: bool,
    pub loaded: bool,
    pub model_id: String,
    pub model_version: String,
    pub dimensions: usize,
    pub model_dir: String,
    pub verified: bool,
    pub sha256: Option<String>,
    pub license: String,
    pub error: Option<String>,
}

/// Real-time embedding indexing progress event.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct EmbeddingProgressEvent {
    pub status: String,
    pub files_processed: i64,
    pub chunks_embedded: i64,
    pub errors_count: i64,
    pub message: Option<String>,
}

/// Summary of persisted embedding index state.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct EmbeddingIndexStats {
    pub total_chunks: i64,
    pub total_vectors: i64,
    pub embedded_files: i64,
    pub pending_files: i64,
}

/// Per-root filesystem watcher and synchronization state.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RootSyncStatus {
    pub root_id: i64,
    pub watch_active: bool,
    pub watched_dirs: usize,
    pub pending_events: usize,
    pub processing_files: usize,
    pub overflow_count: i64,
    pub last_sync_at: Option<i64>,
    pub last_reconcile_at: Option<i64>,
    pub needs_reconcile: bool,
    pub last_error: Option<String>,
}

/// Global synchronization status snapshot exposed to the UI.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SyncStatusPayload {
    pub monitoring_enabled: bool,
    pub roots: Vec<RootSyncStatus>,
}

/// Resolves the default local model directory under XDG data directory.
#[must_use]
pub fn default_model_dir() -> PathBuf {
    if let Some(xdg) = std::env::var_os("XDG_DATA_HOME")
        && !xdg.is_empty()
    {
        return PathBuf::from(xdg)
            .join("findora")
            .join("models")
            .join("bge-small-en-v1.5");
    }
    if let Some(home) = std::env::var_os("HOME")
        && !home.is_empty()
    {
        return PathBuf::from(home)
            .join(".local")
            .join("share")
            .join("findora")
            .join("models")
            .join("bge-small-en-v1.5");
    }
    PathBuf::from("models").join("bge-small-en-v1.5")
}

/// Structured location & symbol metadata attached to a search result when available.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct StructuredMatchInfo {
    pub symbol_name: Option<String>,
    pub symbol_kind: Option<String>,
    pub language: Option<String>,
    pub signature: Option<String>,
    pub start_line: Option<usize>,
    pub end_line: Option<usize>,
    pub section_heading: Option<String>,
    pub page_number: Option<usize>,
}

/// Single search result returned to the launcher UI.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SearchResult {
    pub entry_id: i64,
    pub root_id: i64,
    pub root_name: String,
    pub name: String,
    pub relative_path: String,
    pub absolute_path: String,
    pub extension: Option<String>,
    pub entry_type: EntryType,
    pub size_bytes: i64,
    pub modified_ts: Option<i64>,
    pub match_category: MatchCategory,
    pub snippet: Option<String>,
    pub match_reason: String,
    pub score: f64,
    pub structured: Option<StructuredMatchInfo>,
}

/// Search response returned by the backend.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SearchResponse {
    pub results: Vec<SearchResult>,
    pub total_hits: usize,
    pub query_time_ms: f64,
}

/// Detects common desktop or in-app shortcut conflicts and explains them to the user.
#[must_use]
pub fn detect_shortcut_conflict(trigger: &str) -> Option<String> {
    let norm: String = trigger
        .split('+')
        .map(|part| part.trim().to_ascii_lowercase())
        .filter(|part| !part.is_empty())
        .collect::<Vec<_>>()
        .join("+");
    if norm.is_empty() {
        return None;
    }
    match norm.as_str() {
        "ctrl+c" | "ctrl+v" | "ctrl+x" | "ctrl+z" | "ctrl+a" | "ctrl+q" => Some(format!(
            "\"{trigger}\" conflicts with standard desktop editing/quit shortcuts."
        )),
        "alt+f4" | "alt+tab" | "ctrl+alt+delete" | "ctrl+alt+l" | "super" | "meta" => {
            Some(format!(
                "\"{trigger}\" is commonly reserved by KDE Plasma / system session controls."
            ))
        }
        "ctrl+k" | "ctrl+t" | "ctrl+enter" | "ctrl+shift+c" | "ctrl+alt+c" | "ctrl+shift+f"
        | "ctrl+," | "f1" | "escape" | "esc" => Some(format!(
            "\"{trigger}\" is already used inside Findora for in-app navigation/actions."
        )),
        _ => None,
    }
}

/// Multi-layer cache hit/miss and size diagnostics.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct CacheStats {
    pub metadata_hits: u64,
    pub metadata_misses: u64,
    pub extraction_hits: u64,
    pub extraction_misses: u64,
    pub embedding_hits: u64,
    pub embedding_misses: u64,
    pub query_hits: u64,
    pub query_misses: u64,
    pub query_evictions: u64,
    pub extraction_cache_rows: i64,
    pub extraction_cache_bytes: i64,
    pub embedding_cache_rows: i64,
    pub embedding_cache_bytes: i64,
    pub query_cache_entries: usize,
    pub index_generation: u64,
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

/// Resolves the default local SQLite database path under XDG data directory.
#[must_use]
pub fn default_database_path() -> PathBuf {
    if let Some(xdg) = std::env::var_os("XDG_DATA_HOME")
        && !xdg.is_empty()
    {
        return PathBuf::from(xdg).join("findora").join("findora.db");
    }
    if let Some(home) = std::env::var_os("HOME")
        && !home.is_empty()
    {
        return PathBuf::from(home)
            .join(".local")
            .join("share")
            .join("findora")
            .join("findora.db");
    }
    PathBuf::from("findora.db")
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

/// Redacts a local filesystem path for safe diagnostic export (keeps only root type + leaf name).
#[must_use]
pub fn redact_path_for_diagnostics(raw_path: &str, home_dir: Option<&str>) -> String {
    let trimmed = raw_path.trim_end_matches('/');
    if let Some(home) = home_dir.map(|h| h.trim_end_matches('/'))
        && !home.is_empty()
    {
        if trimmed == home {
            return "<HOME>".to_string();
        }
        if let Some(rest) = trimmed.strip_prefix(home)
            && rest.starts_with('/')
        {
            let leaf = Path::new(trimmed)
                .file_name()
                .and_then(|n| n.to_str())
                .unwrap_or("root");
            return format!("<HOME>/.../{leaf}");
        }
    }
    let leaf = Path::new(trimmed)
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or("root");
    format!("<PATH>/.../{leaf}")
}

/// Redacts home paths and usernames from arbitrary diagnostic error/status strings.
#[must_use]
pub fn redact_text_for_diagnostics(
    text: &str,
    home_dir: Option<&str>,
    username: Option<&str>,
) -> String {
    let mut out = text.to_string();
    if let Some(home) = home_dir.map(|h| h.trim_end_matches('/'))
        && !home.is_empty()
    {
        out = out.replace(home, "<HOME>");
    }
    if let Some(user) = username
        && !user.is_empty()
    {
        out = out.replace(&format!("/home/{user}"), "<HOME>");
        out = out.replace(user, "<USER>");
    }
    out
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
            ..LauncherSettings::default()
        };
        save_settings(&path, &custom).expect("save settings should succeed");
        let loaded = load_settings(&path).expect("load settings should succeed");
        assert_eq!(loaded, custom);

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn settings_deserialize_legacy_json_uses_user_controlled_defaults() {
        let legacy_json = r#"{"shortcut":"ALT+space","start_hidden":true,"hide_on_blur":false}"#;
        let parsed: LauncherSettings = serde_json::from_str(legacy_json).expect("legacy json");
        assert!(!parsed.shortcut_enabled);
        assert!(!parsed.hide_after_open);
        assert!(!parsed.monitoring_enabled);
        assert_eq!(parsed.default_search_mode, SearchMode::Hybrid);
        assert_eq!(parsed.search_result_limit, 25);
        assert_eq!(parsed.theme, ThemePreference::System);
        assert!(!parsed.onboarding_completed);
    }

    #[test]
    fn default_settings_disable_global_shortcut_monitoring_and_exclusions() {
        let d = LauncherSettings::default();
        assert!(!d.shortcut_enabled);
        assert!(d.shortcut.is_empty());
        assert!(!d.monitoring_enabled);
        assert!(!d.start_hidden);
        assert!(!d.hide_on_blur);
        assert!(!d.hide_after_open);
        assert!(d.model_dir.is_none());
        assert!(d.expected_model_sha256.is_none());
        assert!(d.exclusions.rules.is_empty());
        assert!(d.exclusions.excluded_dirs.is_empty());
    }

    #[test]
    fn shortcut_conflict_detection_explains_reserved_and_internal_keys() {
        assert!(detect_shortcut_conflict("Ctrl+K").is_some());
        assert!(detect_shortcut_conflict("Alt+F4").is_some());
        assert!(detect_shortcut_conflict("Ctrl+C").is_some());
        assert!(detect_shortcut_conflict("CTRL+SHIFT+space").is_none());
    }

    #[test]
    fn redact_path_masks_home_and_non_home_segments() {
        assert_eq!(
            redact_path_for_diagnostics("/home/alice/Projects/Findora", Some("/home/alice")),
            "<HOME>/.../Findora"
        );
        assert_eq!(
            redact_path_for_diagnostics("/home/alice", Some("/home/alice")),
            "<HOME>"
        );
        assert_eq!(
            redact_path_for_diagnostics("/mnt/data/secret/project", Some("/home/alice")),
            "<PATH>/.../project"
        );
        assert_eq!(
            redact_text_for_diagnostics(
                "portal failed for /home/alice/docs owned by alice",
                Some("/home/alice"),
                Some("alice")
            ),
            "portal failed for <HOME>/docs owned by <USER>"
        );
    }
}
