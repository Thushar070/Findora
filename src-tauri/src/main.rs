#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod actions;
mod embedder;
mod instance;
mod portal;
mod scanner;

use ashpd::desktop::file_chooser::SelectedFiles;
use embedder::{EmbeddingCoordinator, ModelRuntime, effective_model_profile, resolve_model_dir};
use findora_common::{
    CacheStats, ChunkConfig, EmbeddingIndexStats, ExclusionConfig, ExclusionRule, ExtractionConfig,
    LauncherSettings, ModelProfile, ModelStatus, RootSummary, SearchFilters, SearchMode,
    SearchResponse, ShortcutStatus, SyncStatusPayload, default_database_path,
    default_settings_path, detect_shortcut_conflict, load_settings, redact_path_for_diagnostics,
    redact_text_for_diagnostics, save_settings, validate_shortcut_trigger,
};
use findora_filesystem::{ExclusionMatcher, validate_root_candidate};
use findora_search::{BoundedQueryCache, QueryCacheKey, execute_hybrid_search};
use findora_storage::Storage;
use findora_sync::{EmbedBatchFn, SyncContext, WatcherPool};
use scanner::ScanCoordinator;
use serde::Serialize;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;
use tauri::{AppHandle, Emitter, Manager, State, WebviewWindow, WindowEvent};
use tokio::sync::watch;

struct AppState {
    settings_path: PathBuf,
    settings: Mutex<LauncherSettings>,
    shortcut_status: Mutex<ShortcutStatus>,
    shortcut_tx: watch::Sender<Option<String>>,
    storage: Arc<Mutex<Storage>>,
    read_storage: Arc<Mutex<Storage>>,
    coordinator: Arc<ScanCoordinator>,
    model: Arc<Mutex<ModelRuntime>>,
    emb_coordinator: Arc<EmbeddingCoordinator>,
    watcher_pool: Arc<Mutex<WatcherPool>>,
    index_generation: Arc<AtomicU64>,
    query_cache: Arc<Mutex<BoundedQueryCache>>,
}

#[derive(Debug, Clone, Serialize)]
struct LauncherStatePayload {
    settings: LauncherSettings,
    shortcut_status: ShortcutStatus,
    roots: Vec<RootSummary>,
    model_status: ModelStatus,
    embedding_stats: EmbeddingIndexStats,
    sync_status: SyncStatusPayload,
}

fn make_optional_embed_fn(model: Arc<Mutex<ModelRuntime>>) -> EmbedBatchFn {
    Arc::new(move |texts: &[&str]| {
        let mut rt = model
            .lock()
            .map_err(|_| "model lock poisoned".to_string())?;
        if !rt.is_loaded() {
            return Err("embedding model not loaded".to_string());
        }
        rt.embed_documents(texts)
    })
}

fn build_sync_context(state: &AppState, settings: &LauncherSettings) -> SyncContext {
    SyncContext {
        storage: Arc::clone(&state.storage),
        exclusions: settings.exclusions.clone(),
        extraction_config: ExtractionConfig::default(),
        chunk_config: ChunkConfig::default(),
        embed_batch: Some(make_optional_embed_fn(Arc::clone(&state.model))),
    }
}

fn build_sync_status(
    state: &AppState,
    monitoring_enabled: bool,
) -> Result<SyncStatusPayload, String> {
    let db = state
        .read_storage
        .lock()
        .map_err(|_| "read storage lock poisoned".to_string())?;
    let roots_list = db.list_roots().map_err(|e| e.to_string())?;
    let pool = state
        .watcher_pool
        .lock()
        .map_err(|_| "watcher pool lock poisoned".to_string())?;
    let roots = roots_list
        .into_iter()
        .map(|r| pool.status_for(r.id, &db))
        .collect();
    Ok(SyncStatusPayload {
        monitoring_enabled,
        roots,
    })
}

fn start_root_watcher_if_enabled(
    state: &AppState,
    root_id: i64,
    root_path: &str,
    settings: &LauncherSettings,
) -> Result<(), String> {
    if !settings.monitoring_enabled {
        return Ok(());
    }
    let ctx = build_sync_context(state, settings);
    let debounce = Duration::from_millis(settings.debounce_ms.clamp(50, 5_000));
    let mut pool = state
        .watcher_pool
        .lock()
        .map_err(|_| "watcher pool lock poisoned".to_string())?;
    pool.start_root(ctx, root_id, PathBuf::from(root_path), debounce);
    Ok(())
}

fn sync_watchers_to_settings(state: &AppState, settings: &LauncherSettings) -> Result<(), String> {
    if !settings.monitoring_enabled {
        let mut pool = state
            .watcher_pool
            .lock()
            .map_err(|_| "watcher pool lock poisoned".to_string())?;
        pool.stop_all();
        return Ok(());
    }
    let roots = {
        let db = state
            .storage
            .lock()
            .map_err(|_| "storage lock poisoned".to_string())?;
        db.list_roots().map_err(|e| e.to_string())?
    };
    let ctx = build_sync_context(state, settings);
    let debounce = Duration::from_millis(settings.debounce_ms.clamp(50, 5_000));
    let mut pool = state
        .watcher_pool
        .lock()
        .map_err(|_| "watcher pool lock poisoned".to_string())?;
    pool.stop_all();
    for root in roots {
        if !root.paused {
            pool.start_root(ctx.clone(), root.id, PathBuf::from(&root.path), debounce);
        }
    }
    Ok(())
}

