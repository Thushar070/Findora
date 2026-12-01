//! Local offline ONNX embedding engine and model verification for Findora.

pub mod chunker;

use fastembed::{
    InitOptionsUserDefined, Pooling, TextEmbedding, TokenizerFiles, UserDefinedEmbeddingModel,
};
use findora_common::{
    DEFAULT_MODEL_DIMS, DEFAULT_MODEL_ID, DEFAULT_MODEL_VERSION, FindoraError, ModelStatus,
};
use std::path::Path;

/// Official BAAI/bge-small-en-v1.5 query instruction prefix.
/// Documents/passages are encoded without a prefix; retrieval queries use this prefix.
pub const BGE_QUERY_PREFIX: &str = "Represent this sentence for searching relevant passages: ";

const MODEL_LICENSE: &str = "MIT (BAAI/bge-small-en-v1.5)";

const REQUIRED_FILES: [&str; 5] = [
    "model.onnx",
    "tokenizer.json",
    "config.json",
    "special_tokens_map.json",
    "tokenizer_config.json",
];

/// L2-normalizes `vec` in place.
pub fn normalize_l2(vec: &mut [f32]) {
    let norm: f32 = vec.iter().map(|x| x * x).sum::<f32>().sqrt();
    if norm > 1e-12 {
        let inv = 1.0 / norm;
        for x in vec {
            *x *= inv;
        }
    }
}

/// Inspects `dir` for required local model files, config dimensions, and SHA-256 verification.
/// Never initiates any network request.
#[must_use]
pub fn inspect_model_dir(dir: &Path, expected_sha256: Option<&str>) -> ModelStatus {
    let dir_str = dir.to_string_lossy().into_owned();
    let mut base = ModelStatus {
        installed: false,
        loaded: false,
        model_id: DEFAULT_MODEL_ID.to_string(),
        model_version: DEFAULT_MODEL_VERSION.to_string(),
        dimensions: DEFAULT_MODEL_DIMS,
        model_dir: dir_str,
        verified: false,
        sha256: None,
        license: MODEL_LICENSE.to_string(),
        error: None,
    };

    if !dir.exists() || !dir.is_dir() {
        base.error = Some(format!("model directory not found: {}", dir.display()));
        return base;
    }

    for file_name in REQUIRED_FILES {
        let p = dir.join(file_name);
        if !p.is_file() {
            base.error = Some(format!("missing required model file: {}", p.display()));
            return base;
        }
    }

    // Verify config.json hidden_size matches expected dimensions
    match std::fs::read_to_string(dir.join("config.json")) {
        Ok(cfg_str) => match serde_json::from_str::<serde_json::Value>(&cfg_str) {
            Ok(val) => {
                let dims = val.get("hidden_size").and_then(|v| v.as_u64()).unwrap_or(0) as usize;
                if dims != DEFAULT_MODEL_DIMS {
                    base.error = Some(format!(
                        "model dimension mismatch in config.json: expected {DEFAULT_MODEL_DIMS}, found {dims}"
                    ));
                    return base;
                }
            }
            Err(e) => {
                base.error = Some(format!("invalid config.json: {e}"));
                return base;
            }
        },
        Err(e) => {
            base.error = Some(format!("failed to read config.json: {e}"));
            return base;
        }
    }

    let onnx_bytes = match std::fs::read(dir.join("model.onnx")) {
        Ok(b) => b,
        Err(e) => {
            base.error = Some(format!("failed to read model.onnx: {e}"));
            return base;
        }
    };
    let actual_sha = chunker::sha256_hex(&onnx_bytes);
    base.installed = true;
    base.sha256 = Some(actual_sha.clone());

    if let Some(expected) = expected_sha256 {
        let exp_clean = expected.trim().to_ascii_lowercase();
        if !exp_clean.is_empty() && actual_sha != exp_clean {
            base.error = Some(format!(
                "model.onnx SHA-256 mismatch: expected {exp_clean}, got {actual_sha}"
            ));
            return base;
        }
    }

    base.verified = true;
    base
}

