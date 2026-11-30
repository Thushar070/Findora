use findora_common::{EntryType, ExtractionConfig, RootStatus, SearchFilters};
use findora_extract::extract_file_text;
use findora_search::execute_search;
use findora_storage::{DiscoveredEntry, ExtractionStatus, Storage};
use std::time::Instant;

fn bench_scale(count: usize) {
    let dir = std::env::temp_dir().join(format!("findora_p3_bench_{count}"));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).expect("mkdir");
    let db_path = dir.join("bench.db");

    // Measure extraction throughput on 100 real sample files
    let sample_dir = dir.join("samples");
    std::fs::create_dir_all(&sample_dir).expect("mkdir samples");
    for i in 0..100 {
        std::fs::write(
            sample_dir.join(format!("doc_{i}.md")),
            format!(
                "# Document {i}\nSupabase authentication and BFS implementation notes item {i}.\n"
            ),
        )
        .expect("write sample");
    }
    let ext_cfg = ExtractionConfig::default();
    let t_ext = Instant::now();
    for i in 0..100 {
        let p = sample_dir.join(format!("doc_{i}.md"));
        let out = extract_file_text(&p, Some("md"), &ext_cfg);
        assert_eq!(out.status, ExtractionStatus::Ok);
    }
    let ext_ms = t_ext.elapsed().as_secs_f64() * 1000.0;

    let mut db = Storage::open(&db_path).expect("open db");
    let root = db
        .add_root(
            &dir.to_string_lossy(),
            dir.to_string_lossy().as_bytes(),
            "bench",
        )
        .expect("add root");
    let handle = db.begin_scan(root.id).expect("begin");

    let batch_size = 500;
    let mut batch = Vec::with_capacity(batch_size);
    for i in 0..count {
        let ext = if i % 10 == 0 {
            "pdf"
        } else if i % 3 == 0 {
            "rs"
        } else {
            "md"
        };
        let name = if i == count / 2 {
            "computer_networks_syllabus.pdf".to_string()
        } else {
            format!("module_{i:05}.{ext}")
        };
        batch.push(DiscoveredEntry {
            relative_path: format!("src/{name}"),
            path_bytes: dir
                .join("src")
                .join(&name)
                .to_string_lossy()
                .as_bytes()
                .to_vec(),
            parent_rel_path: "src".to_string(),
            name,
            extension: Some(ext.to_string()),
            entry_type: EntryType::File,
            size_bytes: 1024 + (i as i64 % 5000),
            modified_ts: Some(1_700_000_000 + i as i64),
            created_ts: None,
            inode: Some(i as i64),
            device_id: Some(1),
        });
        if batch.len() >= batch_size {
            db.upsert_entries_batch(root.id, handle.scan_gen, &batch)
                .expect("upsert");
            batch.clear();
        }
    }
    if !batch.is_empty() {
        db.upsert_entries_batch(root.id, handle.scan_gen, &batch)
            .expect("upsert final");
    }
    db.finish_scan(
        root.id,
        handle,
        RootStatus::Completed,
        count as i64,
        1,
        0,
        None,
    )
    .expect("finish");

    // Populate extracted text for 10% of rows so FTS5 content + snippet queries are exercised
    let cands = db
        .entries_needing_extraction(root.id, count / 10)
        .expect("cands");
    for (idx, c) in cands.iter().enumerate() {
        let txt = if idx == 42 {
            "Machine learning assignment: gradient descent and BFS implementation in Rust"
        } else {
            "General technical notes on systems programming and databases"
        };
        db.store_extraction_result(
            c.entry_id,
            root.id,
            ExtractionStatus::Ok,
            Some(txt),
            c.size_bytes,
            c.modified_ts,
            None,
        )
        .expect("store");
    }

    // Metadata filter query
    let t_meta = Instant::now();
    let meta_res = execute_search(
        &db,
        "",
        &SearchFilters {
            extension: Some("pdf".to_string()),
            ..Default::default()
        },
        50,
    )
    .expect("meta search");
    let meta_ms = t_meta.elapsed().as_secs_f64() * 1000.0;
    assert_eq!(meta_res.results.len(), 50);

    // Cold FTS5 + snippet query
    let t_cold = Instant::now();
    let fts_cold =
        execute_search(&db, "BFS implementation", &SearchFilters::default(), 20).expect("fts cold");
    let cold_ms = t_cold.elapsed().as_secs_f64() * 1000.0;
    assert!(!fts_cold.results.is_empty());

    // Warm FTS5 + snippet query
    let t_warm = Instant::now();
    let fts_warm =
        execute_search(&db, "BFS implementation", &SearchFilters::default(), 20).expect("fts warm");
    let warm_ms = t_warm.elapsed().as_secs_f64() * 1000.0;
    assert!(!fts_warm.results.is_empty());

    let db_bytes = std::fs::metadata(&db_path).expect("stat db").len();
    eprintln!(
        "[p3_bench n={count}] ext100={ext_ms:.2}ms | meta={meta_ms:.2}ms | fts_cold={cold_ms:.2}ms | fts_warm={warm_ms:.2}ms | db={:.2}MiB",
        db_bytes as f64 / (1024.0 * 1024.0)
    );

    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn benchmark_5k_10k_50k_search() {
    bench_scale(5_000);
    bench_scale(10_000);
    bench_scale(50_000);
}
