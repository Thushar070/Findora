//! Incremental Linux inotify monitoring, normalization, and reconciliation for Findora.

pub mod normalizer;
pub mod registry;

use findora_common::{
    ChunkConfig, DEFAULT_MODEL_DIMS, DEFAULT_MODEL_ID, EntryType, ExclusionConfig,
    ExtractionConfig, RootStatus, RootSyncStatus,
};
use findora_embeddings::LocalEmbeddingEngine;
use findora_embeddings::chunker::{chunk_document, is_code_extension};
use findora_extract::extract_file_text;
use findora_filesystem::{ExclusionMatcher, discover_root};
use findora_parse::{PARSER_VERSION, parse_file_structure};
use findora_storage::{ChunkVectorInput, DiscoveredEntry, ExtractionStatus, Storage};
use inotify::{EventMask, Inotify};
use normalizer::{DebounceQueue, NormalizedOp, RenameCookieTracker, is_ephemeral_temp_name};
use registry::WatchRegistry;
use std::collections::HashMap;
use std::os::fd::AsRawFd;
use std::os::unix::ffi::OsStrExt;
use std::os::unix::fs::{FileTypeExt, MetadataExt};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant, UNIX_EPOCH};

/// Shared runtime metrics for a monitored root.
#[derive(Default)]
pub struct RootWatchMetrics {
    pub watch_active: AtomicBool,
    pub watched_dirs: AtomicUsize,
    pub pending_events: AtomicUsize,
    pub processing_files: AtomicUsize,
    pub last_error: Mutex<Option<String>>,
}

impl RootWatchMetrics {
    pub fn set_error(&self, err: Option<String>) {
        if let Ok(mut g) = self.last_error.lock() {
            *g = err;
        }
    }

    #[must_use]
    pub fn snapshot(&self, root_id: i64, db: &Storage) -> RootSyncStatus {
        let (last_sync_at, last_reconcile_at, needs_reconcile, overflow_count, db_err) = db
            .get_root_sync_state(root_id)
            .unwrap_or((None, None, true, 0, None));
        let mem_err = self.last_error.lock().ok().and_then(|g| g.clone());
        RootSyncStatus {
            root_id,
            watch_active: self.watch_active.load(Ordering::Relaxed),
            watched_dirs: self.watched_dirs.load(Ordering::Relaxed),
            pending_events: self.pending_events.load(Ordering::Relaxed),
            processing_files: self.processing_files.load(Ordering::Relaxed),
            overflow_count,
            last_sync_at,
            last_reconcile_at,
            needs_reconcile,
            last_error: mem_err.or(db_err),
        }
    }
}

/// Optional embedding callback so `findora-sync` stays decoupled from Tauri's `ModelRuntime`.
pub type EmbedBatchFn = Arc<dyn Fn(&[&str]) -> Result<Vec<Vec<f32>>, String> + Send + Sync>;

/// Dependencies needed to process normalized filesystem operations incrementally.
#[derive(Clone)]
pub struct SyncContext {
    pub storage: Arc<Mutex<Storage>>,
    pub exclusions: ExclusionConfig,
    pub extraction_config: ExtractionConfig,
    pub chunk_config: ChunkConfig,
    pub embed_batch: Option<EmbedBatchFn>,
}

fn system_time_to_unix(st: std::io::Result<std::time::SystemTime>) -> Option<i64> {
    st.ok()
        .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
        .map(|d| d.as_secs() as i64)
}

fn build_entry(
    canonical_root: &Path,
    path: &Path,
    meta: &std::fs::Metadata,
) -> Option<DiscoveredEntry> {
    let rel = path.strip_prefix(canonical_root).ok()?;
    let rel_str = rel.to_string_lossy().into_owned();
    if rel_str.is_empty() {
        return None;
    }
    let parent_rel = rel
        .parent()
        .map(|p| p.to_string_lossy().into_owned())
        .unwrap_or_default();
    let name = path
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_default();
    let ft = meta.file_type();
    let entry_type = if ft.is_dir() {
        EntryType::Directory
    } else if ft.is_symlink() {
        EntryType::Symlink
    } else {
        EntryType::File
    };
    let extension = if entry_type == EntryType::File {
        path.extension().map(|e| e.to_string_lossy().into_owned())
    } else {
        None
    };

    Some(DiscoveredEntry {
        relative_path: rel_str,
        path_bytes: path.as_os_str().as_bytes().to_vec(),
        parent_rel_path: parent_rel,
        name,
        extension,
        entry_type,
        size_bytes: if entry_type == EntryType::File {
            meta.len() as i64
        } else {
            0
        },
        modified_ts: system_time_to_unix(meta.modified()),
        created_ts: system_time_to_unix(meta.created()),
        inode: Some(meta.ino() as i64),
        device_id: Some(meta.dev() as i64),
    })
}