/// Offline ONNX embedding engine backed by local model & tokenizer files.
pub struct LocalEmbeddingEngine {
    model: TextEmbedding,
    dimensions: usize,
    status: ModelStatus,
}

impl LocalEmbeddingEngine {
    /// Verifies and loads a local model from `dir` without making any network calls.
    pub fn load_from_dir(
        dir: &Path,
        expected_sha256: Option<&str>,
    ) -> Result<(Self, ModelStatus), FindoraError> {
        let mut status = inspect_model_dir(dir, expected_sha256);
        if let Some(ref err) = status.error {
            return Err(FindoraError::ModelUnavailable(err.clone()));
        }

        let onnx_file = std::fs::read(dir.join("model.onnx")).map_err(|e| {
            FindoraError::ModelUnavailable(format!("failed reading model.onnx: {e}"))
        })?;
        let tokenizer_files = TokenizerFiles {
            tokenizer_file: std::fs::read(dir.join("tokenizer.json")).map_err(|e| {
                FindoraError::ModelUnavailable(format!("failed reading tokenizer.json: {e}"))
            })?,
            config_file: std::fs::read(dir.join("config.json")).map_err(|e| {
                FindoraError::ModelUnavailable(format!("failed reading config.json: {e}"))
            })?,
            special_tokens_map_file: std::fs::read(dir.join("special_tokens_map.json")).map_err(
                |e| {
                    FindoraError::ModelUnavailable(format!(
                        "failed reading special_tokens_map.json: {e}"
                    ))
                },
            )?,
            tokenizer_config_file: std::fs::read(dir.join("tokenizer_config.json")).map_err(
                |e| {
                    FindoraError::ModelUnavailable(format!(
                        "failed reading tokenizer_config.json: {e}"
                    ))
                },
            )?,
        };

        let user_model =
            UserDefinedEmbeddingModel::new(onnx_file, tokenizer_files).with_pooling(Pooling::Cls);
        let model =
            TextEmbedding::try_new_from_user_defined(user_model, InitOptionsUserDefined::default())
                .map_err(|e| {
                    FindoraError::ModelUnavailable(format!("ONNX runtime load failed: {e}"))
                })?;

        status.loaded = true;
        Ok((
            Self {
                model,
                dimensions: DEFAULT_MODEL_DIMS,
                status: status.clone(),
            },
            status,
        ))
    }

    /// Returns the model status snapshot.
    #[must_use]
    pub fn status(&self) -> &ModelStatus {
        &self.status
    }

    /// Returns embedding vector dimensions.
    #[must_use]
    pub fn dimensions(&self) -> usize {
        self.dimensions
    }

    /// Embeds a single natural-language search query using the BGE query prefix.
    pub fn embed_query(&mut self, query: &str) -> Result<Vec<f32>, FindoraError> {
        let trimmed = query.trim();
        if trimmed.is_empty() {
            return Err(FindoraError::InvalidConfig(
                "cannot embed an empty query".to_string(),
            ));
        }
        let prefixed = format!("{BGE_QUERY_PREFIX}{trimmed}");
        let mut vecs = self.embed_documents(&[prefixed.as_str()])?;
        vecs.pop()
            .ok_or_else(|| FindoraError::ModelUnavailable("empty embedding output".to_string()))
    }

