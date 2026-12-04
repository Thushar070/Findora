//! Local offline ONNX embedding engine and model verification for Findora.

pub mod chunker;

use fastembed::{
    InitOptionsUserDefined, Pooling, TextEmbedding, TokenizerFiles, UserDefinedEmbeddingModel,
};
use findora_common::{
    DEFAULT_MODEL_DIMS, DEFAULT_MODEL_ID, DEFAULT_MODEL_VERSION, FindoraError, ModelPooling,
    ModelProfile, ModelStatus,
};
use std::path::Path;

/// Official BAAI/bge-small-en-v1.5 query instruction prefix.
/// Documents/passages are encoded without a prefix; retrieval queries use this prefix.
pub const BGE_QUERY_PREFIX: &str = "Represent this sentence for searching relevant passages: ";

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

fn resolve_pooling(pooling: ModelPooling, model_id: &str) -> Pooling {
    match pooling {
        ModelPooling::Cls => Pooling::Cls,
        ModelPooling::Mean => Pooling::Mean,
        ModelPooling::Auto => {
            if model_id.to_ascii_lowercase().contains("bge") {
                Pooling::Cls
            } else {
                Pooling::Mean
            }
        }
    }
}

/// Inspects `dir` against `profile` for required local ONNX model files, dynamic dimensions,
/// and optional SHA-256 verification. Never initiates any network request.
#[must_use]
pub fn inspect_model_profile(dir: &Path, profile: &ModelProfile) -> ModelStatus {
    let dir_str = dir.to_string_lossy().into_owned();
    let model_id = if profile.model_id.trim().is_empty() {
        DEFAULT_MODEL_ID.to_string()
    } else {
        profile.model_id.trim().to_string()
    };
    let mut base = ModelStatus {
        installed: false,
        loaded: false,
        model_id: model_id.clone(),
        model_version: DEFAULT_MODEL_VERSION.to_string(),
        dimensions: DEFAULT_MODEL_DIMS,
        model_dir: dir_str,
        verified: false,
        sha256: None,
        license: format!("Local ONNX ({model_id})"),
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

    match std::fs::read_to_string(dir.join("config.json")) {
        Ok(cfg_str) => match serde_json::from_str::<serde_json::Value>(&cfg_str) {
            Ok(val) => {
                let dims = val.get("hidden_size").and_then(|v| v.as_u64()).unwrap_or(0) as usize;
                if !(64..=4096).contains(&dims) {
                    base.error = Some(format!(
                        "unsupported or missing hidden_size in config.json: found {dims} (expected 64..=4096)"
                    ));
                    return base;
                }
                base.dimensions = dims;
                if let Some(arch) = val
                    .get("model_type")
                    .and_then(|v| v.as_str())
                    .filter(|s| !s.is_empty())
                {
                    base.model_version = arch.to_string();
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

    let actual_sha = match chunker::sha256_file_hex(&dir.join("model.onnx")) {
        Ok(h) => h,
        Err(e) => {
            base.error = Some(format!("failed to read model.onnx: {e}"));
            return base;
        }
    };
    base.installed = true;
    base.sha256 = Some(actual_sha.clone());

    if let Some(ref expected) = profile.expected_sha256 {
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

/// Inspects `dir` for the default model profile.
#[must_use]
pub fn inspect_model_dir(dir: &Path, expected_sha256: Option<&str>) -> ModelStatus {
    let profile = ModelProfile {
        expected_sha256: expected_sha256.map(str::to_string),
        ..ModelProfile::default()
    };
    inspect_model_profile(dir, &profile)
}

/// Offline ONNX embedding engine backed by local model & tokenizer files.
pub struct LocalEmbeddingEngine {
    model: TextEmbedding,
    dimensions: usize,
    normalize: bool,
    query_prefix: Option<String>,
    status: ModelStatus,
}

impl LocalEmbeddingEngine {
    /// Verifies, loads, and sample-tests a local model from `dir` using `profile`.
    pub fn load_from_profile(
        dir: &Path,
        profile: &ModelProfile,
    ) -> Result<(Self, ModelStatus), FindoraError> {
        let mut status = inspect_model_profile(dir, profile);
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

        let pooling = resolve_pooling(profile.pooling, &status.model_id);
        let cpus = std::thread::available_parallelism()
            .map(|n| n.get())
            .unwrap_or(2);
        let intra_threads = (cpus / 2).clamp(1, 4);
        let max_len = profile.max_length.clamp(64, 2048);
        let user_model =
            UserDefinedEmbeddingModel::new(onnx_file, tokenizer_files).with_pooling(pooling);
        let init_opts = InitOptionsUserDefined::new()
            .with_intra_threads(intra_threads)
            .with_max_length(max_len);
        let mut model =
            TextEmbedding::try_new_from_user_defined(user_model, init_opts).map_err(|e| {
                FindoraError::ModelUnavailable(format!("ONNX runtime load failed: {e}"))
            })?;

        // Run a sample inference to verify tensor compatibility and actual output dimensions
        let probe = model
            .embed(vec!["Findora model validation test"], None)
            .map_err(|e| {
                FindoraError::ModelUnavailable(format!("sample inference validation failed: {e}"))
            })?;
        let actual_dims = probe.first().map(|v| v.len()).unwrap_or(0);
        if actual_dims == 0 {
            return Err(FindoraError::ModelUnavailable(
                "sample inference returned empty embedding vector".to_string(),
            ));
        }
        if actual_dims != status.dimensions {
            return Err(FindoraError::ModelUnavailable(format!(
                "output tensor dimension mismatch: config.json says {}, inference produced {}",
                status.dimensions, actual_dims
            )));
        }

        status.loaded = true;
        Ok((
            Self {
                model,
                dimensions: actual_dims,
                normalize: profile.normalize,
                query_prefix: profile
                    .query_prefix
                    .as_deref()
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .map(str::to_string),
                status: status.clone(),
            },
            status,
        ))
    }

    /// Verifies and loads a local model from `dir` using the default profile.
    pub fn load_from_dir(
        dir: &Path,
        expected_sha256: Option<&str>,
    ) -> Result<(Self, ModelStatus), FindoraError> {
        let profile = ModelProfile {
            expected_sha256: expected_sha256.map(str::to_string),
            ..ModelProfile::default()
        };
        Self::load_from_profile(dir, &profile)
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

    /// Embeds a single natural-language search query using the configured query prefix (if any).
    pub fn embed_query(&mut self, query: &str) -> Result<Vec<f32>, FindoraError> {
        let trimmed = query.trim();
        if trimmed.is_empty() {
            return Err(FindoraError::InvalidConfig(
                "cannot embed an empty query".to_string(),
            ));
        }
        let input = match &self.query_prefix {
            Some(prefix) => format!("{prefix} {trimmed}"),
            None => trimmed.to_string(),
        };
        let mut vecs = self.embed_documents(&[input.as_str()])?;
        vecs.pop()
            .ok_or_else(|| FindoraError::ModelUnavailable("empty embedding output".to_string()))
    }

    /// Embeds a batch of document passages (no query prefix), validating dimensions and optionally L2-normalizing.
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
            if self.normalize {
                normalize_l2(emb);
            }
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

        // 2. Unsupported dimensions in config.json (outside 64..=4096)
        let bad_dims = base.join("bad_dims");
        std::fs::create_dir_all(&bad_dims).expect("mkdir");
        for f in REQUIRED_FILES {
            std::fs::write(bad_dims.join(f), b"{}").expect("write");
        }
        std::fs::write(bad_dims.join("config.json"), r#"{"hidden_size": 8}"#).expect("cfg");
        let st_dims = inspect_model_dir(&bad_dims, None);
        assert!(!st_dims.verified);
        assert!(
            st_dims
                .error
                .unwrap_or_default()
                .contains("unsupported or missing hidden_size")
        );

        // 2b. Custom 768-dim model is accepted by inspect_model_profile
        std::fs::write(bad_dims.join("config.json"), r#"{"hidden_size": 768}"#).expect("cfg768");
        let custom_profile = ModelProfile {
            model_id: "custom/768-model".to_string(),
            expected_sha256: None,
            ..ModelProfile::default()
        };
        let st_768 = inspect_model_profile(&bad_dims, &custom_profile);
        assert!(st_768.verified);
        assert_eq!(st_768.dimensions, 768);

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
