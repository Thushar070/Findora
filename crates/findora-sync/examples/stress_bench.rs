use findora_common::{
    ChunkConfig, ExclusionConfig, ExtractionConfig, RootStatus, SearchFilters, SearchMode,
};
use findora_extract::{EXTRACTOR_VERSION, extract_file_text, is_supported_extension};
use findora_filesystem::{ExclusionMatcher, discover_root};
use findora_parse::{PARSER_VERSION, parse_file_structure};
use findora_search::execute_hybrid_search;
use findora_storage::{ExtractionBatchItem, ParseBatchItem, Storage};
use findora_sync::{SyncContext, WatcherPool};
use std::fs;
use std::os::unix::ffi::OsStrExt;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

struct Lcg(u64);
impl Lcg {
    fn next(&mut self) -> u64 {
        self.0 = self.0.wrapping_mul(6364136223846793005).wrapping_add(1);
        self.0
    }
}

fn read_proc_mem_kb() -> (u64, u64) {
    let mut rss_kb = 0u64;
    let mut pss_kb = 0u64;
    if let Ok(s) = fs::read_to_string("/proc/self/smaps_rollup") {
        for line in s.lines() {
            if let Some(rest) = line.strip_prefix("Rss:") {
                rss_kb = rest
                    .split_whitespace()
                    .next()
                    .and_then(|v| v.parse().ok())
                    .unwrap_or(0);
            } else if let Some(rest) = line.strip_prefix("Pss:") {
                pss_kb = rest
                    .split_whitespace()
                    .next()
                    .and_then(|v| v.parse().ok())
                    .unwrap_or(0);
            }
        }
    }
    (rss_kb, pss_kb)
}

fn generate_dataset(root: &Path, count: usize, seed: u64) {
    let _ = fs::remove_dir_all(root);
    fs::create_dir_all(root).expect("mkdir root");
    let mut rng = Lcg(seed);
    let exts = [
        "txt", "md", "json", "yaml", "html", "xml", "csv", "java", "js", "ts", "py", "rs", "c",
        "cpp", "sql", "sh", "conf", "bin", "pdf", "docx",
    ];
    let topics = [
        "authentication jwt token",
        "database migration sqlite wal",
        "distributed consensus raft",
        "quarterly budget variance",
        "kubernetes ingress tls",
        "machine learning gradient",
    ];

    let num_dirs = (count / 25).max(4);
    let mut dirs = Vec::with_capacity(num_dirs);
    for d in 0..num_dirs {
        let sub = match d % 4 {
            0 => root.join(format!("proj_{}/src/mod_{}", d / 4, d)),
            1 => root.join(format!("docs_{}/notes", d / 4)),
            2 => root.join(format!("research_{}/unicode_café", d / 4)),
            _ => root.join(format!("deep_{}/a/b/c", d / 4)),
        };
        fs::create_dir_all(&sub).expect("mkdir sub");
        dirs.push(sub);
    }

    for i in 0..count {
        let dir = &dirs[(rng.next() as usize) % dirs.len()];
        let ext = exts[(rng.next() as usize) % exts.len()];
        let topic = topics[(rng.next() as usize) % topics.len()];
        let fname = if i % 97 == 0 {
            format!("résumé_note_{i}.{ext}")
        } else if i % 53 == 0 {
            format!("shared_config.{ext}")
        } else {
            format!("file_{i}.{ext}")
        };
        let p = dir.join(fname);
        if i % 101 == 0 {
            let _ = fs::write(&p, b""); // empty file
        } else if ext == "bin" || ext == "pdf" || ext == "docx" {
            // Corrupted / binary placeholder to test safe error handling
            let _ = fs::write(&p, format!("BINARY_CORRUPT_HEADER_{i}_{topic}").as_bytes());
        } else if ext == "rs" || ext == "ts" || ext == "py" {
            let body = format!(
                "// {topic}\npub fn handler_{i}(input: &str) -> bool {{ /* {topic} */ !input.is_empty() }}\n"
            );
            let _ = fs::write(&p, body);
        } else {
            let body = format!("# Document {i}\n\nTopic: {topic}\nDetails for item {i}.\n");
            let _ = fs::write(&p, body);
        }
        if i % 500 == 499 {
            let _ = fs::set_permissions(&p, fs::Permissions::from_mode(0o000));
        }
    }
}