#[tauri::command]
async fn get_launcher_state(
    state: State<'_, Arc<AppState>>,
) -> Result<LauncherStatePayload, String> {
    let st = Arc::clone(&state);
    tauri::async_runtime::spawn_blocking(move || {
        let settings = st
            .settings
            .lock()
            .map_err(|_| "settings lock poisoned".to_string())?
            .clone();
        let shortcut_status = st
            .shortcut_status
            .lock()
            .map_err(|_| "shortcut status lock poisoned".to_string())?
            .clone();
        let model_status = st
            .model
            .lock()
            .map_err(|_| "model lock poisoned".to_string())?
            .status();
        let (roots, embedding_stats) = {
            let db = st
                .read_storage
                .lock()
                .map_err(|_| "read storage lock poisoned".to_string())?;
            let roots = db.list_roots().map_err(|e| e.to_string())?;
            let stats = db
                .embedding_index_stats(&model_status.model_id, model_status.dimensions)
                .map_err(|e| e.to_string())?;
            (roots, stats)
        };
        let sync_status = build_sync_status(&st, settings.monitoring_enabled)?;
        Ok(LauncherStatePayload {
            settings,
            shortcut_status,
            roots,
            model_status,
            embedding_stats,
            sync_status,
        })
    })
    .await
    .map_err(|e| format!("get_launcher_state task failed: {e}"))?
}

#[tauri::command]
fn hide_launcher(window: WebviewWindow) -> Result<(), String> {
    window.hide().map_err(|e| e.to_string())
}

#[tauri::command]
fn show_launcher(app: AppHandle) {
    present_main_window(&app);
}

#[tauri::command]
fn check_shortcut_conflict(trigger: String) -> Option<String> {
    detect_shortcut_conflict(&trigger)
}

#[tauri::command]
async fn update_settings(
    state: State<'_, Arc<AppState>>,
    mut new_settings: LauncherSettings,
) -> Result<LauncherSettings, String> {
    let st = Arc::clone(&state);
    tauri::async_runtime::spawn_blocking(move || {
        if new_settings.shortcut_enabled {
            validate_shortcut_trigger(&new_settings.shortcut).map_err(|e| e.to_string())?;
        }
        new_settings.search_result_limit = new_settings.search_result_limit.clamp(5, 100);
        new_settings.debounce_ms = new_settings.debounce_ms.clamp(50, 5_000);
        new_settings.embedding_batch_size = new_settings.embedding_batch_size.clamp(1, 32);

        let mut guard = st
            .settings
            .lock()
            .map_err(|_| "settings lock poisoned".to_string())?;
        let shortcut_changed = guard.shortcut_enabled != new_settings.shortcut_enabled
            || guard.shortcut != new_settings.shortcut;
        let watcher_settings_changed = guard.monitoring_enabled != new_settings.monitoring_enabled
            || guard.debounce_ms != new_settings.debounce_ms
            || guard.exclusions != new_settings.exclusions;
        let exclusions_changed = guard.exclusions != new_settings.exclusions;
        save_settings(&st.settings_path, &new_settings).map_err(|e| e.to_string())?;
        *guard = new_settings.clone();
        drop(guard);

        if exclusions_changed {
            st.index_generation.fetch_add(1, Ordering::Relaxed);
        }
        if shortcut_changed {
            let next_trig =
                if new_settings.shortcut_enabled && !new_settings.shortcut.trim().is_empty() {
                    Some(new_settings.shortcut.clone())
                } else {
                    None
                };
            let _ = st.shortcut_tx.send(next_trig);
        }
        if watcher_settings_changed {
            sync_watchers_to_settings(&st, &new_settings)?;
        }
        Ok(new_settings)
    })
    .await
    .map_err(|e| format!("update_settings task failed: {e}"))?
}

#[tauri::command]
async fn get_sync_status(state: State<'_, Arc<AppState>>) -> Result<SyncStatusPayload, String> {
    let st = Arc::clone(&state);
    tauri::async_runtime::spawn_blocking(move || {
        let monitoring_enabled = st
            .settings
            .lock()
            .map_err(|_| "settings lock poisoned".to_string())?
            .monitoring_enabled;
        build_sync_status(&st, monitoring_enabled)
    })
    .await
    .map_err(|e| format!("get_sync_status task failed: {e}"))?
}

#[tauri::command]
fn set_monitoring_enabled(
    state: State<'_, Arc<AppState>>,
    enabled: bool,
) -> Result<SyncStatusPayload, String> {
    let updated = {
        let mut guard = state
            .settings
            .lock()
            .map_err(|_| "settings lock poisoned".to_string())?;
        let mut next = guard.clone();
        next.monitoring_enabled = enabled;
        save_settings(&state.settings_path, &next).map_err(|e| e.to_string())?;
        *guard = next.clone();
        next
    };
    sync_watchers_to_settings(&state, &updated)?;
    build_sync_status(&state, updated.monitoring_enabled)
}

#[tauri::command]
async fn trigger_root_reconcile(
    state: State<'_, Arc<AppState>>,
    root_id: i64,
) -> Result<(), String> {
    let st = Arc::clone(&state);
    tauri::async_runtime::spawn_blocking(move || {
        let root = {
            let db = st
                .read_storage
                .lock()
                .map_err(|_| "read storage lock poisoned".to_string())?;
            db.get_root(root_id)
                .map_err(|e| e.to_string())?
                .ok_or_else(|| format!("root {root_id} not found"))?
        };
        if root.paused {
            return Err("cannot reconcile a paused root; resume it first".to_string());
        }
        let settings = st
            .settings
            .lock()
            .map_err(|_| "settings lock poisoned".to_string())?
            .clone();
        let ctx = build_sync_context(&st, &settings);
        let path = PathBuf::from(&root.path);
        scanner::spawn_root_reconcile(
            Arc::clone(&st.coordinator),
            ctx,
            Arc::clone(&st.index_generation),
            root_id,
            path,
        )
    })
    .await
    .map_err(|e| format!("reconcile task failed: {e}"))?
}