fn is_path_excluded(canonical_root: &Path, path: &Path, matcher: &ExclusionMatcher) -> bool {
    let Ok(rel) = path.strip_prefix(canonical_root) else {
        return true;
    };
    let components: Vec<_> = rel.components().collect();
    for (idx, comp) in components.iter().enumerate() {
        let os = comp.as_os_str();
        let is_last = idx + 1 == components.len();
        if !is_last {
            if matcher.is_dir_excluded(os) {
                return true;
            }
        } else if matcher.is_dir_excluded(os) || matcher.is_file_excluded(os) {
            return true;
        }
    }
    false
}

/// Processes a single normalized filesystem operation incrementally without holding SQLite locks
/// during extraction, AST parsing, or ONNX embedding inference.
pub fn apply_normalized_op(
    ctx: &SyncContext,
    root_id: i64,
    canonical_root: &Path,
    op: NormalizedOp,
    stop_flag: &AtomicBool,
) -> Result<(), String> {
    apply_normalized_op_inner(ctx, root_id, canonical_root, op, stop_flag, true)
}

fn apply_normalized_op_inner(
    ctx: &SyncContext,
    root_id: i64,
    canonical_root: &Path,
    op: NormalizedOp,
    stop_flag: &AtomicBool,
    refresh_counts: bool,
) -> Result<(), String> {
    if stop_flag.load(Ordering::Relaxed) {
        return Ok(());
    }
    let matcher = ExclusionMatcher::from_config(&ctx.exclusions);

    match op {
        NormalizedOp::FullReconcile(reason) => {
            eprintln!("[findora-sync] running full reconciliation for root {root_id}: {reason}");
            reconcile_root(ctx, root_id, canonical_root, stop_flag)?;
        }
        NormalizedOp::DeleteFile(path) => {
            if let Ok(rel) = path.strip_prefix(canonical_root) {
                let rel_str = rel.to_string_lossy().into_owned();
                let mut db = ctx.storage.lock().map_err(|_| "storage lock poisoned")?;
                let _ = db
                    .delete_entry_by_rel_path(root_id, &rel_str)
                    .map_err(|e| e.to_string())?;
                if refresh_counts {
                    let _ = db.refresh_root_counts(root_id);
                    let _ = db.record_root_sync(root_id, false);
                }
            }
        }
        NormalizedOp::DeleteDir(path) => {
            if let Ok(rel) = path.strip_prefix(canonical_root) {
                let rel_str = rel.to_string_lossy().into_owned();
                if !rel_str.is_empty() {
                    let mut db = ctx.storage.lock().map_err(|_| "storage lock poisoned")?;
                    let _ = db
                        .delete_directory_subtree(root_id, &rel_str)
                        .map_err(|e| e.to_string())?;
                    if refresh_counts {
                        let _ = db.refresh_root_counts(root_id);
                        let _ = db.record_root_sync(root_id, false);
                    }
                }
            }
        }
        NormalizedOp::CreateDir(path) => {
            if !path.starts_with(canonical_root)
                || is_path_excluded(canonical_root, &path, &matcher)
            {
                return Ok(());
            }
            if let Ok(meta) = std::fs::symlink_metadata(&path)
                && meta.file_type().is_dir()
                && let Some(entry) = build_entry(canonical_root, &path, &meta)
            {
                let mut db = ctx.storage.lock().map_err(|_| "storage lock poisoned")?;
                let _ = db
                    .upsert_single_entry(root_id, &entry)
                    .map_err(|e| e.to_string())?;
                if refresh_counts {
                    let _ = db.refresh_root_counts(root_id);
                    let _ = db.record_root_sync(root_id, false);
                }
            }
        }
        NormalizedOp::RenameFile { from, to } => {
            if is_path_excluded(canonical_root, &to, &matcher) || is_ephemeral_temp_name(&to) {
                return apply_normalized_op(
                    ctx,
                    root_id,
                    canonical_root,
                    NormalizedOp::DeleteFile(from),
                    stop_flag,
                );
            }
            if let (Ok(old_rel), Ok(new_rel)) = (
                from.strip_prefix(canonical_root),
                to.strip_prefix(canonical_root),
            ) {
                let old_rel_str = old_rel.to_string_lossy().into_owned();
                let new_rel_str = new_rel.to_string_lossy().into_owned();
                let new_parent = new_rel
                    .parent()
                    .map(|p| p.to_string_lossy().into_owned())
                    .unwrap_or_default();
                let new_name = to
                    .file_name()
                    .map(|n| n.to_string_lossy().into_owned())
                    .unwrap_or_default();
                let new_ext = to.extension().map(|e| e.to_string_lossy().into_owned());

                let renamed = {
                    let mut db = ctx.storage.lock().map_err(|_| "storage lock poisoned")?;
                    db.rename_entry_path(
                        root_id,
                        &old_rel_str,
                        &new_rel_str,
                        to.as_os_str().as_bytes(),
                        &new_parent,
                        &new_name,
                        new_ext.as_deref(),
                    )
                    .map_err(|e| e.to_string())?
                };

                if renamed.is_none() {
                    // Source wasn't in DB (e.g. atomic temp-file rename): treat destination as upsert!
                    return apply_normalized_op(
                        ctx,
                        root_id,
                        canonical_root,
                        NormalizedOp::UpsertFile(to),
                        stop_flag,
                    );
                }
                let mut db = ctx.storage.lock().map_err(|_| "storage lock poisoned")?;
                let _ = db.record_root_sync(root_id, false);
            }
        }
        NormalizedOp::RenameDir { from, to } => {
            // Safely reconcile directory rename by deleting old subtree and scanning new subtree.
            apply_normalized_op(
                ctx,
                root_id,
                canonical_root,
                NormalizedOp::DeleteDir(from),
                stop_flag,
            )?;
            if to.exists() && !is_path_excluded(canonical_root, &to, &matcher) {
                reconcile_directory_subtree(ctx, root_id, canonical_root, &to, stop_flag)?;
            }
        }
        NormalizedOp::UpsertFile(path) => {
            if !path.starts_with(canonical_root)
                || is_path_excluded(canonical_root, &path, &matcher)
                || is_ephemeral_temp_name(&path)
            {
                return Ok(());
            }
            let Ok(sym_meta) = std::fs::symlink_metadata(&path) else {
                // Disappeared before indexing -> ensure deleted from DB
                return apply_normalized_op(
                    ctx,
                    root_id,
                    canonical_root,
                    NormalizedOp::DeleteFile(path),
                    stop_flag,
                );
            };
            let ft = sym_meta.file_type();
            if ft.is_symlink()
                || !ft.is_file()
                || ft.is_socket()
                || ft.is_fifo()
                || ft.is_block_device()
                || ft.is_char_device()
            {
                return Ok(());
            }

            // Verify canonical containment
            let Ok(canon_file) = std::fs::canonicalize(&path) else {
                return Ok(());
            };
            if !canon_file.starts_with(canonical_root) {
                return Ok(());
            }

            let Some(entry) = build_entry(canonical_root, &path, &sym_meta) else {
                return Ok(());
            };

            // Run extraction and structured parsing outside SQLite lock
            let ext_outcome =
                extract_file_text(&path, entry.extension.as_deref(), &ctx.extraction_config);
            let parse_outcome = parse_file_structure(&path, entry.extension.as_deref());
            let source_hash = format!("{}:{}", entry.size_bytes, entry.modified_ts.unwrap_or(0));

            // Prepare optional embeddings outside SQLite lock
            let mut prepared_vecs: Option<(String, Vec<ChunkVectorInput>)> = None;
            if let Some(ref embed_fn) = ctx.embed_batch
                && ext_outcome.status == ExtractionStatus::Ok
                && let Some(ref text) = ext_outcome.text
                && !text.trim().is_empty()
            {
                let chunks = chunk_document(
                    text,
                    is_code_extension(entry.extension.as_deref()),
                    &ctx.chunk_config,
                );
                if !chunks.is_empty() {
                    let texts: Vec<&str> = chunks.iter().map(|c| c.text.as_str()).collect();
                    if let Ok(vecs) = embed_fn(&texts) {
                        let content_hash = format!(
                            "{}:{}:{}",
                            entry.size_bytes,
                            entry.modified_ts.unwrap_or(0),
                            text.len()
                        );
                        let inputs: Vec<ChunkVectorInput> = chunks
                            .into_iter()
                            .zip(vecs)
                            .map(|(c, v)| ChunkVectorInput {
                                chunk_index: c.chunk_index,
                                start_char: c.start_char,
                                end_char: c.end_char,
                                text_hash: c.text_hash,
                                content_text: c.text,
                                embedding: v,
                            })
                            .collect();
                        prepared_vecs = Some((content_hash, inputs));
                    }
                }
            }

            // Commit all derived layers transactionally
            let mut db = ctx.storage.lock().map_err(|_| "storage lock poisoned")?;
            let Some(entry_id) = db
                .upsert_single_entry(root_id, &entry)
                .map_err(|e| e.to_string())?
            else {
                return Ok(());
            };

            let _ = db
                .store_extraction_result(
                    entry_id,
                    root_id,
                    ext_outcome.status,
                    ext_outcome.text.as_deref(),
                    entry.size_bytes,
                    entry.modified_ts,
                    ext_outcome.error.as_deref(),
                )
                .map_err(|e| e.to_string())?;

            let _ = db
                .replace_entry_structure(
                    entry_id,
                    root_id,
                    PARSER_VERSION,
                    &source_hash,
                    parse_outcome.status,
                    parse_outcome.error.as_deref(),
                    &parse_outcome.symbols,
                    &parse_outcome.relationships,
                    &parse_outcome.sections,
                )
                .map_err(|e| e.to_string())?;

            if let Some((content_hash, vecs)) = prepared_vecs {
                let _ = db
                    .replace_entry_chunks_and_vectors(
                        entry_id,
                        root_id,
                        &content_hash,
                        DEFAULT_MODEL_ID,
                        DEFAULT_MODEL_DIMS,
                        &vecs,
                    )
                    .map_err(|e| e.to_string())?;
            }

            if refresh_counts {
                let _ = db.refresh_root_counts(root_id);
                let _ = db.record_root_sync(root_id, false);
            }
        }
    }

    Ok(())
}

