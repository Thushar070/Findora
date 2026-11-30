//! Shared types and error definitions for Findora.

use serde::{Deserialize, Serialize};
use thiserror::Error;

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
}
