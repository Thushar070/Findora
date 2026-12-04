use findora_common::{
    EmbeddingProgressEvent, LauncherSettings, ModelProfile, ModelStatus, default_model_dir,
};
use findora_embeddings::LocalEmbeddingEngine;
use findora_embeddings::chunker::{chunk_document, is_code_extension};
use findora_storage::{ChunkVectorInput, Storage};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use tauri::{AppHandle, Emitter};

fn embedding_cache_key(status: &ModelStatus, settings: &LauncherSettings) -> String {
    let sha = status.sha256.as_deref().unwrap_or(&status.model_version);
    let profile = effective_model_profile(settings);
    let prefix = profile.query_prefix.as_deref().unwrap_or("");
    format!(
        "{}|{}|{}|{}:{}:{}|norm={}|prefix={}",
        status.model_id,
        sha,
        status.dimensions,
        settings.chunk_config.chunk_chars,
        settings.chunk_config.overlap_chars,
        settings.chunk_config.min_chunk_chars,
        profile.normalize,
        prefix
    )
}

/// Resolves the effective [`ModelProfile`] taking legacy `model_dir`/`expected_model_sha256` into account.
#[must_use]
pub fn effective_model_profile(settings: &LauncherSettings) -> ModelProfile {
    let mut profile = settings.model_profile.clone();
    if profile.model_dir.is_none() && settings.model_dir.is_some() {
        profile.model_dir = settings.model_dir.clone();
    }
    if profile.expected_sha256.is_none() && settings.expected_model_sha256.is_some() {
        profile.expected_sha256 = settings.expected_model_sha256.clone();
    }
    profile
}

/// Resolves the configured or default local model directory.
#[must_use]
pub fn resolve_model_dir(settings: &LauncherSettings) -> PathBuf {
    let profile = effective_model_profile(settings);
    profile
        .model_dir
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(PathBuf::from)
        .unwrap_or_else(default_model_dir)
}

/// Thread-safe holder for the optional local ONNX embedding engine.
pub struct ModelRuntime {
    engine: Option<LocalEmbeddingEngine>,
    status: ModelStatus,
}

impl ModelRuntime {
    /// Returns an unconfigured keyword-only runtime without loading ONNX or touching disk.
    #[must_use]
    pub fn unconfigured() -> Self {
        Self {
            engine: None,
            status: ModelStatus {
                installed: false,
                loaded: false,
                model_id: findora_common::DEFAULT_MODEL_ID.to_string(),
                model_version: findora_common::DEFAULT_MODEL_VERSION.to_string(),
                dimensions: findora_common::DEFAULT_MODEL_DIMS,
                model_dir: String::new(),
                verified: false,
                sha256: None,
                license: "None (Keyword-only)".to_string(),
                error: None,
            },
        }
    }

    /// Initializes model status from `dir` and `profile` without crashing if model files are absent.
    #[must_use]
    pub fn from_profile(dir: &Path, profile: &ModelProfile) -> Self {
        match LocalEmbeddingEngine::load_from_profile(dir, profile) {
            Ok((engine, status)) => Self {
                engine: Some(engine),
                status,
            },
            Err(err) => {
                let mut status = findora_embeddings::inspect_model_profile(dir, profile);
                if status.error.is_none() {
                    status.error = Some(err.to_string());
                }
                Self {
                    engine: None,
                    status,
                }
            }
        }
    }

    /// Reloads the model from `dir` with `profile`.
    pub fn reload_profile(&mut self, dir: &Path, profile: &ModelProfile) -> ModelStatus {
        self.engine = None;
        let next = Self::from_profile(dir, profile);
        self.engine = next.engine;
        self.status = next.status;
        self.status.clone()
    }

    /// Unloads the ONNX model from memory to free RAM.
    pub fn unload(&mut self) -> ModelStatus {
        self.engine = None;
        self.status.loaded = false;
        self.status.clone()
    }

    #[must_use]
    pub fn status(&self) -> ModelStatus {
        self.status.clone()
    }

    #[must_use]
    pub fn is_loaded(&self) -> bool {
        self.engine.is_some()
    }

    pub fn embed_query(&mut self, query: &str) -> Result<Vec<f32>, String> {
        let Some(engine) = self.engine.as_mut() else {
            return Err("embedding model is not loaded".to_string());
        };
        engine.embed_query(query).map_err(|e| e.to_string())
    }

    pub fn embed_documents(&mut self, docs: &[&str]) -> Result<Vec<Vec<f32>>, String> {
        let Some(engine) = self.engine.as_mut() else {
            return Err("embedding model is not loaded".to_string());
        };
        engine.embed_documents(docs).map_err(|e| e.to_string())
    }
}