fn reconcile_directory_subtree(
    ctx: &SyncContext,
    root_id: i64,
    canonical_root: &Path,
    start_dir: &Path,
    stop_flag: &AtomicBool,
) -> Result<(), String> {
    let matcher = ExclusionMatcher::from_config(&ctx.exclusions);
    let mut stack = vec![start_dir.to_path_buf()];
    while let Some(dir) = stack.pop() {
        if stop_flag.load(Ordering::Relaxed) {
            break;
        }
        let Ok(meta) = std::fs::symlink_metadata(&dir) else {
            continue;
        };
        if let Some(dir_entry) = build_entry(canonical_root, &dir, &meta) {
            let mut db = ctx.storage.lock().map_err(|_| "storage lock poisoned")?;
            let _ = db.upsert_single_entry(root_id, &dir_entry);
        }
        let Ok(rd) = std::fs::read_dir(&dir) else {
            continue;
        };
        for item in rd.flatten() {
            let p = item.path();
            let name = item.file_name();
            let Ok(m) = std::fs::symlink_metadata(&p) else {
                continue;
            };
            if m.file_type().is_symlink() {
                continue;
            }
            if m.file_type().is_dir() {
                if !matcher.is_dir_excluded(&name) {
                    stack.push(p);
                }
            } else if m.file_type().is_file() && !matcher.is_file_excluded(&name) {
                apply_normalized_op(
                    ctx,
                    root_id,
                    canonical_root,
                    NormalizedOp::UpsertFile(p),
                    stop_flag,
                )?;
            }
        }
    }
    Ok(())
}