#[tauri::command]
fn retry_shortcut_registration(state: State<'_, Arc<AppState>>) -> Result<(), String> {
    let settings = state
        .settings
        .lock()
        .map_err(|_| "settings lock poisoned".to_string())?;
    let next = if settings.shortcut_enabled && !settings.shortcut.trim().is_empty() {
        Some(settings.shortcut.clone())
    } else {
        None
    };
    state
        .shortcut_tx
        .send(next)
        .map_err(|e| format!("failed to trigger shortcut re-registration: {e}"))
}

#[tauri::command]
async fn pick_folder() -> Result<Option<String>, String> {
    let request = SelectedFiles::open_file()
        .title("Select Folder for Findora to Index")
        .directory(true)
        .modal(true);
    let response = request
        .send()
        .await
        .map_err(|e| format!("folder dialog error: {e}"))?
        .response()
        .map_err(|e| format!("folder dialog cancelled or failed: {e}"))?;

    let first_path = response
        .uris()
        .first()
        .and_then(|uri| uri.to_file_path().ok())
        .map(|p| p.to_string_lossy().into_owned());
    Ok(first_path)
}

#[tauri::command]
async fn list_roots(state: State<'_, Arc<AppState>>) -> Result<Vec<RootSummary>, String> {
    let st = Arc::clone(&state);
    tauri::async_runtime::spawn_blocking(move || {
        st.read_storage
            .lock()
            .map_err(|_| "read storage lock poisoned".to_string())?
            .list_roots()
            .map_err(|e| e.to_string())
    })
    .await
    .map_err(|e| format!("list_roots task failed: {e}"))?
}

#[tauri::command]
async fn add_root(
    app: AppHandle,
    state: State<'_, Arc<AppState>>,
    path: String,
) -> Result<RootSummary, String> {
    let st = Arc::clone(&state);
    tauri::async_runtime::spawn_blocking(move || {
        let existing_paths: Vec<String> = {
            let db = st
                .read_storage
                .lock()
                .map_err(|_| "read storage lock poisoned".to_string())?;
            db.list_roots()
                .map_err(|e| e.to_string())?
                .into_iter()
                .map(|r| r.path)
                .collect()
        };

        let validated = validate_root_candidate(std::path::Path::new(&path), &existing_paths)
            .map_err(|e| e.to_string())?;

        let root = {
            let mut db = st
                .storage
                .lock()
                .map_err(|_| "storage lock poisoned".to_string())?;
            db.add_root(
                &validated.display_path,
                &validated.path_bytes,
                &validated.display_name,
            )
            .map_err(|e| e.to_string())?
        };
        st.index_generation.fetch_add(1, Ordering::Relaxed);

        let settings = st
            .settings
            .lock()
            .map_err(|_| "settings lock poisoned".to_string())?
            .clone();

        scanner::spawn_root_scan(
            app,
            Arc::clone(&st.coordinator),
            Arc::clone(&st.storage),
            Arc::clone(&st.index_generation),
            root.id,
            settings.exclusions.clone(),
        )?;

        start_root_watcher_if_enabled(&st, root.id, &root.path, &settings)?;

        Ok(root)
    })
    .await
    .map_err(|e| format!("add_root task failed: {e}"))?
}

#[tauri::command]
async fn start_root_scan(
    app: AppHandle,
    state: State<'_, Arc<AppState>>,
    root_id: i64,
) -> Result<(), String> {
    let st = Arc::clone(&state);
    tauri::async_runtime::spawn_blocking(move || {
        let exclusions = st
            .settings
            .lock()
            .map_err(|_| "settings lock poisoned".to_string())?
            .exclusions
            .clone();

        scanner::spawn_root_scan(
            app,
            Arc::clone(&st.coordinator),
            Arc::clone(&st.storage),
            Arc::clone(&st.index_generation),
            root_id,
            exclusions,
        )
    })
    .await
    .map_err(|e| format!("start_root_scan task failed: {e}"))?
}

#[tauri::command]
async fn pause_root(state: State<'_, Arc<AppState>>, root_id: i64) -> Result<RootSummary, String> {
    let st = Arc::clone(&state);
    tauri::async_runtime::spawn_blocking(move || {
        st.coordinator.cancel_if_running(root_id);
        {
            let mut pool = st
                .watcher_pool
                .lock()
                .map_err(|_| "watcher pool lock poisoned".to_string())?;
            pool.stop_root(root_id);
        }
        let mut db = st
            .storage
            .lock()
            .map_err(|_| "storage lock poisoned".to_string())?;
        db.set_root_paused(root_id, true).map_err(|e| e.to_string())
    })
    .await
    .map_err(|e| format!("pause_root task failed: {e}"))?
}

#[tauri::command]
async fn resume_root(
    app: AppHandle,
    state: State<'_, Arc<AppState>>,
    root_id: i64,
) -> Result<RootSummary, String> {
    let st = Arc::clone(&state);
    tauri::async_runtime::spawn_blocking(move || {
        let updated = {
            let mut db = st
                .storage
                .lock()
                .map_err(|_| "storage lock poisoned".to_string())?;
            db.set_root_paused(root_id, false)
                .map_err(|e| e.to_string())?
        };

        let settings = st
            .settings
            .lock()
            .map_err(|_| "settings lock poisoned".to_string())?
            .clone();

        if !st.coordinator.is_scanning(root_id) {
            scanner::spawn_root_scan(
                app,
                Arc::clone(&st.coordinator),
                Arc::clone(&st.storage),
                Arc::clone(&st.index_generation),
                root_id,
                settings.exclusions.clone(),
            )?;
        }

        start_root_watcher_if_enabled(&st, updated.id, &updated.path, &settings)?;

        Ok(updated)
    })
    .await
    .map_err(|e| format!("resume_root task failed: {e}"))?
}