fn cleanup_dataset(root: &Path) {
    // Restore permissions on unreadable files before removal
    let mut stack = vec![root.to_path_buf()];
    while let Some(d) = stack.pop() {
        if let Ok(rd) = fs::read_dir(&d) {
            for e in rd.flatten() {
                let p = e.path();
                if p.is_dir() {
                    stack.push(p);
                } else {
                    let _ = fs::set_permissions(&p, fs::Permissions::from_mode(0o644));
                }
            }
        }
    }
    let _ = fs::remove_dir_all(root);
}

struct IndexPhaseTimings {
    total: Duration,
    discover_s: f64,
    extract_s: f64,
    parse_s: f64,
    files: u64,
    errors: u64,
    latencies: Vec<f64>,
}

fn run_full_index(
    storage: &Arc<Mutex<Storage>>,
    root_id: i64,
    root_path: &Path,
    run_concurrent_search: bool,
    db_path: &Path,
) -> IndexPhaseTimings {
    let t0 = Instant::now();
    let stop_search = Arc::new(AtomicBool::new(false));
    let latencies = Arc::new(Mutex::new(Vec::<f64>::new()));

    let search_handle = if run_concurrent_search {
        let stop_c = Arc::clone(&stop_search);
        let lat_c = Arc::clone(&latencies);
        let dbp = db_path.to_path_buf();
        Some(std::thread::spawn(move || {
            let ro = Storage::open_read_only(&dbp).expect("ro");
            let queries = ["authentication", "budget", "handler_42", "consensus"];
            let mut idx = 0usize;
            while !stop_c.load(Ordering::Relaxed) {
                let q = queries[idx % queries.len()];
                idx += 1;
                if let Ok(resp) = execute_hybrid_search(
                    &ro,
                    q,
                    None,
                    "none",
                    &SearchFilters::default(),
                    SearchMode::KeywordOnly,
                    25,
                ) {
                    if let Ok(mut g) = lat_c.lock() {
                        g.push(resp.query_time_ms);
                    }
                }
                std::thread::sleep(Duration::from_millis(15));
            }
        }))
    } else {
        None
    };

    let t_disc = Instant::now();
    let handle = {
        let mut db = storage.lock().expect("lock");
        db.begin_scan(root_id).expect("begin_scan")
    };
    let matcher = ExclusionMatcher::from_config(&ExclusionConfig::default());
    let stop = AtomicBool::new(false);
    let summary = discover_root(root_path, &matcher, &stop, |batch| {
        let mut db = storage.lock().expect("lock");
        db.upsert_entries_batch(root_id, handle.scan_gen, batch)
    })
    .expect("discover");

    {
        let mut db = storage.lock().expect("lock");
        db.finish_scan(
            root_id,
            handle,
            RootStatus::Completed,
            summary.files_discovered,
            summary.dirs_discovered,
            summary.errors_count,
            summary.sample_error.as_deref(),
        )
        .expect("finish_scan");
    }
    let discover_s = t_disc.elapsed().as_secs_f64();

    // Bounded worker pool extraction
    let t_ext = Instant::now();
    let config = ExtractionConfig::default();
    let mut ext_after_id: i64 = 0;
    loop {
        let cands = {
            let db = storage.lock().expect("lock");
            db.entries_needing_extraction_after(root_id, EXTRACTOR_VERSION, ext_after_id, 64)
                .expect("ext cands")
        };
        if let Some(last) = cands.last() {
            ext_after_id = last.entry_id;
        } else {
            break;
        }
        let prepared = Mutex::new(Vec::with_capacity(cands.len()));
        let next_idx = AtomicUsize::new(0);
        std::thread::scope(|s| {
            for _ in 0..4 {
                s.spawn(|| {
                    loop {
                        let i = next_idx.fetch_add(1, Ordering::Relaxed);
                        let Some(c) = cands.get(i) else { break };
                        let path = Storage::path_from_bytes(&c.path_bytes);
                        let ext = c.extension.as_deref().unwrap_or("").to_ascii_lowercase();
                        let sha = if is_supported_extension(c.extension.as_deref()) {
                            findora_embeddings::chunker::sha256_file_hex(&path).ok()
                        } else {
                            None
                        };
                        let cached = if let Some(ref sh) = sha {
                            storage.lock().ok().and_then(|db| {
                                db.lookup_extraction_cache(sh, EXTRACTOR_VERSION, &ext)
                                    .ok()
                                    .flatten()
                            })
                        } else {
                            None
                        };
                        let item = if let Some(hit) = cached {
                            ExtractionBatchItem {
                                entry_id: c.entry_id,
                                root_id: c.root_id,
                                status: hit.status,
                                extracted_text: hit.extracted_text,
                                source_size: c.size_bytes,
                                source_modified_ts: c.modified_ts,
                                error_message: hit.error_message,
                                extractor_version: EXTRACTOR_VERSION,
                                content_sha256: sha,
                                extension: ext,
                                cache_hit: true,
                            }
                        } else {
                            let out = extract_file_text(&path, c.extension.as_deref(), &config);
                            ExtractionBatchItem {
                                entry_id: c.entry_id,
                                root_id: c.root_id,
                                status: out.status,
                                extracted_text: out.text,
                                source_size: c.size_bytes,
                                source_modified_ts: c.modified_ts,
                                error_message: out.error,
                                extractor_version: EXTRACTOR_VERSION,
                                content_sha256: sha,
                                extension: ext,
                                cache_hit: false,
                            }
                        };
                        if let Ok(mut g) = prepared.lock() {
                            g.push(item);
                        }
                    }
                });
            }
        });
        let batch = prepared.into_inner().unwrap();
        let mut db = storage.lock().expect("lock");
        db.store_extraction_results_batch(&batch)
            .expect("store ext");
    }
    let extract_s = t_ext.elapsed().as_secs_f64();

    // Bounded worker pool parsing
    let t_parse = Instant::now();
    let mut parse_after_id: i64 = 0;
    loop {
        let cands = {
            let db = storage.lock().expect("lock");
            db.entries_needing_parsing_after(Some(root_id), PARSER_VERSION, parse_after_id, 64)
                .expect("parse cands")
        };
        if let Some(last) = cands.last() {
            parse_after_id = last.entry_id;
        } else {
            break;
        }
        let prepared = Mutex::new(Vec::with_capacity(cands.len()));
        let next_idx = AtomicUsize::new(0);
        std::thread::scope(|s| {
            for _ in 0..4 {
                s.spawn(|| {
                    loop {
                        let i = next_idx.fetch_add(1, Ordering::Relaxed);
                        let Some(c) = cands.get(i) else { break };
                        let path = Storage::path_from_bytes(&c.path_bytes);
                        let out = parse_file_structure(&path, c.extension.as_deref());
                        if let Ok(mut g) = prepared.lock() {
                            g.push(ParseBatchItem {
                                entry_id: c.entry_id,
                                root_id: c.root_id,
                                parser_version: PARSER_VERSION,
                                source_hash: c.source_hash.clone(),
                                status: out.status.to_string(),
                                error_message: out.error,
                                symbols: out.symbols,
                                relationships: out.relationships,
                                sections: out.sections,
                            });
                        }
                    }
                });
            }
        });
        let batch = prepared.into_inner().unwrap();
        let mut db = storage.lock().expect("lock");
        db.replace_entry_structures_batch(&batch)
            .expect("store parse");
    }
    let parse_s = t_parse.elapsed().as_secs_f64();

    stop_search.store(true, Ordering::Relaxed);
    if let Some(h) = search_handle {
        let _ = h.join();
    }
    let lats = latencies.lock().unwrap().clone();
    IndexPhaseTimings {
        total: t0.elapsed(),
        discover_s,
        extract_s,
        parse_s,
        files: summary.files_discovered as u64,
        errors: summary.errors_count as u64,
        latencies: lats,
    }
}

