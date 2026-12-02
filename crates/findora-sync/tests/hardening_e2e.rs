//! Phase 8 end-to-end regression, failure/stress, and stability tests.

use std::fs;
use std::os::unix::ffi::OsStrExt;
use std::os::unix::fs::PermissionsExt;
use std::path::PathBuf;
use std::sync::atomic::AtomicBool;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use findora_common::{
    ChunkConfig, DEFAULT_MODEL_ID, ExclusionConfig, ExtractionConfig, SearchFilters, SearchMode,
};
use findora_extract::extract_file_text;
use findora_parse::parse_file_structure;
use findora_search::{execute_hybrid_search, execute_search};
use findora_storage::Storage;
use findora_sync::{SyncContext, WatcherPool, reconcile_root};

struct TempDirGuard {
    path: PathBuf,
}

impl TempDirGuard {
    fn new(prefix: &str) -> Self {
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap_or_default()
            .as_nanos();
        let path = std::env::temp_dir().join(format!(
            "findora_p8_{prefix}_{}_{nanos}",
            std::process::id()
        ));
        fs::create_dir_all(&path).expect("create temp dir");
        Self { path }
    }
}

impl Drop for TempDirGuard {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.path);
    }
}

fn count_open_fds() -> usize {
    fs::read_dir("/proc/self/fd")
        .map(|rd| rd.count())
        .unwrap_or(0)
}

fn wait_until<F: FnMut() -> bool>(timeout: Duration, mut pred: F, msg: &str) {
    let start = Instant::now();
    while !pred() {
        assert!(start.elapsed() < timeout, "timeout: {msg}");
        std::thread::sleep(Duration::from_millis(25));
    }
}