#[tauri::command]
async fn remove_root(state: State<'_, Arc<AppState>>, root_id: i64) -> Result<(), String> {
    let st = Arc::clone(&state);
    tauri::async_runtime::spawn_blocking(move || {
        st.coordinator.cancel_if_running(root_id);
        {
            let mut pool = st
                .watcher_pool
                .lock()
                .map_err(|_| "watcher pool lock poisoned".to_string())?;
            pool.stop_root(root_id);
        }
        let mut db = st
            .storage
            .lock()
            .map_err(|_| "storage lock poisoned".to_string())?;
        db.remove_root(root_id).map_err(|e| e.to_string())?;
        st.index_generation.fetch_add(1, Ordering::Relaxed);
        Ok(())
    })
    .await
    .map_err(|e| format!("remove_root task failed: {e}"))?
}

#[tauri::command]
async fn search(
    state: State<'_, Arc<AppState>>,
    query: String,
    filters: Option<SearchFilters>,
    mode: Option<SearchMode>,
    limit: Option<usize>,
) -> Result<SearchResponse, String> {
    let st = Arc::clone(&state);
    tauri::async_runtime::spawn_blocking(move || {
        let effective_mode = mode.unwrap_or(SearchMode::Hybrid);
        let eff_filters = filters.unwrap_or_default();
        let eff_limit = limit.unwrap_or(50);
        let idx_gen = st.index_generation.load(Ordering::Relaxed);

        let (model_id, model_dims, model_loaded) = {
            let rt = st
                .model
                .lock()
                .map_err(|_| "model lock poisoned".to_string())?;
            let ms = rt.status();
            (ms.model_id, ms.dimensions, rt.is_loaded())
        };

        if effective_mode == SearchMode::SemanticOnly && !model_loaded {
            return Err(
                "Semantic search is unavailable because no local embedding model is loaded. Switch to Hybrid or Keyword mode, or load a model in Models."
                    .to_string(),
            );
        }

        let cache_key = QueryCacheKey::from_params(
            &query,
            effective_mode,
            &eff_filters,
            eff_limit,
            idx_gen,
            &model_id,
            model_dims,
        );

        if let Ok(mut qc) = st.query_cache.lock()
            && let Some(cached_resp) = qc.get(&cache_key)
        {
            return Ok(cached_resp);
        }

        let query_vec = if effective_mode != SearchMode::KeywordOnly
            && !query.trim().is_empty()
            && model_loaded
        {
            let cached_v = st
                .query_cache
                .lock()
                .ok()
                .and_then(|mut qc| qc.get_query_vec(&query, &model_id, model_dims));
            if let Some(v) = cached_v {
                Some(v)
            } else {
                let mut rt = st
                    .model
                    .lock()
                    .map_err(|_| "model lock poisoned".to_string())?;
                if rt.is_loaded() {
                    let v = rt.embed_query(&query)?;
                    if let Ok(mut qc) = st.query_cache.lock() {
                        qc.insert_query_vec(&query, &model_id, model_dims, v.clone());
                    }
                    Some(v)
                } else {
                    None
                }
            }
        } else {
            None
        };

        let db = st
            .read_storage
            .lock()
            .map_err(|_| "read storage lock poisoned".to_string())?;
        let resp = execute_hybrid_search(
            &db,
            &query,
            query_vec.as_deref(),
            &model_id,
            &eff_filters,
            effective_mode,
            eff_limit,
        )
        .map_err(|e| e.to_string())?;

        if let Ok(mut qc) = st.query_cache.lock() {
            qc.insert(cache_key, resp.clone());
        }
        Ok(resp)
    })
    .await
    .map_err(|e| format!("search task failed: {e}"))?
}

#[tauri::command]
fn get_recommended_exclusions() -> ExclusionConfig {
    ExclusionConfig::recommended()
}

#[tauri::command]
fn preview_exclusion_rule(
    state: State<'_, Arc<AppState>>,
    rule: ExclusionRule,
) -> Result<Vec<String>, String> {
    let cfg = ExclusionConfig {
        rules: vec![rule],
        ..ExclusionConfig::default()
    };
    let matcher = ExclusionMatcher::from_config(&cfg);
    let roots = {
        let db = state
            .storage
            .lock()
            .map_err(|_| "storage lock poisoned".to_string())?;
        db.list_roots().map_err(|e| e.to_string())?
    };

    let mut matches = Vec::new();
    let stop = AtomicBool::new(false);
    for root in roots {
        let root_path = PathBuf::from(&root.path);
        if !root_path.exists() {
            continue;
        }
        let mut stack = vec![root_path.clone()];
        while let Some(dir) = stack.pop() {
            if matches.len() >= 50 || stop.load(std::sync::atomic::Ordering::Relaxed) {
                break;
            }
            let Ok(rd) = std::fs::read_dir(&dir) else {
                continue;
            };
            for entry in rd.flatten() {
                if matches.len() >= 50 {
                    break;
                }
                let path = entry.path();
                let Ok(ft) = entry.file_type() else {
                    continue;
                };
                if ft.is_symlink() {
                    continue;
                }
                let rel = path
                    .strip_prefix(&root_path)
                    .map(|p| p.to_string_lossy().into_owned())
                    .unwrap_or_default();
                let name = entry.file_name();
                if matcher.is_entry_excluded(&rel, &name, ft.is_dir()) {
                    matches.push(format!("{}/{}", root.display_name, rel));
                } else if ft.is_dir() {
                    stack.push(path);
                }
            }
        }
    }
    Ok(matches)
}

