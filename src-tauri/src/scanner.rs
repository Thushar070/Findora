use findora_common::{ExclusionConfig, ExtractionConfig, RootStatus, ScanProgressEvent};
use findora_embeddings::chunker::sha256_file_hex;
use findora_extract::{EXTRACTOR_VERSION, extract_file_text, is_supported_extension};
use findora_filesystem::{ExclusionMatcher, discover_root};
use findora_parse::{PARSER_VERSION, parse_file_structure};
use findora_storage::{ExtractionBatchItem, ParseBatchItem, Storage};
use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use tauri::{AppHandle, Emitter};

/// Coordinates background directory discovery jobs without blocking the UI thread.
#[derive(Default)]
pub struct ScanCoordinator {
    active_stops: Mutex<HashMap<i64, Arc<AtomicBool>>>,
}

impl ScanCoordinator {
    /// Signals any active scan for `root_id` to stop.
    pub fn cancel_if_running(&self, root_id: i64) {
        if let Ok(guard) = self.active_stops.lock()
            && let Some(flag) = guard.get(&root_id)
        {
            flag.store(true, Ordering::Relaxed);
        }
    }

    /// Returns true if `root_id` currently has a scan in flight.
    pub fn is_scanning(&self, root_id: i64) -> bool {
        self.active_stops
            .lock()
            .map(|g| g.contains_key(&root_id))
            .unwrap_or(false)
    }

    fn register(&self, root_id: i64) -> Result<Arc<AtomicBool>, String> {
        let mut guard = self
            .active_stops
            .lock()
            .map_err(|_| "scan coordinator lock poisoned".to_string())?;
        if guard.contains_key(&root_id) {
            return Err(format!("scan already in progress for root {root_id}"));
        }
        let flag = Arc::new(AtomicBool::new(false));
        guard.insert(root_id, Arc::clone(&flag));
        Ok(flag)
    }

    fn unregister(&self, root_id: i64) {
        if let Ok(mut guard) = self.active_stops.lock() {
            guard.remove(&root_id);
        }
    }
}

fn emit_progress(app: &AppHandle, event: ScanProgressEvent) {
    if let Err(err) = app.emit("scan-progress", &event) {
        eprintln!("[findora] failed to emit scan-progress: {err}");
    }
}

/// Spawns a bounded background scan for `root_id`.
pub fn spawn_root_scan(
    app: AppHandle,
    coordinator: Arc<ScanCoordinator>,
    storage: Arc<Mutex<Storage>>,
    index_generation: Arc<AtomicU64>,
    root_id: i64,
    exclusions: ExclusionConfig,
) -> Result<(), String> {
    let stop_flag = coordinator.register(root_id)?;

    let root_path: PathBuf = {
        let db = storage
            .lock()
            .map_err(|_| "storage lock poisoned".to_string())?;
        let root = db
            .get_root(root_id)
            .map_err(|e| e.to_string())?
            .ok_or_else(|| format!("root {root_id} does not exist"))?;
        if root.paused {
            coordinator.unregister(root_id);
            return Err("cannot scan a paused root; resume it first".to_string());
        }
        PathBuf::from(root.path)
    };

    tauri::async_runtime::spawn_blocking(move || {
        let result =
            run_blocking_scan(&app, &storage, root_id, &root_path, &exclusions, &stop_flag);
        coordinator.unregister(root_id);
        index_generation.fetch_add(1, Ordering::Relaxed);

        if let Err(err) = result {
            eprintln!("[findora] scan error for root {root_id}: {err}");
            emit_progress(
                &app,
                ScanProgressEvent {
                    root_id,
                    status: RootStatus::Failed,
                    files_discovered: 0,
                    dirs_discovered: 0,
                    errors_count: 1,
                    message: Some(err),
                },
            );
        }
    });

    Ok(())
}

