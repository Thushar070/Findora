use findora_common::{ExclusionConfig, RootStatus};
use findora_filesystem::{ExclusionMatcher, discover_root, validate_root_candidate};
use findora_storage::Storage;
use std::sync::atomic::AtomicBool;
use std::time::Instant;

#[test]
fn discovery_and_sqlite_persistence_5000_files() {
    let base = std::env::temp_dir().join("findora_p2_bench_5k");
    let _ = std::fs::remove_dir_all(&base);
    let root_dir = base.join("tree");
    let db_path = base.join("bench.db");

    for d in 0..50 {
        let sub = root_dir.join(format!("dir_{d:02}"));
        std::fs::create_dir_all(&sub).expect("mkdir");
        for f in 0..100 {
            std::fs::write(sub.join(format!("file_{f:03}.txt")), b"findora bench").expect("write");
        }
    }

    let validated = validate_root_candidate(&root_dir, &[]).expect("validate");
    let mut db = Storage::open(&db_path).expect("open db");
    let root = db
        .add_root(
            &validated.display_path,
            &validated.path_bytes,
            &validated.display_name,
        )
        .expect("add root");

    let handle = db.begin_scan(root.id).expect("begin scan");
    let matcher = ExclusionMatcher::from_config(&ExclusionConfig::default());
    let stop = AtomicBool::new(false);

    let t0 = Instant::now();
    let summary = discover_root(&validated.canonical_path, &matcher, &stop, |batch| {
        db.upsert_entries_batch(root.id, handle.scan_gen, batch)
    })
    .expect("discover");
    db.finish_scan(
        root.id,
        handle,
        RootStatus::Completed,
        summary.files_discovered,
        summary.dirs_discovered,
        summary.errors_count,
        None,
    )
    .expect("finish");
    let elapsed_ms = t0.elapsed().as_secs_f64() * 1000.0;

    assert_eq!(summary.files_discovered, 5000);
    assert_eq!(summary.dirs_discovered, 50);
    assert_eq!(db.count_entries_for_root(root.id).expect("count"), 5050);

    eprintln!(
        "[bench] 5000 files + 50 dirs discovered & persisted in {elapsed_ms:.2} ms ({:.0} entries/sec)",
        5050.0 / (elapsed_ms / 1000.0)
    );

    let _ = std::fs::remove_dir_all(&base);
}