#[tauri::command]
async fn apply_exclusions_and_reconcile(state: State<'_, Arc<AppState>>) -> Result<usize, String> {
    let settings = state
        .settings
        .lock()
        .map_err(|_| "settings lock poisoned".to_string())?
        .clone();
    let roots = {
        let db = state
            .storage
            .lock()
            .map_err(|_| "storage lock poisoned".to_string())?;
        db.list_roots().map_err(|e| e.to_string())?
    };
    let ctx = build_sync_context(&state, &settings);
    let count = roots.len();
    let idx_gen = Arc::clone(&state.index_generation);
    tauri::async_runtime::spawn_blocking(move || {
        let stop = AtomicBool::new(false);
        for root in roots {
            if !root.paused {
                let _ = findora_sync::reconcile_root(
                    &ctx,
                    root.id,
                    std::path::Path::new(&root.path),
                    &stop,
                );
            }
        }
        idx_gen.fetch_add(1, Ordering::Relaxed);
    })
    .await
    .map_err(|e| format!("reconcile failed: {e}"))?;
    Ok(count)
}

#[tauri::command]
fn get_model_status(state: State<'_, Arc<AppState>>) -> Result<ModelStatus, String> {
    let rt = state
        .model
        .lock()
        .map_err(|_| "model lock poisoned".to_string())?;
    Ok(rt.status())
}

#[tauri::command]
async fn reload_model(
    app: AppHandle,
    state: State<'_, Arc<AppState>>,
) -> Result<ModelStatus, String> {
    let settings = state
        .settings
        .lock()
        .map_err(|_| "settings lock poisoned".to_string())?
        .clone();
    let profile = effective_model_profile(&settings);
    let dir = resolve_model_dir(&settings);
    let model = Arc::clone(&state.model);

    let status = tauri::async_runtime::spawn_blocking(move || {
        let mut rt = model
            .lock()
            .map_err(|_| "model lock poisoned".to_string())?;
        Ok::<ModelStatus, String>(rt.reload_profile(&dir, &profile))
    })
    .await
    .map_err(|e| format!("model reload task failed: {e}"))??;

    let _ = app.emit("model-status", &status);
    Ok(status)
}

#[tauri::command]
async fn test_model_profile(profile: ModelProfile) -> Result<ModelStatus, String> {
    let dir = profile
        .model_dir
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(PathBuf::from)
        .unwrap_or_else(findora_common::default_model_dir);
    tauri::async_runtime::spawn_blocking(move || {
        match findora_embeddings::LocalEmbeddingEngine::load_from_profile(&dir, &profile) {
            Ok((_engine, status)) => Ok(status),
            Err(err) => {
                let mut st = findora_embeddings::inspect_model_profile(&dir, &profile);
                if st.error.is_none() {
                    st.error = Some(err.to_string());
                }
                Ok(st)
            }
        }
    })
    .await
    .map_err(|e| format!("model test task failed: {e}"))?
}

#[derive(Debug, Clone, Serialize)]
struct SwitchModelResponse {
    status: ModelStatus,
    needs_reembed: bool,
}

#[tauri::command]
async fn switch_model_profile(
    app: AppHandle,
    state: State<'_, Arc<AppState>>,
    profile: ModelProfile,
) -> Result<SwitchModelResponse, String> {
    state.emb_coordinator.cancel();
    let dir = profile
        .model_dir
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(PathBuf::from)
        .unwrap_or_else(findora_common::default_model_dir);

    let model = Arc::clone(&state.model);
    let profile_clone = profile.clone();
    let status = tauri::async_runtime::spawn_blocking(move || {
        let mut rt = model
            .lock()
            .map_err(|_| "model lock poisoned".to_string())?;
        Ok::<ModelStatus, String>(rt.reload_profile(&dir, &profile_clone))
    })
    .await
    .map_err(|e| format!("model switch task failed: {e}"))??;

    if !status.loaded {
        let _ = app.emit("model-status", &status);
        return Err(status
            .error
            .unwrap_or_else(|| "failed to load selected model".to_string()));
    }

    let needs_reembed = {
        let mut db = state
            .storage
            .lock()
            .map_err(|_| "storage lock poisoned".to_string())?;
        db.switch_embedding_model(
            &status.model_id,
            status.dimensions,
            status.sha256.as_deref(),
        )
        .map_err(|e| e.to_string())?
    };

    {
        let mut guard = state
            .settings
            .lock()
            .map_err(|_| "settings lock poisoned".to_string())?;
        let mut next = guard.clone();
        next.model_dir = profile.model_dir.clone();
        next.expected_model_sha256 = profile.expected_sha256.clone();
        next.model_profile = profile;
        save_settings(&state.settings_path, &next).map_err(|e| e.to_string())?;
        *guard = next;
    }

    let _ = app.emit("model-status", &status);
    state.index_generation.fetch_add(1, Ordering::Relaxed);
    if let Ok(mut qc) = state.query_cache.lock() {
        qc.clear();
    }
    Ok(SwitchModelResponse {
        status,
        needs_reembed,
    })
}

#[tauri::command]
fn remove_model_registration(
    app: AppHandle,
    state: State<'_, Arc<AppState>>,
) -> Result<ModelStatus, String> {
    state.emb_coordinator.cancel();
    let status = {
        let mut rt = state
            .model
            .lock()
            .map_err(|_| "model lock poisoned".to_string())?;
        rt.unload()
    };
    {
        let mut guard = state
            .settings
            .lock()
            .map_err(|_| "settings lock poisoned".to_string())?;
        let mut next = guard.clone();
        next.model_dir = None;
        next.expected_model_sha256 = None;
        next.model_profile = ModelProfile::default();
        next.model_profile.expected_sha256 = None;
        save_settings(&state.settings_path, &next).map_err(|e| e.to_string())?;
        *guard = next;
    }
    state.index_generation.fetch_add(1, Ordering::Relaxed);
    if let Ok(mut qc) = state.query_cache.lock() {
        qc.clear();
    }
    let _ = app.emit("model-status", &status);
    Ok(status)
}