    /// Embeds a batch of document passages (no query prefix), validating dimensions and L2-normalizing.
    pub fn embed_documents(&mut self, docs: &[&str]) -> Result<Vec<Vec<f32>>, FindoraError> {
        if docs.is_empty() {
            return Ok(Vec::new());
        }

        let sanitized: Vec<&str> = docs
            .iter()
            .map(|d| {
                let t = d.trim();
                if t.is_empty() { " " } else { t }
            })
            .collect();

        let mut embeddings = self.model.embed(sanitized, None).map_err(|e| {
            FindoraError::ModelUnavailable(format!("embedding inference failed: {e}"))
        })?;

        for emb in &mut embeddings {
            if emb.len() != self.dimensions {
                return Err(FindoraError::ModelUnavailable(format!(
                    "unexpected embedding dimensions: expected {}, got {}",
                    self.dimensions,
                    emb.len()
                )));
            }
            normalize_l2(emb);
        }

        Ok(embeddings)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use findora_common::DEFAULT_MODEL_ONNX_SHA256;
    use std::path::PathBuf;

    fn repo_model_dir() -> PathBuf {
        PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("..")
            .join("..")
            .join("models")
            .join("bge-small-en-v1.5")
    }

    #[test]
    fn missing_corrupted_invalid_checksum_and_wrong_dims_fail_cleanly() {
        let base = std::env::temp_dir().join("findora_emb_err_tests");
        let _ = std::fs::remove_dir_all(&base);
        std::fs::create_dir_all(&base).expect("mkdir");

        // 1. Missing directory
        let missing = base.join("missing");
        assert!(LocalEmbeddingEngine::load_from_dir(&missing, None).is_err());

        // 2. Wrong dimensions in config.json
        let bad_dims = base.join("bad_dims");
        std::fs::create_dir_all(&bad_dims).expect("mkdir");
        for f in REQUIRED_FILES {
            std::fs::write(bad_dims.join(f), b"{}").expect("write");
        }
        std::fs::write(bad_dims.join("config.json"), r#"{"hidden_size": 768}"#).expect("cfg");
        let st_dims = inspect_model_dir(&bad_dims, None);
        assert!(!st_dims.verified);
        assert!(
            st_dims
                .error
                .unwrap_or_default()
                .contains("dimension mismatch")
        );

        // 3. Invalid checksum
        let bad_sha = base.join("bad_sha");
        std::fs::create_dir_all(&bad_sha).expect("mkdir");
        for f in REQUIRED_FILES {
            std::fs::write(bad_sha.join(f), b"{}").expect("write");
        }
        std::fs::write(bad_sha.join("config.json"), r#"{"hidden_size": 384}"#).expect("cfg");
        let st_sha = inspect_model_dir(&bad_sha, Some("deadbeef"));
        assert!(!st_sha.verified);
        assert!(
            st_sha
                .error
                .unwrap_or_default()
                .contains("SHA-256 mismatch")
        );

        // 4. Corrupted ONNX & tokenizer
        assert!(LocalEmbeddingEngine::load_from_dir(&bad_sha, None).is_err());

        let _ = std::fs::remove_dir_all(&base);
    }

    #[test]
    fn local_model_loads_verifies_checksum_and_embeds_normalized_vectors() {
        let model_dir = repo_model_dir();
        if !model_dir.exists() {
            // Skip gracefully if local model assets are not present on CI runner.
            return;
        }

        let (mut engine, status) =
            LocalEmbeddingEngine::load_from_dir(&model_dir, Some(DEFAULT_MODEL_ONNX_SHA256))
                .expect("local model should load cleanly");
        assert!(status.installed);
        assert!(status.verified);
        assert!(status.loaded);
        assert_eq!(engine.dimensions(), 384);

        let q = engine
            .embed_query("freelance rice shop billing")
            .expect("query embed");
        assert_eq!(q.len(), 384);
        let q_norm: f32 = q.iter().map(|x| x * x).sum::<f32>().sqrt();
        assert!((q_norm - 1.0).abs() < 1e-3);

        let docs = engine
            .embed_documents(&[
                "Client invoice and POS system for rice merchant",
                "TCP/IP routing and BGP syllabus",
                "",
            ])
            .expect("batch embed");
        assert_eq!(docs.len(), 3);

        let sim_rice: f32 = q.iter().zip(docs[0].iter()).map(|(a, b)| a * b).sum();
        let sim_net: f32 = q.iter().zip(docs[1].iter()).map(|(a, b)| a * b).sum();
        assert!(
            sim_rice > sim_net,
            "expected rice shop doc ({sim_rice}) > networks doc ({sim_net})"
        );
    }
}