#[test]
fn e2e_full_lifecycle_sync_reconcile_and_consistency() {
    let dir = TempDirGuard::new("e2e");
    let root_a = dir.path.join("root_a");
    let root_b = dir.path.join("root_b");
    fs::create_dir_all(&root_a).expect("mkdir a");
    fs::create_dir_all(&root_b).expect("mkdir b");

    // Seed initial files in root_a
    fs::write(
        root_a.join("auth_service.rs"),
        "pub fn verify_jwt_signature(token: &str) -> bool { !token.is_empty() }\n",
    )
    .expect("write rs");
    fs::write(
        root_a.join("architecture.md"),
        "# System Overview\n\n## Database Consistency\nSQLite WAL keeps indexes atomic.\n",
    )
    .expect("write md");
    fs::write(root_b.join("isolated.txt"), "root_b secret token\n").expect("write b");

    let db_path = dir.path.join("e2e.db");
    let storage = Arc::new(Mutex::new(Storage::open(&db_path).expect("open db")));
    let canon_a = fs::canonicalize(&root_a).expect("canon a");
    let canon_b = fs::canonicalize(&root_b).expect("canon b");

    let (id_a, id_b) = {
        let mut db = storage.lock().expect("lock");
        assert!(db.verify_consistency().expect("initial clean").is_clean());
        let a = db
            .add_root(
                &canon_a.to_string_lossy(),
                canon_a.as_os_str().as_bytes(),
                "RootA",
            )
            .expect("add a")
            .id;
        let b = db
            .add_root(
                &canon_b.to_string_lossy(),
                canon_b.as_os_str().as_bytes(),
                "RootB",
            )
            .expect("add b")
            .id;
        (a, b)
    };

    let ctx = SyncContext {
        storage: Arc::clone(&storage),
        exclusions: ExclusionConfig::default(),
        extraction_config: ExtractionConfig::default(),
        chunk_config: ChunkConfig::default(),
        embed_batch: None,
    };

    // Initial reconciliation of both roots
    let stop = AtomicBool::new(false);
    reconcile_root(&ctx, id_a, &canon_a, &stop).expect("reconcile a");
    reconcile_root(&ctx, id_b, &canon_b, &stop).expect("reconcile b");

    // Verify keyword, hybrid, symbol, and section search + root isolation
    {
        let db = storage.lock().expect("lock");
        let kw =
            execute_search(&db, "verify_jwt_signature", &SearchFilters::default(), 10).expect("kw");
        assert_eq!(kw.results.len(), 1);
        assert_eq!(kw.results[0].root_id, id_a);

        let hyb = execute_hybrid_search(
            &db,
            "Database Consistency",
            None,
            DEFAULT_MODEL_ID,
            &SearchFilters {
                root_id: Some(id_a),
                ..SearchFilters::default()
            },
            SearchMode::Hybrid,
            10,
        )
        .expect("hyb");
        assert!(!hyb.results.is_empty());

        // Cross-root filter must not leak root_b into root_a
        let isolated = execute_search(
            &db,
            "isolated.txt",
            &SearchFilters {
                root_id: Some(id_a),
                ..SearchFilters::default()
            },
            10,
        )
        .expect("isolated");
        assert!(isolated.results.is_empty());
        assert!(
            db.verify_consistency()
                .expect("clean after reconcile")
                .is_clean()
        );
    }

    // Start live inotify monitoring on root_a
    let mut pool = WatcherPool::default();
    pool.start_root(
        ctx.clone(),
        id_a,
        canon_a.clone(),
        Duration::from_millis(60),
    );
    std::thread::sleep(Duration::from_millis(80));

    // Create, modify, rename, create subdir, rename subdir, delete
    let created = canon_a.join("fresh_note.txt");
    fs::write(&created, "initial phase8 token\n").expect("create");
    wait_until(
        Duration::from_secs(5),
        || {
            let db = storage.lock().expect("lock");
            !execute_search(&db, "initial phase8 token", &SearchFilters::default(), 5)
                .expect("s")
                .results
                .is_empty()
        },
        "create sync",
    );

    fs::write(&created, "modified phase8 token\n").expect("modify");
    wait_until(
        Duration::from_secs(5),
        || {
            let db = storage.lock().expect("lock");
            !execute_search(&db, "modified phase8 token", &SearchFilters::default(), 5)
                .expect("s")
                .results
                .is_empty()
        },
        "modify sync",
    );

    let renamed = canon_a.join("renamed_note.txt");
    fs::rename(&created, &renamed).expect("rename");
    wait_until(
        Duration::from_secs(5),
        || {
            let db = storage.lock().expect("lock");
            let has_new = !execute_search(&db, "renamed_note.txt", &SearchFilters::default(), 5)
                .expect("s")
                .results
                .is_empty();
            let has_old = !execute_search(&db, "fresh_note.txt", &SearchFilters::default(), 5)
                .expect("s")
                .results
                .is_empty();
            has_new && !has_old
        },
        "rename sync",
    );

    let sub1 = canon_a.join("dir_one");
    fs::create_dir_all(&sub1).expect("mkdir sub1");
    fs::write(sub1.join("nested.txt"), "nested dir payload\n").expect("write nested");
    let sub2 = canon_a.join("dir_two");
    std::thread::sleep(Duration::from_millis(120));
    fs::rename(&sub1, &sub2).expect("rename dir");
    wait_until(
        Duration::from_secs(5),
        || {
            let db = storage.lock().expect("lock");
            execute_search(&db, "nested.txt", &SearchFilters::default(), 5)
                .expect("s")
                .results
                .iter()
                .any(|r| r.relative_path == "dir_two/nested.txt")
        },
        "dir rename sync",
    );

    fs::remove_file(&renamed).expect("delete renamed");
    wait_until(
        Duration::from_secs(5),
        || {
            let db = storage.lock().expect("lock");
            execute_search(&db, "renamed_note.txt", &SearchFilters::default(), 5)
                .expect("s")
                .results
                .is_empty()
        },
        "delete sync",
    );

    // Pause monitoring, mutate offline, resume & reconcile
    pool.stop_root(id_a);
    fs::write(canon_a.join("offline_added.txt"), "added while paused\n").expect("offline add");
    reconcile_root(&ctx, id_a, &canon_a, &stop).expect("reconcile after pause");
    pool.start_root(
        ctx.clone(),
        id_a,
        canon_a.clone(),
        Duration::from_millis(60),
    );
    pool.stop_all();

    // Remove root_a, reopen DB (restart simulation), verify consistency & source files intact
    {
        let mut db = storage.lock().expect("lock");
        assert!(
            !execute_search(&db, "offline_added.txt", &SearchFilters::default(), 5)
                .expect("s")
                .results
                .is_empty()
        );
        db.remove_root(id_a).expect("remove root_a");
        assert!(
            db.verify_consistency()
                .expect("clean after remove")
                .is_clean()
        );
    }
    drop(ctx);
    drop(storage);

    let reopened = Storage::open(&db_path).expect("reopen");
    assert!(
        reopened
            .verify_consistency()
            .expect("clean on reopen")
            .is_clean()
    );
    assert!(canon_a.join("auth_service.rs").exists());
    assert!(canon_b.join("isolated.txt").exists());
}