/// Performs full generation-based root reconciliation (used at startup, resume, or overflow).
pub fn reconcile_root(
    ctx: &SyncContext,
    root_id: i64,
    canonical_root: &Path,
    stop_flag: &AtomicBool,
) -> Result<(), String> {
    let handle = {
        let mut db = ctx.storage.lock().map_err(|_| "storage lock poisoned")?;
        db.begin_scan(root_id).map_err(|e| e.to_string())?
    };

    let matcher = ExclusionMatcher::from_config(&ctx.exclusions);
    let mut files = 0i64;
    let mut dirs = 0i64;

    let sum_res = discover_root(canonical_root, &matcher, stop_flag, |batch| {
        for e in batch {
            match e.entry_type {
                EntryType::File => files += 1,
                EntryType::Directory => dirs += 1,
                EntryType::Symlink => {}
            }
        }
        let mut db = ctx
            .storage
            .lock()
            .map_err(|_| findora_common::FindoraError::Storage("storage lock poisoned".into()))?;
        db.upsert_entries_batch(root_id, handle.scan_gen, batch)
    });

    match sum_res {
        Ok(sum) if !sum.cancelled => {
            {
                let mut db = ctx.storage.lock().map_err(|_| "storage lock poisoned")?;
                db.finish_scan(
                    root_id,
                    handle,
                    RootStatus::Completed,
                    sum.files_discovered,
                    sum.dirs_discovered,
                    sum.errors_count,
                    sum.sample_error.as_deref(),
                )
                .map_err(|e| e.to_string())?;
            }

            // Extract & parse any changed/new entries
            loop {
                if stop_flag.load(Ordering::Relaxed) {
                    break;
                }
                let ext_cands = {
                    let db = ctx.storage.lock().map_err(|_| "storage lock poisoned")?;
                    db.entries_needing_extraction(root_id, 64)
                        .map_err(|e| e.to_string())?
                };
                if ext_cands.is_empty() {
                    break;
                }
                for cand in ext_cands {
                    if stop_flag.load(Ordering::Relaxed) {
                        break;
                    }
                    let path = Storage::path_from_bytes(&cand.path_bytes);
                    let outcome =
                        extract_file_text(&path, cand.extension.as_deref(), &ctx.extraction_config);
                    let mut db = ctx.storage.lock().map_err(|_| "storage lock poisoned")?;
                    let _ = db.store_extraction_result(
                        cand.entry_id,
                        cand.root_id,
                        outcome.status,
                        outcome.text.as_deref(),
                        cand.size_bytes,
                        cand.modified_ts,
                        outcome.error.as_deref(),
                    );
                }
            }

            loop {
                if stop_flag.load(Ordering::Relaxed) {
                    break;
                }
                let parse_cands = {
                    let db = ctx.storage.lock().map_err(|_| "storage lock poisoned")?;
                    db.entries_needing_parsing(Some(root_id), PARSER_VERSION, 64)
                        .map_err(|e| e.to_string())?
                };
                if parse_cands.is_empty() {
                    break;
                }
                for cand in parse_cands {
                    if stop_flag.load(Ordering::Relaxed) {
                        break;
                    }
                    let path = Storage::path_from_bytes(&cand.path_bytes);
                    let outcome = parse_file_structure(&path, cand.extension.as_deref());
                    let mut db = ctx.storage.lock().map_err(|_| "storage lock poisoned")?;
                    let _ = db.replace_entry_structure(
                        cand.entry_id,
                        cand.root_id,
                        PARSER_VERSION,
                        &cand.source_hash,
                        outcome.status,
                        outcome.error.as_deref(),
                        &outcome.symbols,
                        &outcome.relationships,
                        &outcome.sections,
                    );
                }
            }

            let mut db = ctx.storage.lock().map_err(|_| "storage lock poisoned")?;
            let _ = db.record_root_sync(root_id, true);
        }
        Ok(sum) => {
            let mut db = ctx.storage.lock().map_err(|_| "storage lock poisoned")?;
            let _ = db.finish_scan(
                root_id,
                handle,
                RootStatus::Idle,
                files,
                dirs,
                sum.errors_count,
                sum.sample_error.as_deref(),
            );
        }
        Err(err) => {
            let mut db = ctx.storage.lock().map_err(|_| "storage lock poisoned")?;
            let _ = db.finish_scan(
                root_id,
                handle,
                RootStatus::Failed,
                files,
                dirs,
                1,
                Some(&err.to_string()),
            );
            return Err(err.to_string());
        }
    }

    Ok(())
}