#[tauri::command]
fn unload_model(app: AppHandle, state: State<'_, Arc<AppState>>) -> Result<ModelStatus, String> {
    state.emb_coordinator.cancel();
    let mut rt = state
        .model
        .lock()
        .map_err(|_| "model lock poisoned".to_string())?;
    let status = rt.unload();
    state.index_generation.fetch_add(1, Ordering::Relaxed);
    if let Ok(mut qc) = state.query_cache.lock() {
        qc.clear();
    }
    let _ = app.emit("model-status", &status);
    Ok(status)
}

#[tauri::command]
async fn get_embedding_stats(
    state: State<'_, Arc<AppState>>,
) -> Result<EmbeddingIndexStats, String> {
    let st = Arc::clone(&state);
    tauri::async_runtime::spawn_blocking(move || {
        let ms = st
            .model
            .lock()
            .map_err(|_| "model lock poisoned".to_string())?
            .status();
        let db = st
            .read_storage
            .lock()
            .map_err(|_| "read storage lock poisoned".to_string())?;
        db.embedding_index_stats(&ms.model_id, ms.dimensions)
            .map_err(|e| e.to_string())
    })
    .await
    .map_err(|e| format!("get_embedding_stats task failed: {e}"))?
}

#[tauri::command]
async fn get_cache_stats(state: State<'_, Arc<AppState>>) -> Result<CacheStats, String> {
    let st = Arc::clone(&state);
    tauri::async_runtime::spawn_blocking(move || {
        let mut stats = {
            let db = st
                .read_storage
                .lock()
                .map_err(|_| "read storage lock poisoned".to_string())?;
            db.cache_stats().map_err(|e| e.to_string())?
        };
        if let Ok(wdb) = st.storage.lock()
            && let Ok(ws) = wdb.cache_stats()
        {
            stats.metadata_hits = ws.metadata_hits;
            stats.metadata_misses = ws.metadata_misses;
            stats.extraction_hits = ws.extraction_hits;
            stats.extraction_misses = ws.extraction_misses;
            stats.embedding_hits = ws.embedding_hits;
            stats.embedding_misses = ws.embedding_misses;
        }
        if let Ok(qc) = st.query_cache.lock() {
            stats.query_hits = qc.hits;
            stats.query_misses = qc.misses;
            stats.query_evictions = qc.evictions;
            stats.query_cache_entries = qc.len();
        }
        stats.index_generation = st.index_generation.load(Ordering::Relaxed);
        Ok(stats)
    })
    .await
    .map_err(|e| format!("get_cache_stats task failed: {e}"))?
}

#[tauri::command]
fn start_embedding_index(
    app: AppHandle,
    state: State<'_, Arc<AppState>>,
    root_id: Option<i64>,
) -> Result<(), String> {
    let settings = state
        .settings
        .lock()
        .map_err(|_| "settings lock poisoned".to_string())?
        .clone();
    embedder::spawn_embedding_job(
        app,
        Arc::clone(&state.emb_coordinator),
        Arc::clone(&state.storage),
        Arc::clone(&state.model),
        Arc::clone(&state.index_generation),
        settings,
        root_id,
    )
}

#[tauri::command]
fn pause_embedding_index(state: State<'_, Arc<AppState>>) {
    state.emb_coordinator.pause();
}

#[tauri::command]
fn resume_embedding_index(app: AppHandle, state: State<'_, Arc<AppState>>) -> Result<(), String> {
    state.emb_coordinator.resume();
    start_embedding_index(app, state, None)
}

#[tauri::command]
fn cancel_embedding_index(state: State<'_, Arc<AppState>>) {
    state.emb_coordinator.cancel();
}

#[tauri::command]
fn clear_embedding_index(state: State<'_, Arc<AppState>>) -> Result<EmbeddingIndexStats, String> {
    state.emb_coordinator.cancel();
    let st = state
        .model
        .lock()
        .map_err(|_| "model lock poisoned".to_string())?
        .status();
    let mut db = state
        .storage
        .lock()
        .map_err(|_| "storage lock poisoned".to_string())?;
    db.clear_embeddings().map_err(|e| e.to_string())?;
    db.embedding_index_stats(&st.model_id, st.dimensions)
        .map_err(|e| e.to_string())
}

#[tauri::command]
fn open_result_path(state: State<'_, Arc<AppState>>, path: String) -> Result<(), String> {
    let db = state
        .storage
        .lock()
        .map_err(|_| "storage lock poisoned".to_string())?;
    actions::open_path(&db, &path)
}

#[tauri::command]
fn reveal_result_path(state: State<'_, Arc<AppState>>, path: String) -> Result<(), String> {
    let db = state
        .storage
        .lock()
        .map_err(|_| "storage lock poisoned".to_string())?;
    actions::reveal_path(&db, &path)
}

#[tauri::command]
fn open_result_folder(state: State<'_, Arc<AppState>>, path: String) -> Result<(), String> {
    let db = state
        .storage
        .lock()
        .map_err(|_| "storage lock poisoned".to_string())?;
    actions::open_containing_folder(&db, &path)
}

#[tauri::command]
fn copy_result_path(state: State<'_, Arc<AppState>>, path: String) -> Result<String, String> {
    let db = state
        .storage
        .lock()
        .map_err(|_| "storage lock poisoned".to_string())?;
    let canonical = actions::validate_action_path(&db, &path).map_err(|e| e.to_string())?;
    Ok(canonical.to_string_lossy().into_owned())
}

#[tauri::command]
fn open_terminal_path(state: State<'_, Arc<AppState>>, path: String) -> Result<(), String> {
    let db = state
        .storage
        .lock()
        .map_err(|_| "storage lock poisoned".to_string())?;
    actions::open_terminal_in_folder(&db, &path)
}