fn main() {
    let args: Vec<String> = std::env::args().collect();
    let mut base = PathBuf::from("/mnt/Data/tmp-findora-disk-bench");
    let mut sizes = Vec::new();
    let mut i = 1;
    while i < args.len() {
        if args[i] == "--base-dir" && i + 1 < args.len() {
            base = PathBuf::from(&args[i + 1]);
            i += 2;
        } else if let Ok(sz) = args[i].parse::<usize>() {
            sizes.push(sz);
            i += 1;
        } else {
            i += 1;
        }
    }
    if sizes.is_empty() {
        sizes = vec![10_000, 50_000, 100_000];
    }

    let _ = fs::remove_dir_all(&base);
    fs::create_dir_all(&base).expect("mkdir base");

    for size in sizes {
        let ds = base.join(format!("ds_{size}"));
        let db_path = base.join(format!("db_{size}.db"));
        let _ = fs::remove_file(&db_path);

        let tg = Instant::now();
        generate_dataset(&ds, size, 42_000 + size as u64);
        let gen_s = tg.elapsed().as_secs_f64();

        let storage = Arc::new(Mutex::new(Storage::open(&db_path).expect("open db")));
        let canon = fs::canonicalize(&ds).expect("canon");
        let root_id = {
            let mut db = storage.lock().expect("lock");
            db.add_root(
                &canon.to_string_lossy(),
                canon.as_os_str().as_bytes(),
                "stress",
            )
            .expect("add root")
            .id
        };

        // 1. Cold indexing + concurrent search
        let cold = run_full_index(&storage, root_id, &canon, true, &db_path);
        let (rss_kb, pss_kb) = read_proc_mem_kb();
        let db_bytes = fs::metadata(&db_path).map(|m| m.len()).unwrap_or(0);
        let wal_bytes = fs::metadata(format!("{}-wal", db_path.display()))
            .map(|m| m.len())
            .unwrap_or(0);

        let mut lats = cold.latencies;
        lats.sort_by(|a, b| a.partial_cmp(b).unwrap());
        let p50 = lats.get(lats.len() / 2).copied().unwrap_or(0.0);
        let p95 = lats.get((lats.len() * 95) / 100).copied().unwrap_or(0.0);
        let max_lat = lats.last().copied().unwrap_or(0.0);

        // 2. Warm indexing (unchanged)
        let warm = run_full_index(&storage, root_id, &canon, false, &db_path);
        let cs = storage.lock().unwrap().cache_stats().unwrap();

        println!(
            "DISK BASE={} SIZE={size} gen={gen_s:.2}s | COLD={:.2}s ({:.0} files/s; disc={:.2}s ext={:.2}s parse={:.2}s; files={} errs={}) | WARM={:.2}s ({:.0} files/s, speedup={:.1}x) | meta_hits={} meta_misses={} ext_hits={} ext_misses={} | search_during_idx(n={}): p50={p50:.2}ms p95={p95:.2}ms max={max_lat:.2}ms | bench_rss={:.1}MiB bench_pss={:.1}MiB db={:.1}MiB wal={:.1}MiB",
            base.display(),
            cold.total.as_secs_f64(),
            cold.files as f64 / cold.total.as_secs_f64().max(0.001),
            cold.discover_s,
            cold.extract_s,
            cold.parse_s,
            cold.files,
            cold.errors,
            warm.total.as_secs_f64(),
            cold.files as f64 / warm.total.as_secs_f64().max(0.001),
            cold.total.as_secs_f64() / warm.total.as_secs_f64().max(0.001),
            cs.metadata_hits,
            cs.metadata_misses,
            cs.extraction_hits,
            cs.extraction_misses,
            lats.len(),
            rss_kb as f64 / 1024.0,
            pss_kb as f64 / 1024.0,
            db_bytes as f64 / (1024.0 * 1024.0),
            wal_bytes as f64 / (1024.0 * 1024.0),
        );

        // 3. Partial modification (1%, 5%, 10%) on 10,000 dataset
        if size == 10_000 {
            for pct in [1usize, 5, 10] {
                let target_mod = (size * pct) / 100;
                let mut modified = 0usize;
                let mut stack = vec![canon.clone()];
                while let Some(d) = stack.pop() {
                    if modified >= target_mod {
                        break;
                    }
                    if let Ok(rd) = fs::read_dir(&d) {
                        for e in rd.flatten() {
                            let p = e.path();
                            if p.is_dir() {
                                stack.push(p);
                            } else if modified < target_mod
                                && let Ok(meta) = fs::symlink_metadata(&p)
                                && meta.permissions().mode() & 0o200 != 0
                            {
                                let _ = fs::write(
                                    &p,
                                    format!("Modified at pct={pct} idx={modified}\n"),
                                );
                                modified += 1;
                            }
                        }
                    }
                }
                let mres = run_full_index(&storage, root_id, &canon, false, &db_path);
                println!(
                    "  PARTIAL_MOD {pct}% ({modified} files): dur={:.2}s (disc={:.2}s ext={:.2}s parse={:.2}s vs cold {:.2}s)",
                    mres.total.as_secs_f64(),
                    mres.discover_s,
                    mres.extract_s,
                    mres.parse_s,
                    cold.total.as_secs_f64()
                );
            }

            // 4. Watcher burst stress (500 creates + 500 modifies + 500 deletes)
            let burst_dir = canon.join("watcher_burst");
            fs::create_dir_all(&burst_dir).unwrap();
            let ctx = SyncContext {
                storage: Arc::clone(&storage),
                exclusions: ExclusionConfig::default(),
                extraction_config: ExtractionConfig::default(),
                chunk_config: ChunkConfig::default(),
                embed_batch: None,
            };
            let mut pool = WatcherPool::default();
            pool.start_root(ctx, root_id, canon.clone(), Duration::from_millis(80));
            std::thread::sleep(Duration::from_millis(100));
            let tb = Instant::now();
            for j in 0..500 {
                let fp = burst_dir.join(format!("burst_{j}.txt"));
                let _ = fs::write(&fp, format!("burst content {j}"));
            }
            for j in 0..500 {
                let fp = burst_dir.join(format!("burst_{j}.txt"));
                let _ = fs::write(&fp, format!("burst modified {j}"));
            }
            for j in 0..500 {
                let fp = burst_dir.join(format!("burst_{j}.txt"));
                let _ = fs::remove_file(&fp);
            }
            std::thread::sleep(Duration::from_millis(600));
            pool.stop_all();
            let clean = storage
                .lock()
                .unwrap()
                .verify_consistency()
                .unwrap()
                .is_clean();
            println!(
                "  WATCHER_BURST 1500 ops in {:.2}s: db_consistent={clean}",
                tb.elapsed().as_secs_f64()
            );
        }

        drop(storage);
        cleanup_dataset(&ds);
        let _ = fs::remove_file(&db_path);
        let _ = fs::remove_file(format!("{}-wal", db_path.display()));
        let _ = fs::remove_file(format!("{}-shm", db_path.display()));
    }

    let _ = fs::remove_dir_all(&base);
}