/// Spawns a dedicated `inotify` watcher thread for a single configured root.
pub fn spawn_root_watcher(
    ctx: SyncContext,
    root_id: i64,
    root_path: PathBuf,
    debounce: Duration,
    stop_flag: Arc<AtomicBool>,
    metrics: Arc<RootWatchMetrics>,
) -> std::thread::JoinHandle<()> {
    std::thread::spawn(move || {
        let canonical_root = match std::fs::canonicalize(&root_path) {
            Ok(p) => p,
            Err(err) => {
                let msg = format!("root unavailable {}: {err}", root_path.display());
                metrics.set_error(Some(msg.clone()));
                if let Ok(mut db) = ctx.storage.lock() {
                    let _ = db.mark_root_sync_issue(root_id, true, 0, Some(&msg));
                }
                return;
            }
        };

        let mut inotify = match Inotify::init() {
            Ok(i) => i,
            Err(err) => {
                let msg = format!("failed to initialize inotify: {err}");
                metrics.set_error(Some(msg.clone()));
                if let Ok(mut db) = ctx.storage.lock() {
                    let _ = db.mark_root_sync_issue(root_id, true, 0, Some(&msg));
                }
                return;
            }
        };

        let matcher = ExclusionMatcher::from_config(&ctx.exclusions);
        let mut registry = WatchRegistry::default();
        let mut watches = inotify.watches();
        if let Err(err) = registry.register_tree_and_collect_files(
            &mut watches,
            &canonical_root,
            &canonical_root,
            &matcher,
        ) {
            metrics.set_error(Some(err.clone()));
            if let Ok(mut db) = ctx.storage.lock() {
                let _ = db.mark_root_sync_issue(root_id, true, 0, Some(&err));
            }
        }

        metrics.watch_active.store(true, Ordering::Relaxed);
        metrics
            .watched_dirs
            .store(registry.len(), Ordering::Relaxed);

        let mut cookies = RenameCookieTracker::default();
        let mut queue = DebounceQueue::new(debounce);
        let mut buf = [0u8; 32 * 1024];

        while !stop_flag.load(Ordering::Relaxed) {
            let now = Instant::now();
            let mut watches = inotify.watches();

            // Non-blocking read of queued inotify events
            match inotify.read_events(&mut buf) {
                Ok(events) => {
                    for ev in events {
                        if ev.mask.contains(EventMask::Q_OVERFLOW) {
                            if let Ok(mut db) = ctx.storage.lock() {
                                let _ = db.mark_root_sync_issue(
                                    root_id,
                                    true,
                                    1,
                                    Some("IN_Q_OVERFLOW: reconciling root"),
                                );
                            }
                            queue.push(
                                NormalizedOp::FullReconcile("IN_Q_OVERFLOW".to_string()),
                                now,
                            );
                            continue;
                        }

                        if ev.mask.contains(EventMask::IGNORED) {
                            registry.remove_by_wd(&ev.wd);
                            continue;
                        }

                        let Some(parent_dir) = registry.path_for(&ev.wd).cloned() else {
                            continue;
                        };

                        if ev.mask.contains(EventMask::DELETE_SELF)
                            || ev.mask.contains(EventMask::MOVE_SELF)
                        {
                            if parent_dir == canonical_root {
                                queue.push(
                                    NormalizedOp::FullReconcile(
                                        "root directory moved or deleted".to_string(),
                                    ),
                                    now,
                                );
                            }
                            continue;
                        }

                        let Some(name) = ev.name else {
                            continue;
                        };
                        let full_path = parent_dir.join(name);
                        let is_dir = ev.mask.contains(EventMask::ISDIR);

                        if is_dir && ev.mask.contains(EventMask::CREATE) {
                            if !is_path_excluded(&canonical_root, &full_path, &matcher) {
                                queue.push(NormalizedOp::CreateDir(full_path.clone()), now);
                                // Close new-directory watch race: register watch + scan initial children immediately!
                                match registry.register_tree_and_collect_files(
                                    &mut watches,
                                    &canonical_root,
                                    &full_path,
                                    &matcher,
                                ) {
                                    Ok(initial_files) => {
                                        for f in initial_files {
                                            queue.push(NormalizedOp::UpsertFile(f), now);
                                        }
                                    }
                                    Err(err) => {
                                        metrics.set_error(Some(err.clone()));
                                        if let Ok(mut db) = ctx.storage.lock() {
                                            let _ = db.mark_root_sync_issue(
                                                root_id,
                                                true,
                                                0,
                                                Some(&err),
                                            );
                                        }
                                    }
                                }
                            }
                            continue;
                        }

                        if ev.mask.contains(EventMask::MOVED_FROM) {
                            cookies.record_moved_from(ev.cookie, full_path, is_dir, now);
                            continue;
                        }

                        if ev.mask.contains(EventMask::MOVED_TO) {
                            let op = cookies.pair_moved_to(ev.cookie, full_path.clone(), is_dir);
                            if let NormalizedOp::RenameDir { ref from, ref to } = op {
                                registry.rename_subtree(from, to);
                            } else if let NormalizedOp::CreateDir(ref d) = op
                                && !is_path_excluded(&canonical_root, d, &matcher)
                                && let Ok(initial_files) = registry.register_tree_and_collect_files(
                                    &mut watches,
                                    &canonical_root,
                                    d,
                                    &matcher,
                                )
                            {
                                for f in initial_files {
                                    queue.push(NormalizedOp::UpsertFile(f), now);
                                }
                            }
                            queue.push(op, now);
                            continue;
                        }

                        if ev.mask.contains(EventMask::DELETE) {
                            if is_dir {
                                registry.remove_subtree(&mut watches, &full_path);
                                queue.push(NormalizedOp::DeleteDir(full_path), now);
                            } else {
                                queue.push(NormalizedOp::DeleteFile(full_path), now);
                            }
                            continue;
                        }

                        if !is_dir
                            && (ev.mask.contains(EventMask::CREATE)
                                || ev.mask.contains(EventMask::MODIFY)
                                || ev.mask.contains(EventMask::CLOSE_WRITE))
                        {
                            queue.push(NormalizedOp::UpsertFile(full_path), now);
                        }
                    }
                }
                Err(err) if err.kind() == std::io::ErrorKind::WouldBlock => {}
                Err(err) => {
                    let msg = format!("inotify read error: {err}");
                    metrics.set_error(Some(msg));
                    break;
                }
            }
            drop(watches);

            for expired_op in cookies.drain_expired(now) {
                queue.push(expired_op, now);
            }

            metrics
                .watched_dirs
                .store(registry.len(), Ordering::Relaxed);
            metrics.pending_events.store(queue.len(), Ordering::Relaxed);

            let ready = queue.drain_ready(now);
            if !ready.is_empty() {
                metrics
                    .processing_files
                    .store(ready.len(), Ordering::Relaxed);
                let mut had_incremental_mutation = false;
                for op in ready {
                    if stop_flag.load(Ordering::Relaxed) {
                        break;
                    }
                    let is_full_reconcile = matches!(op, NormalizedOp::FullReconcile(_));
                    if let Err(err) = apply_normalized_op_inner(
                        &ctx,
                        root_id,
                        &canonical_root,
                        op,
                        &stop_flag,
                        false,
                    ) {
                        metrics.set_error(Some(err));
                    } else if !is_full_reconcile {
                        had_incremental_mutation = true;
                    }
                }
                if had_incremental_mutation && let Ok(mut db) = ctx.storage.lock() {
                    let _ = db.refresh_root_counts(root_id);
                    let _ = db.record_root_sync(root_id, false);
                }
                metrics.processing_files.store(0, Ordering::Relaxed);
            }

            // Block on the inotify fd instead of busy-polling every 40ms.
            // Use a short timeout only while debounce/cookie queues have pending items.
            let poll_timeout_ms = if queue.is_empty() && cookies.is_empty() {
                1000
            } else {
                50
            };
            let mut pfd = libc::pollfd {
                fd: inotify.as_raw_fd(),
                events: libc::POLLIN,
                revents: 0,
            };
            // SAFETY: `pfd` points to a valid `pollfd` struct with `nfds = 1` and a valid inotify fd.
            let _ = unsafe { libc::poll(&mut pfd, 1, poll_timeout_ms) };
        }

        metrics.watch_active.store(false, Ordering::Relaxed);
        metrics.watched_dirs.store(0, Ordering::Relaxed);
        metrics.pending_events.store(0, Ordering::Relaxed);
        metrics.processing_files.store(0, Ordering::Relaxed);
    })
}