#[tauri::command]
fn get_relative_result_path(
    state: State<'_, Arc<AppState>>,
    path: String,
) -> Result<String, String> {
    let db = state
        .storage
        .lock()
        .map_err(|_| "storage lock poisoned".to_string())?;
    actions::compute_relative_path(&db, &path)
}

#[tauri::command]
fn resize_launcher_window(_window: WebviewWindow, _expanded: bool) -> Result<(), String> {
    // Window is now comfortably sized (960x660, resizable) so user dimensions are preserved.
    Ok(())
}

#[tauri::command]
fn export_diagnostics(state: State<'_, Arc<AppState>>) -> Result<String, String> {
    let settings = state
        .settings
        .lock()
        .map_err(|_| "settings lock poisoned".to_string())?
        .clone();
    let shortcut_status = state
        .shortcut_status
        .lock()
        .map_err(|_| "shortcut status lock poisoned".to_string())?
        .clone();
    let model_status = state
        .model
        .lock()
        .map_err(|_| "model lock poisoned".to_string())?
        .status();
    let sync_status = build_sync_status(&state, settings.monitoring_enabled)?;
    let (roots, embedding_stats) = {
        let db = state
            .storage
            .lock()
            .map_err(|_| "storage lock poisoned".to_string())?;
        let roots = db.list_roots().map_err(|e| e.to_string())?;
        let stats = db
            .embedding_index_stats(&model_status.model_id, model_status.dimensions)
            .map_err(|e| e.to_string())?;
        (roots, stats)
    };
    let home = std::env::var("HOME").ok();
    let home_ref = home.as_deref();
    let user = std::env::var("USER").ok();
    let user_ref = user.as_deref();

    let redacted_shortcut = match &shortcut_status {
        ShortcutStatus::Unavailable { reason } => ShortcutStatus::Unavailable {
            reason: redact_text_for_diagnostics(reason, home_ref, user_ref),
        },
        other => other.clone(),
    };

    let redacted_roots: Vec<serde_json::Value> = roots
        .iter()
        .map(|r| {
            let sync = sync_status.roots.iter().find(|s| s.root_id == r.id);
            serde_json::json!({
                "root_id": r.id,
                "display_name": r.display_name,
                "redacted_path": redact_path_for_diagnostics(&r.path, home_ref),
                "status": r.status,
                "paused": r.paused,
                "file_count": r.file_count,
                "dir_count": r.dir_count,
                "watch_active": sync.map(|s| s.watch_active).unwrap_or(false),
                "watched_dirs": sync.map(|s| s.watched_dirs).unwrap_or(0),
                "overflow_count": sync.map(|s| s.overflow_count).unwrap_or(0),
                "needs_reconcile": sync.map(|s| s.needs_reconcile).unwrap_or(false),
            })
        })
        .collect();

    let report = serde_json::json!({
        "app_version": env!("CARGO_PKG_VERSION"),
        "os": std::env::consts::OS,
        "arch": std::env::consts::ARCH,
        "session_type": std::env::var("XDG_SESSION_TYPE").unwrap_or_else(|_| "unknown".to_string()),
        "desktop": std::env::var("XDG_CURRENT_DESKTOP").unwrap_or_else(|_| "unknown".to_string()),
        "shortcut_status": redacted_shortcut,
        "monitoring_enabled": settings.monitoring_enabled,
        "debounce_ms": settings.debounce_ms,
        "default_search_mode": settings.default_search_mode,
        "search_result_limit": settings.search_result_limit,
        "hide_after_open": settings.hide_after_open,
        "theme": settings.theme,
        "model": {
            "installed": model_status.installed,
            "loaded": model_status.loaded,
            "verified": model_status.verified,
            "model_id": model_status.model_id,
            "dimensions": model_status.dimensions,
            "redacted_dir": redact_path_for_diagnostics(&model_status.model_dir, home_ref),
        },
        "embedding_stats": embedding_stats,
        "roots": redacted_roots,
    });
    serde_json::to_string_pretty(&report).map_err(|e| e.to_string())
}

fn present_main_window(app: &AppHandle) {
    let Some(window) = app.get_webview_window("main") else {
        eprintln!("[findora] main window not found during activation");
        return;
    };

    if let Err(err) = window.unminimize() {
        eprintln!("[findora] failed to unminimize main window: {err}");
    }
    if let Err(err) = window.show() {
        eprintln!("[findora] failed to show main window: {err}");
    }
    if let Err(err) = window.set_focus() {
        eprintln!("[findora] failed to focus main window: {err}");
    }
    if let Err(err) = app.emit("shortcut-activated", "toggle_launcher") {
        eprintln!("[findora] failed to emit shortcut-activated event: {err}");
    }
}