/// Coordinates background chunking and embedding generation without blocking the UI.
#[derive(Default)]
pub struct EmbeddingCoordinator {
    stop_flag: Mutex<Option<Arc<AtomicBool>>>,
    paused: AtomicBool,
}

impl EmbeddingCoordinator {
    pub fn pause(&self) {
        self.paused.store(true, Ordering::Relaxed);
        self.cancel();
    }

    pub fn resume(&self) {
        self.paused.store(false, Ordering::Relaxed);
    }

    pub fn is_paused(&self) -> bool {
        self.paused.load(Ordering::Relaxed)
    }

    pub fn cancel(&self) {
        if let Ok(guard) = self.stop_flag.lock()
            && let Some(flag) = guard.as_ref()
        {
            flag.store(true, Ordering::Relaxed);
        }
    }

    fn try_start(&self) -> Result<Arc<AtomicBool>, String> {
        let mut guard = self
            .stop_flag
            .lock()
            .map_err(|_| "embedding coordinator lock poisoned".to_string())?;
        if guard.is_some() {
            return Err("embedding indexing is already running".to_string());
        }
        self.paused.store(false, Ordering::Relaxed);
        let flag = Arc::new(AtomicBool::new(false));
        *guard = Some(Arc::clone(&flag));
        Ok(flag)
    }

    fn finish(&self) {
        if let Ok(mut guard) = self.stop_flag.lock() {
            *guard = None;
        }
    }
}

fn emit_emb_progress(app: &AppHandle, ev: EmbeddingProgressEvent) {
    if let Err(err) = app.emit("embedding-progress", &ev) {
        eprintln!("[findora] failed to emit embedding-progress: {err}");
    }
}

/// Spawns incremental chunking & embedding generation on a background thread.
pub fn spawn_embedding_job(
    app: AppHandle,
    coordinator: Arc<EmbeddingCoordinator>,
    storage: Arc<Mutex<Storage>>,
    model: Arc<Mutex<ModelRuntime>>,
    index_generation: Arc<AtomicU64>,
    settings: LauncherSettings,
    root_id: Option<i64>,
) -> Result<(), String> {
    {
        let rt = model
            .lock()
            .map_err(|_| "model lock poisoned".to_string())?;
        if !rt.is_loaded() {
            return Err(rt
                .status()
                .error
                .unwrap_or_else(|| "embedding model is not loaded".to_string()));
        }
    }

    let stop_flag = coordinator.try_start()?;

    tauri::async_runtime::spawn_blocking(move || {
        let res = run_embedding_loop(
            &app,
            &coordinator,
            &storage,
            &model,
            &index_generation,
            &settings,
            root_id,
            &stop_flag,
        );
        coordinator.finish();
        if let Err(err) = res {
            emit_emb_progress(
                &app,
                EmbeddingProgressEvent {
                    status: "failed".to_string(),
                    files_processed: 0,
                    chunks_embedded: 0,
                    errors_count: 1,
                    message: Some(err),
                },
            );
        }
    });

    Ok(())
}