fn run_blocking_scan(
    app: &AppHandle,
    storage: &Arc<Mutex<Storage>>,
    root_id: i64,
    root_path: &std::path::Path,
    exclusions: &ExclusionConfig,
    stop_flag: &AtomicBool,
) -> Result<(), String> {
    let handle = {
        let mut db = storage
            .lock()
            .map_err(|_| "storage lock poisoned".to_string())?;
        db.begin_scan(root_id).map_err(|e| e.to_string())?
    };

    emit_progress(
        app,
        ScanProgressEvent {
            root_id,
            status: RootStatus::Scanning,
            files_discovered: 0,
            dirs_discovered: 0,
            errors_count: 0,
            message: None,
        },
    );

    let matcher = ExclusionMatcher::from_config(exclusions);
    let mut files_so_far: i64 = 0;
    let mut dirs_so_far: i64 = 0;
    let mut last_emit = Instant::now();

    let summary_res = discover_root(root_path, &matcher, stop_flag, |batch| {
        for entry in batch {
            match entry.entry_type {
                findora_common::EntryType::File => files_so_far += 1,
                findora_common::EntryType::Directory => dirs_so_far += 1,
                findora_common::EntryType::Symlink => {}
            }
        }

        let keep_going = {
            let mut db = storage.lock().map_err(|_| {
                findora_common::FindoraError::Storage("storage lock poisoned".into())
            })?;
            db.upsert_entries_batch(root_id, handle.scan_gen, batch)?
        };

        if last_emit.elapsed() >= Duration::from_millis(150) {
            emit_progress(
                app,
                ScanProgressEvent {
                    root_id,
                    status: RootStatus::Scanning,
                    files_discovered: files_so_far,
                    dirs_discovered: dirs_so_far,
                    errors_count: 0,
                    message: None,
                },
            );
            last_emit = Instant::now();
        }

        Ok(keep_going)
    });

    let (final_status, files, dirs, errors, message) = match summary_res {
        Ok(summary) if summary.cancelled => {
            let paused = storage
                .lock()
                .ok()
                .and_then(|db| db.get_root(root_id).ok().flatten())
                .map(|r| r.paused)
                .unwrap_or(false);
            let status = if paused {
                RootStatus::Paused
            } else {
                RootStatus::Idle
            };
            (
                status,
                summary.files_discovered,
                summary.dirs_discovered,
                summary.errors_count,
                summary.sample_error,
            )
        }
        Ok(summary) => (
            RootStatus::Completed,
            summary.files_discovered,
            summary.dirs_discovered,
            summary.errors_count,
            summary.sample_error,
        ),
        Err(err) => (
            RootStatus::Failed,
            files_so_far,
            dirs_so_far,
            1,
            Some(err.to_string()),
        ),
    };

    {
        let mut db = storage
            .lock()
            .map_err(|_| "storage lock poisoned".to_string())?;
        db.finish_scan(
            root_id,
            handle,
            final_status,
            files,
            dirs,
            errors,
            message.as_deref(),
        )
        .map_err(|e| e.to_string())?;
    }

    if final_status == RootStatus::Completed {
        extract_pending_contents(storage, root_id, stop_flag);
        parse_pending_structures(storage, root_id, stop_flag);
        if let Ok(mut db) = storage.lock() {
            let _ = db.prune_caches(50_000, 100_000);
        }
    }

    emit_progress(
        app,
        ScanProgressEvent {
            root_id,
            status: final_status,
            files_discovered: files,
            dirs_discovered: dirs,
            errors_count: errors,
            message,
        },
    );

    Ok(())
}

/// Spawns a tracked, cancellation-aware background reconciliation for `root_id`,
/// preventing duplicate concurrent scan/reconcile jobs on the same root.
pub fn spawn_root_reconcile(
    coordinator: Arc<ScanCoordinator>,
    ctx: findora_sync::SyncContext,
    index_generation: Arc<AtomicU64>,
    root_id: i64,
    root_path: PathBuf,
) -> Result<(), String> {
    let stop_flag = coordinator.register(root_id)?;
    let coord_for_thread = Arc::clone(&coordinator);
    std::thread::Builder::new()
        .name(format!("findora-reconcile-{root_id}"))
        .spawn(move || {
            let res = findora_sync::reconcile_root(&ctx, root_id, &root_path, &stop_flag);
            coord_for_thread.unregister(root_id);
            index_generation.fetch_add(1, Ordering::Relaxed);
            if let Err(err) = res {
                eprintln!("[findora] reconcile failed for root {root_id}: {err}");
            }
        })
        .map_err(|e| {
            coordinator.unregister(root_id);
            format!("failed to spawn reconcile thread: {e}")
        })?;
    Ok(())
}

fn worker_pool_size() -> usize {
    let cpus = std::thread::available_parallelism()
        .map(|n| n.get())
        .unwrap_or(2);
    (cpus / 2).clamp(2, 4)
}

