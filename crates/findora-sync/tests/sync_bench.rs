//! Phase 6 benchmarks for incremental filesystem monitoring & synchronization.

use std::fs;
use std::os::unix::ffi::OsStrExt;
use std::path::Path;
use std::sync::atomic::AtomicBool;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use findora_common::{ChunkConfig, ExclusionConfig, ExtractionConfig, SearchFilters};
use findora_search::execute_search;
use findora_storage::Storage;
use findora_sync::{SyncContext, WatcherPool, reconcile_root};

struct TempBenchDir {
    path: std::path::PathBuf,
}

impl TempBenchDir {
    fn new(prefix: &str) -> Self {
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap_or_default()
            .as_nanos();
        let path = std::env::temp_dir().join(format!(
            "findora_sync_bench_{prefix}_{}_{nanos}",
            std::process::id()
        ));
        fs::create_dir_all(&path).expect("create bench dir");
        Self { path }
    }
}

impl Drop for TempBenchDir {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.path);
    }
}

fn setup_bench(prefix: &str) -> (TempBenchDir, Arc<Mutex<Storage>>, i64, SyncContext) {
    let dir = TempBenchDir::new(prefix);
    let root_dir = dir.path.join("root");
    fs::create_dir_all(&root_dir).expect("create root dir");
    let db_path = dir.path.join("bench.db");
    let mut storage = Storage::open(&db_path).expect("open storage");
    let canonical = fs::canonicalize(&root_dir).expect("canonicalize root");
    let root = storage
        .add_root(
            &canonical.to_string_lossy(),
            canonical.as_os_str().as_bytes(),
            "Bench",
        )
        .expect("add root");
    let storage = Arc::new(Mutex::new(storage));
    let ctx = SyncContext {
        storage: Arc::clone(&storage),
        exclusions: ExclusionConfig::default(),
        extraction_config: ExtractionConfig::default(),
        chunk_config: ChunkConfig::default(),
        embed_batch: None,
    };
    (dir, storage, root.id, ctx)
}

fn wait_for_counts(
    storage: &Arc<Mutex<Storage>>,
    root_id: i64,
    expected_files: i64,
    expected_dirs: i64,
    timeout: Duration,
) -> Duration {
    let start = Instant::now();
    loop {
        let (files, dirs) = {
            let db = storage.lock().expect("lock storage");
            db.get_root(root_id)
                .expect("get root")
                .map(|r| (r.file_count, r.dir_count))
                .unwrap_or((0, 0))
        };
        if files == expected_files && dirs == expected_dirs {
            return start.elapsed();
        }
        assert!(
            start.elapsed() < timeout,
            "timed out waiting for files={expected_files}, dirs={expected_dirs}; got files={files}, dirs={dirs}"
        );
        std::thread::sleep(Duration::from_millis(25));
    }
}

fn run_create_burst_bench(file_count: usize) {
    let (dir, storage, root_id, ctx) = setup_bench(&format!("burst_{file_count}"));
    let canonical_root = fs::canonicalize(dir.path.join("root")).expect("canonical root");
    let mut pool = WatcherPool::default();
    pool.start_root(
        ctx,
        root_id,
        canonical_root.clone(),
        Duration::from_millis(100),
    );

    std::thread::sleep(Duration::from_millis(50));

    let write_start = Instant::now();
    for i in 0..file_count {
        let p = canonical_root.join(format!("note_{i:04}.txt"));
        fs::write(&p, format!("incremental sync benchmark document {i}\n")).expect("write file");
    }
    let write_elapsed = write_start.elapsed();
    let sync_elapsed = wait_for_counts(
        &storage,
        root_id,
        file_count as i64,
        0,
        Duration::from_secs(60),
    );

    let db = storage.lock().expect("lock db");
    let sync_status = pool.status_for(root_id, &db);
    pool.stop_all();

    println!(
        "[bench] create_burst({file_count}): write={:?}, sync_total={:?}, overflows={}",
        write_elapsed, sync_elapsed, sync_status.overflow_count
    );
}

#[test]
fn bench_1000_and_5000_file_creation_bursts() {
    run_create_burst_bench(1_000);
    run_create_burst_bench(5_000);
}