#[allow(clippy::too_many_arguments)]
fn run_embedding_loop(
    app: &AppHandle,
    coordinator: &EmbeddingCoordinator,
    storage: &Arc<Mutex<Storage>>,
    model: &Arc<Mutex<ModelRuntime>>,
    index_generation: &Arc<AtomicU64>,
    settings: &LauncherSettings,
    root_id: Option<i64>,
    stop_flag: &AtomicBool,
) -> Result<(), String> {
    let batch_limit = settings.embedding_batch_size.clamp(1, 32);
    let mut files_processed = 0i64;
    let mut chunks_embedded = 0i64;
    let mut errors_count = 0i64;
    let mut last_emit = Instant::now();

    emit_emb_progress(
        app,
        EmbeddingProgressEvent {
            status: "running".to_string(),
            files_processed,
            chunks_embedded,
            errors_count,
            message: None,
        },
    );

    loop {
        if stop_flag.load(Ordering::Relaxed) {
            let st = if coordinator.is_paused() {
                "paused"
            } else {
                "cancelled"
            };
            emit_emb_progress(
                app,
                EmbeddingProgressEvent {
                    status: st.to_string(),
                    files_processed,
                    chunks_embedded,
                    errors_count,
                    message: None,
                },
            );
            return Ok(());
        }

        let model_st = {
            let rt = model
                .lock()
                .map_err(|_| "model lock poisoned".to_string())?;
            rt.status()
        };
        let active_model_id = model_st.model_id.clone();
        let active_dims = model_st.dimensions;
        let cache_key = embedding_cache_key(&model_st, settings);

        let candidates = {
            let db = storage
                .lock()
                .map_err(|_| "storage lock poisoned".to_string())?;
            db.entries_needing_embedding(root_id, &active_model_id, active_dims, 8)
                .map_err(|e| e.to_string())?
        };

        if candidates.is_empty() {
            break;
        }

        for cand in candidates {
            if stop_flag.load(Ordering::Relaxed) {
                break;
            }

            let is_code = is_code_extension(cand.extension.as_deref());
            let chunks = chunk_document(&cand.extracted_text, is_code, &settings.chunk_config);
            if chunks.is_empty() {
                let mut db = storage
                    .lock()
                    .map_err(|_| "storage lock poisoned".to_string())?;
                let _ = db.replace_entry_chunks_and_vectors(
                    cand.entry_id,
                    cand.root_id,
                    &cand.content_hash,
                    &active_model_id,
                    active_dims,
                    &[],
                );
                files_processed += 1;
                continue;
            }

            let mut chunk_inputs: Vec<ChunkVectorInput> = Vec::with_capacity(chunks.len());
            let mut failed_entry = false;

            // Check persistent embedding_cache first so unchanged chunks skip ONNX inference.
            let text_hashes: Vec<&str> = chunks.iter().map(|c| c.text_hash.as_str()).collect();
            let cached_vecs = {
                let db = storage
                    .lock()
                    .map_err(|_| "storage lock poisoned".to_string())?;
                db.lookup_embedding_cache_batch(&text_hashes, &cache_key, active_dims)
                    .unwrap_or_default()
            };

            let mut missing_indices = Vec::new();
            let mut resolved_vecs: Vec<Option<Vec<f32>>> = vec![None; chunks.len()];
            for (idx, c) in chunks.iter().enumerate() {
                if let Some(vec) = cached_vecs.get(&c.text_hash) {
                    resolved_vecs[idx] = Some(vec.clone());
                } else {
                    missing_indices.push(idx);
                }
            }

            // Embed only cache-missing chunks in bounded mini-batches without holding SQLite lock.
            let mut newly_computed: Vec<(String, Vec<f32>)> =
                Vec::with_capacity(missing_indices.len());
            for slice in missing_indices.chunks(batch_limit) {
                if stop_flag.load(Ordering::Relaxed) {
                    failed_entry = true;
                    break;
                }
                let texts: Vec<&str> = slice.iter().map(|&idx| chunks[idx].text.as_str()).collect();
                let vecs = {
                    let mut rt = model
                        .lock()
                        .map_err(|_| "model lock poisoned".to_string())?;
                    rt.embed_documents(&texts)
                };

                match vecs {
                    Ok(embeddings) => {
                        for (&idx, emb) in slice.iter().zip(embeddings) {
                            newly_computed.push((chunks[idx].text_hash.clone(), emb.clone()));
                            resolved_vecs[idx] = Some(emb);
                        }
                    }
                    Err(err) => {
                        eprintln!(
                            "[findora] embedding error for entry {}: {err}",
                            cand.entry_id
                        );
                        errors_count += 1;
                        failed_entry = true;
                        break;
                    }
                }
                std::thread::sleep(Duration::from_millis(2));
            }

            if !failed_entry {
                for (c, maybe_emb) in chunks.into_iter().zip(resolved_vecs) {
                    if let Some(emb) = maybe_emb {
                        chunk_inputs.push(ChunkVectorInput {
                            chunk_index: c.chunk_index,
                            start_char: c.start_char,
                            end_char: c.end_char,
                            text_hash: c.text_hash,
                            content_text: c.text,
                            embedding: emb,
                        });
                    }
                }
                let mut db = storage
                    .lock()
                    .map_err(|_| "storage lock poisoned".to_string())?;
                if !newly_computed.is_empty() {
                    let cache_refs: Vec<(&str, &[f32])> = newly_computed
                        .iter()
                        .map(|(h, v)| (h.as_str(), v.as_slice()))
                        .collect();
                    let _ = db.store_embedding_cache_batch(&cache_refs, &cache_key, active_dims);
                }
                if db
                    .replace_entry_chunks_and_vectors(
                        cand.entry_id,
                        cand.root_id,
                        &cand.content_hash,
                        &active_model_id,
                        active_dims,
                        &chunk_inputs,
                    )
                    .map_err(|e| e.to_string())?
                {
                    chunks_embedded += chunk_inputs.len() as i64;
                    index_generation.fetch_add(1, Ordering::Relaxed);
                }
                files_processed += 1;
            }
        }

        if last_emit.elapsed() >= Duration::from_millis(200) {
            emit_emb_progress(
                app,
                EmbeddingProgressEvent {
                    status: "running".to_string(),
                    files_processed,
                    chunks_embedded,
                    errors_count,
                    message: None,
                },
            );
            last_emit = Instant::now();
        }
    }

    emit_emb_progress(
        app,
        EmbeddingProgressEvent {
            status: "completed".to_string(),
            files_processed,
            chunks_embedded,
            errors_count,
            message: None,
        },
    );
    Ok(())
}