fn main() {
    let activate_only = std::env::args().any(|arg| arg == "--activate");
    let socket_path = instance::default_socket_path();

    match instance::try_activate_existing(&socket_path) {
        Ok(true) => {
            eprintln!("[findora] Existing instance activated; exiting secondary process.");
            return;
        }
        Ok(false) => {
            if activate_only {
                eprintln!("[findora] --activate passed and no existing instance found; launching.");
            }
        }
        Err(err) => {
            eprintln!("[findora] single-instance check warning: {err}");
        }
    }

    let listener = match instance::bind_listener(&socket_path) {
        Ok(l) => Some(l),
        Err(err) => {
            eprintln!("[findora] failed to bind single-instance socket: {err}");
            None
        }
    };

    let settings_path = default_settings_path();
    let initial_settings = load_settings(&settings_path).unwrap_or_else(|err| {
        eprintln!("[findora] failed to load settings, using defaults: {err}");
        LauncherSettings::default()
    });
    let db_path = default_database_path();
    let storage = Arc::new(Mutex::new(
        Storage::open(&db_path).expect("failed to open Findora SQLite database"),
    ));
    let read_storage = Arc::new(Mutex::new(
        Storage::open_read_only(&db_path)
            .expect("failed to open Findora read-only SQLite connection"),
    ));
    let coordinator = Arc::new(ScanCoordinator::default());
    let emb_coordinator = Arc::new(EmbeddingCoordinator::default());
    let model_profile = effective_model_profile(&initial_settings);
    let has_configured_model = model_profile
        .model_dir
        .as_deref()
        .map(str::trim)
        .is_some_and(|s| !s.is_empty());
    let model = Arc::new(Mutex::new(if has_configured_model {
        let model_dir = resolve_model_dir(&initial_settings);
        ModelRuntime::from_profile(&model_dir, &model_profile)
    } else {
        ModelRuntime::unconfigured()
    }));
    let initial_shortcut =
        if initial_settings.shortcut_enabled && !initial_settings.shortcut.trim().is_empty() {
            Some(initial_settings.shortcut.clone())
        } else {
            None
        };
    let initial_shortcut_status = if initial_shortcut.is_some() {
        ShortcutStatus::Registering
    } else {
        ShortcutStatus::Disabled
    };
    let (shortcut_tx, shortcut_rx) = watch::channel(initial_shortcut);

    let watcher_pool = Arc::new(Mutex::new(WatcherPool::default()));
    let index_generation = Arc::new(AtomicU64::new(1));
    let query_cache = Arc::new(Mutex::new(BoundedQueryCache::new(128)));

    let app_state = Arc::new(AppState {
        settings_path,
        settings: Mutex::new(initial_settings.clone()),
        shortcut_status: Mutex::new(initial_shortcut_status),
        shortcut_tx,
        storage,
        read_storage,
        coordinator,
        model,
        emb_coordinator,
        watcher_pool,
        index_generation,
        query_cache,
    });

    let state_for_setup = Arc::clone(&app_state);
    let state_for_blur = Arc::clone(&app_state);
    let state_for_portal = Arc::clone(&app_state);

    tauri::Builder::default()
        .manage(app_state)
        .invoke_handler(tauri::generate_handler![
            get_launcher_state,
            hide_launcher,
            show_launcher,
            update_settings,
            check_shortcut_conflict,
            retry_shortcut_registration,
            get_sync_status,
            set_monitoring_enabled,
            trigger_root_reconcile,
            pick_folder,
            list_roots,
            add_root,
            start_root_scan,
            pause_root,
            resume_root,
            remove_root,
            search,
            get_recommended_exclusions,
            preview_exclusion_rule,
            apply_exclusions_and_reconcile,
            open_result_path,
            reveal_result_path,
            open_result_folder,
            copy_result_path,
            open_terminal_path,
            get_relative_result_path,
            resize_launcher_window,
            export_diagnostics,
            get_cache_stats,
            get_model_status,
            reload_model,
            test_model_profile,
            switch_model_profile,
            remove_model_registration,
            unload_model,
            get_embedding_stats,
            start_embedding_index,
            pause_embedding_index,
            resume_embedding_index,
            cancel_embedding_index,
            clear_embedding_index,
        ])
        .setup(move |app| {
            if let Some(listener) = listener {
                let handle = app.handle().clone();
                instance::spawn_listener(listener, move || {
                    present_main_window(&handle);
                });
            }

            if !initial_settings.start_hidden {
                present_main_window(app.handle());
            }

            if initial_settings.monitoring_enabled {
                let startup_roots = {
                    let db = state_for_setup
                        .storage
                        .lock()
                        .map_err(|_| "storage lock poisoned")?;
                    let roots = db.list_roots().map_err(|e| e.to_string())?;
                    let mut items = Vec::with_capacity(roots.len());
                    for root in roots {
                        let (_, _, needs_reconcile, _, _) = db
                            .get_root_sync_state(root.id)
                            .unwrap_or((None, None, false, 0, None));
                        items.push((root, needs_reconcile));
                    }
                    items
                };
                let ctx = build_sync_context(&state_for_setup, &initial_settings);
                let debounce = Duration::from_millis(initial_settings.debounce_ms.clamp(50, 5_000));
                if let Ok(mut pool) = state_for_setup.watcher_pool.lock() {
                    for (root, needs_reconcile) in startup_roots {
                        if root.paused {
                            continue;
                        }
                        if needs_reconcile {
                            let rec_ctx = ctx.clone();
                            let rec_path = PathBuf::from(&root.path);
                            if let Err(err) = scanner::spawn_root_reconcile(
                                Arc::clone(&state_for_setup.coordinator),
                                rec_ctx,
                                Arc::clone(&state_for_setup.index_generation),
                                root.id,
                                rec_path,
                            ) {
                                eprintln!(
                                    "[findora] startup reconcile skipped for root {}: {err}",
                                    root.id
                                );
                            }
                        }
                        pool.start_root(ctx.clone(), root.id, PathBuf::from(&root.path), debounce);
                    }
                }
            }

            let portal_handle = app.handle().clone();
            let portal_state = Arc::clone(&state_for_portal);
            tauri::async_runtime::spawn(async move {
                portal::run_portal_loop(
                    portal_handle,
                    shortcut_rx,
                    present_main_window,
                    move |status| {
                        if let Ok(mut guard) = portal_state.shortcut_status.lock() {
                            *guard = status;
                        }
                    },
                )
                .await;
            });

            Ok(())
        })
        .on_window_event(move |window, event| {
            if let WindowEvent::Focused(false) = event
                && let Ok(guard) = state_for_blur.settings.lock()
                && guard.hide_on_blur
                && let Err(err) = window.hide()
            {
                eprintln!("[findora] failed to hide window on blur: {err}");
            }
        })
        .run(tauri::generate_context!())
        .expect("error while running Findora Tauri application");

    let _ = std::fs::remove_file(&socket_path);
}