fn extract_pending_contents(storage: &Arc<Mutex<Storage>>, root_id: i64, stop_flag: &AtomicBool) {
    let config = ExtractionConfig::default();
    let workers = worker_pool_size();
    let mut after_id: i64 = 0;

    loop {
        if stop_flag.load(Ordering::Relaxed) {
            break;
        }

        let candidates = {
            let Ok(db) = storage.lock() else {
                break;
            };
            match db.entries_needing_extraction_after(root_id, EXTRACTOR_VERSION, after_id, 64) {
                Ok(c) => c,
                Err(err) => {
                    eprintln!("[findora] failed querying extraction candidates: {err}");
                    break;
                }
            }
        };

        if let Some(last) = candidates.last() {
            after_id = last.entry_id;
        } else {
            break;
        }

        // Compute content SHA-256 and check persistent extraction_cache in parallel-friendly batches.
        let prepared = Mutex::new(Vec::<ExtractionBatchItem>::with_capacity(candidates.len()));
        let next_idx = std::sync::atomic::AtomicUsize::new(0);

        std::thread::scope(|s| {
            for _ in 0..workers {
                s.spawn(|| {
                    loop {
                        if stop_flag.load(Ordering::Relaxed) {
                            break;
                        }
                        let idx = next_idx.fetch_add(1, Ordering::Relaxed);
                        let Some(cand) = candidates.get(idx) else {
                            break;
                        };
                        let ext_norm = cand
                            .extension
                            .as_deref()
                            .unwrap_or("")
                            .trim()
                            .trim_start_matches('.')
                            .to_ascii_lowercase();
                        let path = Storage::path_from_bytes(&cand.path_bytes);

                        let content_sha = if is_supported_extension(cand.extension.as_deref())
                            && cand.size_bytes >= 0
                            && (cand.size_bytes as u64) <= config.max_file_bytes
                        {
                            sha256_file_hex(&path).ok()
                        } else {
                            None
                        };

                        let cached = if let Some(ref sha) = content_sha
                            && let Ok(db) = storage.lock()
                        {
                            db.lookup_extraction_cache(sha, EXTRACTOR_VERSION, &ext_norm)
                                .ok()
                                .flatten()
                        } else {
                            None
                        };

                        let item = if let Some(hit) = cached {
                            ExtractionBatchItem {
                                entry_id: cand.entry_id,
                                root_id: cand.root_id,
                                status: hit.status,
                                extracted_text: hit.extracted_text,
                                source_size: cand.size_bytes,
                                source_modified_ts: cand.modified_ts,
                                error_message: hit.error_message,
                                extractor_version: EXTRACTOR_VERSION,
                                content_sha256: content_sha,
                                extension: ext_norm,
                                cache_hit: true,
                            }
                        } else {
                            let outcome =
                                extract_file_text(&path, cand.extension.as_deref(), &config);
                            ExtractionBatchItem {
                                entry_id: cand.entry_id,
                                root_id: cand.root_id,
                                status: outcome.status,
                                extracted_text: outcome.text,
                                source_size: cand.size_bytes,
                                source_modified_ts: cand.modified_ts,
                                error_message: outcome.error,
                                extractor_version: EXTRACTOR_VERSION,
                                content_sha256: content_sha,
                                extension: ext_norm,
                                cache_hit: false,
                            }
                        };

                        if let Ok(mut out) = prepared.lock() {
                            out.push(item);
                        }
                    }
                });
            }
        });

        let batch = prepared.into_inner().unwrap_or_default();
        if !batch.is_empty() {
            let Ok(mut db) = storage.lock() else {
                return;
            };
            if let Err(err) = db.store_extraction_results_batch(&batch) {
                eprintln!("[findora] failed storing extraction batch: {err}");
                break;
            }
        }
    }
}

fn parse_pending_structures(storage: &Arc<Mutex<Storage>>, root_id: i64, stop_flag: &AtomicBool) {
    let workers = worker_pool_size();
    let mut after_id: i64 = 0;

    loop {
        if stop_flag.load(Ordering::Relaxed) {
            break;
        }

        let candidates = {
            let Ok(db) = storage.lock() else {
                break;
            };
            match db.entries_needing_parsing_after(Some(root_id), PARSER_VERSION, after_id, 64) {
                Ok(c) => c,
                Err(err) => {
                    eprintln!("[findora] failed querying parse candidates: {err}");
                    break;
                }
            }
        };

        if let Some(last) = candidates.last() {
            after_id = last.entry_id;
        } else {
            break;
        }

        let prepared = Mutex::new(Vec::<ParseBatchItem>::with_capacity(candidates.len()));
        let next_idx = std::sync::atomic::AtomicUsize::new(0);

        std::thread::scope(|s| {
            for _ in 0..workers {
                s.spawn(|| {
                    loop {
                        if stop_flag.load(Ordering::Relaxed) {
                            break;
                        }
                        let idx = next_idx.fetch_add(1, Ordering::Relaxed);
                        let Some(cand) = candidates.get(idx) else {
                            break;
                        };
                        let path = Storage::path_from_bytes(&cand.path_bytes);
                        let outcome = parse_file_structure(&path, cand.extension.as_deref());
                        if let Ok(mut out) = prepared.lock() {
                            out.push(ParseBatchItem {
                                entry_id: cand.entry_id,
                                root_id: cand.root_id,
                                parser_version: PARSER_VERSION,
                                source_hash: cand.source_hash.clone(),
                                status: outcome.status.to_string(),
                                error_message: outcome.error,
                                symbols: outcome.symbols,
                                relationships: outcome.relationships,
                                sections: outcome.sections,
                            });
                        }
                    }
                });
            }
        });

        let batch = prepared.into_inner().unwrap_or_default();
        if !batch.is_empty() {
            let Ok(mut db) = storage.lock() else {
                return;
            };
            if let Err(err) = db.replace_entry_structures_batch(&batch) {
                eprintln!("[findora] failed storing parse batch: {err}");
                break;
            }
        }
    }
}