/// Helper to create an [`EmbedBatchFn`] from an `Arc<Mutex<LocalEmbeddingEngine>>`.
#[must_use]
pub fn make_embed_fn(engine: Arc<Mutex<LocalEmbeddingEngine>>) -> EmbedBatchFn {
    Arc::new(move |texts: &[&str]| {
        let mut eng = engine
            .lock()
            .map_err(|_| "embedding engine lock poisoned".to_string())?;
        eng.embed_documents(texts).map_err(|e| e.to_string())
    })
}

/// Tracks active root watchers for multi-root synchronization.
#[derive(Default)]
pub struct WatcherPool {
    watchers: HashMap<i64, (Arc<AtomicBool>, Arc<RootWatchMetrics>)>,
}

impl WatcherPool {
    pub fn start_root(
        &mut self,
        ctx: SyncContext,
        root_id: i64,
        root_path: PathBuf,
        debounce: Duration,
    ) {
        self.stop_root(root_id);
        let stop = Arc::new(AtomicBool::new(false));
        let metrics = Arc::new(RootWatchMetrics::default());
        spawn_root_watcher(
            ctx,
            root_id,
            root_path,
            debounce,
            Arc::clone(&stop),
            Arc::clone(&metrics),
        );
        self.watchers.insert(root_id, (stop, metrics));
    }