#[test]
fn failure_resilience_malformed_binary_unreadable_and_missing_root() {
    let dir = TempDirGuard::new("failures");
    let root = dir.path.join("root");
    fs::create_dir_all(&root).expect("mkdir");

    // 1. Malformed PDF, malformed DOCX, binary with .txt extension, unreadable file
    let bad_pdf = root.join("corrupt.pdf");
    let bad_docx = root.join("corrupt.docx");
    let binary_txt = root.join("binary.txt");
    let unreadable = root.join("unreadable.txt");
    fs::write(&bad_pdf, b"%PDF-1.4\nnot a valid pdf body\x00\xff").expect("write bad pdf");
    fs::write(&bad_docx, b"PK\x03\x04corrupt zip payload").expect("write bad docx");
    fs::write(&binary_txt, b"\x00\x01\x02\x03\xff\xfeELF_FAKE").expect("write bin");
    fs::write(&unreadable, b"secret readable?").expect("write unreadable");
    fs::set_permissions(&unreadable, fs::Permissions::from_mode(0o000)).expect("chmod 000");

    let cfg = ExtractionConfig::default();
    let _ = extract_file_text(&bad_pdf, Some("pdf"), &cfg);
    let _ = extract_file_text(&bad_docx, Some("docx"), &cfg);
    let bin_res = extract_file_text(&binary_txt, Some("txt"), &cfg);
    assert!(
        bin_res.text.is_none(),
        "binary .txt must not index binary bytes"
    );
    let un_res = extract_file_text(&unreadable, Some("txt"), &cfg);
    let _ = un_res;

    // Malformed source file must not panic Tree-sitter
    let bad_rs = root.join("bad.rs");
    fs::write(&bad_rs, "fn broken( { let x = ;;;").expect("write bad rs");
    let parsed = parse_file_structure(&bad_rs, Some("rs"));
    assert!(parsed.status == "ok" || parsed.status == "error");

    // Restore permissions before cleanup
    let _ = fs::set_permissions(&unreadable, fs::Permissions::from_mode(0o644));

    // Missing root during reconcile returns error cleanly without corrupting DB
    let db = Arc::new(Mutex::new(
        Storage::open(&dir.path.join("fail.db")).expect("open"),
    ));
    let missing_root = dir.path.join("vanished_root");
    let root_id = {
        let mut guard = db.lock().expect("lock");
        guard
            .add_root(
                &missing_root.to_string_lossy(),
                missing_root.as_os_str().as_bytes(),
                "Missing",
            )
            .expect("add")
            .id
    };
    let ctx = SyncContext {
        storage: Arc::clone(&db),
        exclusions: ExclusionConfig::default(),
        extraction_config: cfg,
        chunk_config: ChunkConfig::default(),
        embed_batch: None,
    };
    let stop = AtomicBool::new(false);
    assert!(reconcile_root(&ctx, root_id, &missing_root, &stop).is_err());
    assert!(
        db.lock()
            .expect("lock")
            .verify_consistency()
            .expect("clean")
            .is_clean()
    );
}

#[test]
fn stability_repeated_cycles_no_fd_leak() {
    let dir = TempDirGuard::new("stability");
    let root = dir.path.join("root");
    fs::create_dir_all(&root).expect("mkdir");
    let canon = fs::canonicalize(&root).expect("canon");

    let storage = Arc::new(Mutex::new(
        Storage::open(&dir.path.join("stab.db")).expect("open"),
    ));
    let root_id = {
        let mut db = storage.lock().expect("lock");
        db.add_root(
            &canon.to_string_lossy(),
            canon.as_os_str().as_bytes(),
            "Stab",
        )
        .expect("add")
        .id
    };
    let ctx = SyncContext {
        storage: Arc::clone(&storage),
        exclusions: ExclusionConfig::default(),
        extraction_config: ExtractionConfig::default(),
        chunk_config: ChunkConfig::default(),
        embed_batch: None,
    };

    let fd_before = count_open_fds();
    let start = Instant::now();
    for cycle in 0..8 {
        let mut pool = WatcherPool::default();
        pool.start_root(
            ctx.clone(),
            root_id,
            canon.clone(),
            Duration::from_millis(40),
        );
        let p = canon.join(format!("cycle_{cycle}.txt"));
        fs::write(&p, format!("stability iteration {cycle}\n")).expect("write");
        std::thread::sleep(Duration::from_millis(70));
        {
            let db = storage.lock().expect("lock");
            let _ =
                execute_search(&db, "stability", &SearchFilters::default(), 10).expect("search");
        }
        let _ = fs::remove_file(&p);
        pool.stop_all();
    }
    std::thread::sleep(Duration::from_millis(50));
    let fd_after = count_open_fds();
    let elapsed = start.elapsed();

    println!(
        "[stability] 8 watcher/search cycles in {:?}: fd_before={}, fd_after={}",
        elapsed, fd_before, fd_after
    );
    assert!(
        fd_after <= fd_before + 2,
        "possible FD leak: before={fd_before}, after={fd_after}"
    );
}
