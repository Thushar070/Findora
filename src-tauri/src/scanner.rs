use findora_common::{ExclusionConfig, ExtractionConfig, RootStatus, ScanProgressEvent};
use findora_extract::extract_file_text;
use findora_filesystem::{ExclusionMatcher, discover_root};
use findora_parse::{PARSER_VERSION, parse_file_structure};
use findora_storage::Storage;
use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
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

fn extract_pending_contents(storage: &Arc<Mutex<Storage>>, root_id: i64, stop_flag: &AtomicBool) {
    let config = ExtractionConfig::default();

    loop {
        if stop_flag.load(Ordering::Relaxed) {
            break;
        }

        let candidates = {
            let Ok(db) = storage.lock() else {
                break;
            };
            match db.entries_needing_extraction(root_id, 64) {
                Ok(c) => c,
                Err(err) => {
                    eprintln!("[findora] failed querying extraction candidates: {err}");
                    break;
                }
            }
        };

        if candidates.is_empty() {
            break;
        }

        for cand in candidates {
            if stop_flag.load(Ordering::Relaxed) {
                break;
            }
            let path = Storage::path_from_bytes(&cand.path_bytes);
            let outcome = extract_file_text(&path, cand.extension.as_deref(), &config);

            let Ok(mut db) = storage.lock() else {
                return;
            };
            if let Err(err) = db.store_extraction_result(
                cand.entry_id,
                cand.root_id,
                outcome.status,
                outcome.text.as_deref(),
                cand.size_bytes,
                cand.modified_ts,
                outcome.error.as_deref(),
            ) {
                eprintln!("[findora] failed storing extraction result: {err}");
            }
        }
    }
}

fn parse_pending_structures(storage: &Arc<Mutex<Storage>>, root_id: i64, stop_flag: &AtomicBool) {
    loop {
        if stop_flag.load(Ordering::Relaxed) {
            break;
        }

        let candidates = {
            let Ok(db) = storage.lock() else {
                break;
            };
            match db.entries_needing_parsing(Some(root_id), PARSER_VERSION, 64) {
                Ok(c) => c,
                Err(err) => {
                    eprintln!("[findora] failed querying parse candidates: {err}");
                    break;
                }
            }
        };

        if candidates.is_empty() {
            break;
        }

        for cand in candidates {
            if stop_flag.load(Ordering::Relaxed) {
                break;
            }
            let path = Storage::path_from_bytes(&cand.path_bytes);
            let outcome = parse_file_structure(&path, cand.extension.as_deref());

            let Ok(mut db) = storage.lock() else {
                return;
            };
            if let Err(err) = db.replace_entry_structure(
                cand.entry_id,
                cand.root_id,
                PARSER_VERSION,
                &cand.source_hash,
                outcome.status,
                outcome.error.as_deref(),
                &outcome.symbols,
                &outcome.relationships,
                &outcome.sections,
            ) {
                eprintln!("[findora] failed storing structured parse result: {err}");
            }
        }
    }
}