    pub fn stop_root(&mut self, root_id: i64) {
        if let Some((stop, _)) = self.watchers.remove(&root_id) {
            stop.store(true, Ordering::Relaxed);
        }
    }

    pub fn stop_all(&mut self) {
        for (_, (stop, _)) in self.watchers.drain() {
            stop.store(true, Ordering::Relaxed);
        }
    }

    #[must_use]
    pub fn status_for(&self, root_id: i64, db: &Storage) -> RootSyncStatus {
        if let Some((_, metrics)) = self.watchers.get(&root_id) {
            metrics.snapshot(root_id, db)
        } else {
            RootWatchMetrics::default().snapshot(root_id, db)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use findora_common::SearchFilters;
    use findora_search::execute_search;

    fn fresh_temp_dir(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(name);
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).expect("mkdir");
        dir
    }

    #[test]
    fn live_inotify_handles_new_dir_race_create_modify_atomic_rename_and_delete() {
        let base = fresh_temp_dir("findora_sync_live_test");
        let root_dir = base.join("root");
        std::fs::create_dir_all(&root_dir).expect("mkdir root");
        let db_path = base.join("sync.db");

        let storage = Arc::new(Mutex::new(Storage::open(&db_path).expect("open db")));
        let canon_root = std::fs::canonicalize(&root_dir).expect("canon");
        let root_id = {
            let mut db = storage.lock().expect("lock");
            db.add_root(
                &canon_root.to_string_lossy(),
                canon_root.as_os_str().as_bytes(),
                "root",
            )
            .expect("add root")
            .id
        };

        let ctx = SyncContext {
            storage: Arc::clone(&storage),
            exclusions: ExclusionConfig::default(),
            extraction_config: ExtractionConfig::default(),
            chunk_config: ChunkConfig::default(),
            embed_batch: None,
        };

        let mut pool = WatcherPool::default();
        pool.start_root(ctx, root_id, canon_root.clone(), Duration::from_millis(60));
        std::thread::sleep(Duration::from_millis(100));

        // 1. New-directory race regression: create subdir and IMMEDIATELY write nested file
        let nested_dir = canon_root.join("fresh_pkg");
        let nested_file = nested_dir.join("auth_handler.rs");
        std::fs::create_dir(&nested_dir).expect("mkdir fresh_pkg");
        std::fs::write(&nested_file, "pub fn verify_jwt() {}").expect("write nested");

        // 2. Atomic save pattern (temp file -> rename)
        let tmp_file = canon_root.join(".save.tmp");
        let final_file = canon_root.join("notes.md");
        std::fs::write(&tmp_file, "# Network Notes\nTCP congestion").expect("write tmp");
        std::fs::rename(&tmp_file, &final_file).expect("atomic rename");

        std::thread::sleep(Duration::from_millis(300));

        {
            let db = storage.lock().expect("lock");
            let r1 = execute_search(&db, "verify_jwt", &SearchFilters::default(), 10)
                .expect("search fn");
            assert_eq!(r1.results.len(), 1);
            assert_eq!(r1.results[0].name, "auth_handler.rs");

            let r2 = execute_search(&db, "congestion", &SearchFilters::default(), 10)
                .expect("search md");
            assert_eq!(r2.results.len(), 1);
            assert_eq!(r2.results[0].name, "notes.md");
        }

        // 3. Delete file -> must disappear from all search modes
        std::fs::remove_file(&nested_file).expect("rm nested");
        std::thread::sleep(Duration::from_millis(250));
        {
            let db = storage.lock().expect("lock");
            let r_gone = execute_search(&db, "verify_jwt", &SearchFilters::default(), 10)
                .expect("search gone");
            assert!(r_gone.results.is_empty());
        }

        pool.stop_all();
        let _ = std::fs::remove_dir_all(&base);
    }
}