#[test]
fn bench_rapid_modifications_coalescing_and_dir_rename_delete() {
    let (dir, storage, root_id, ctx) = setup_bench("coalesce_rename");
    let canonical_root = fs::canonicalize(dir.path.join("root")).expect("canonical root");
    let mut pool = WatcherPool::default();
    pool.start_root(
        ctx,
        root_id,
        canonical_root.clone(),
        Duration::from_millis(120),
    );
    std::thread::sleep(Duration::from_millis(50));

    // Create 10 files and rapidly overwrite each 50 times (500 writes total).
    let subdir = canonical_root.join("alpha");
    fs::create_dir_all(&subdir).expect("create subdir");
    let coalesce_start = Instant::now();
    for round in 0..50 {
        for idx in 0..10 {
            let p = subdir.join(format!("doc_{idx}.md"));
            fs::write(
                &p,
                format!("round {round} unique_token_final_{round}_{idx}\n"),
            )
            .expect("write doc");
        }
    }
    wait_for_counts(&storage, root_id, 10, 1, Duration::from_secs(15));
    let deadline = Instant::now() + Duration::from_secs(10);
    loop {
        let found = {
            let db = storage.lock().expect("lock db");
            execute_search(
                &db,
                "unique_token_final_49_9",
                &SearchFilters {
                    root_id: Some(root_id),
                    ..SearchFilters::default()
                },
                5,
            )
            .expect("search")
        };
        if !found.results.is_empty() {
            break;
        }
        assert!(
            Instant::now() < deadline,
            "timed out waiting for coalesced final content"
        );
        std::thread::sleep(Duration::from_millis(30));
    }
    let coalesce_elapsed = coalesce_start.elapsed();

    // Rename directory alpha -> beta
    let renamed_dir = canonical_root.join("beta");
    let rename_start = Instant::now();
    fs::rename(&subdir, &renamed_dir).expect("rename dir");
    let rename_deadline = Instant::now() + Duration::from_secs(10);
    loop {
        let has_beta = {
            let db = storage.lock().expect("lock db");
            execute_search(
                &db,
                "doc_9.md",
                &SearchFilters {
                    root_id: Some(root_id),
                    ..SearchFilters::default()
                },
                5,
            )
            .expect("search")
            .results
            .iter()
            .any(|h| h.relative_path.starts_with("beta/"))
        };
        if has_beta {
            break;
        }
        assert!(
            Instant::now() < rename_deadline,
            "timed out waiting for dir rename"
        );
        std::thread::sleep(Duration::from_millis(25));
    }
    let rename_elapsed = rename_start.elapsed();

    // Delete directory subtree beta
    fs::remove_dir_all(&renamed_dir).expect("remove beta dir");
    let delete_elapsed = wait_for_counts(&storage, root_id, 0, 0, Duration::from_secs(10));

    pool.stop_all();
    println!(
        "[bench] coalesce_500_writes={:?}, dir_rename={:?}, subtree_delete={:?}",
        coalesce_elapsed, rename_elapsed, delete_elapsed
    );
}

#[test]
fn bench_simulated_overflow_full_reconcile() {
    let (dir, storage, root_id, ctx) = setup_bench("reconcile_overflow");
    let canonical_root = fs::canonicalize(dir.path.join("root")).expect("canonical root");
    for i in 0..500 {
        let p = canonical_root.join(format!("item_{i:04}.txt"));
        fs::write(&p, format!("reconcile payload {i}\n")).expect("write item");
    }
    let stop = AtomicBool::new(false);
    let start = Instant::now();
    reconcile_root(&ctx, root_id, Path::new(&canonical_root), &stop).expect("reconcile_root");
    let elapsed = start.elapsed();

    let db = storage.lock().expect("lock db");
    let root = db
        .get_root(root_id)
        .expect("get root")
        .expect("root exists");
    assert_eq!(root.file_count, 500);
    let (_last_sync_at, last_reconcile_at, needs_reconcile, _overflow_count, _last_error) =
        db.get_root_sync_state(root_id).expect("sync state");
    assert!(!needs_reconcile);
    assert!(last_reconcile_at.is_some());

    println!("[bench] full_reconcile(500 files)={:?}", elapsed);
}
