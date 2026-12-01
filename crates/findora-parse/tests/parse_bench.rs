use findora_common::{EntryType, RootStatus, SearchFilters, SearchMode};
use findora_parse::{PARSER_VERSION, parse_file_structure};
use findora_storage::{DiscoveredEntry, Storage};
use std::time::Instant;

#[test]
fn parse_and_incremental_reparse_benchmark_1k_and_5k() {
    for count in [1_000usize, 5_000usize] {
        let base = std::env::temp_dir().join(format!("findora_p5_bench_{count}"));
        let _ = std::fs::remove_dir_all(&base);
        let src_dir = base.join("src");
        std::fs::create_dir_all(&src_dir).expect("mkdir");
        let db_path = base.join("bench.db");

        let mut db = Storage::open(&db_path).expect("open db");
        let root = db
            .add_root(
                &src_dir.to_string_lossy(),
                src_dir.to_string_lossy().as_bytes(),
                "bench",
            )
            .expect("add root");
        let h = db.begin_scan(root.id).expect("begin");

        let mut batch = Vec::with_capacity(500);
        for i in 0..count {
            let (name, ext, body) = match i % 4 {
                0 => (
                    format!("mod_{i}.rs"),
                    "rs",
                    format!("use std::io;\npub fn compute_{i}(x: i32) -> i32 {{ x + 1 }}\n"),
                ),
                1 => (
                    format!("svc_{i}.py"),
                    "py",
                    format!("import os\nclass Service{i}:\n    def run(self): pass\n"),
                ),
                2 => (
                    format!("Auth{i}.java"),
                    "java",
                    format!("public class Auth{i} {{ public void verify() {{}} }}\n"),
                ),
                _ => (
                    format!("doc_{i}.md"),
                    "md",
                    format!("# Section {i}\n\nDetails about protocol {i}.\n"),
                ),
            };
            let p = src_dir.join(&name);
            std::fs::write(&p, body).expect("write");
            batch.push(DiscoveredEntry {
                relative_path: name.clone(),
                path_bytes: p.to_string_lossy().as_bytes().to_vec(),
                parent_rel_path: String::new(),
                name,
                extension: Some(ext.to_string()),
                entry_type: EntryType::File,
                size_bytes: 64,
                modified_ts: Some(1_700_000_000),
                created_ts: None,
                inode: Some(i as i64),
                device_id: Some(1),
            });
            if batch.len() >= 500 {
                db.upsert_entries_batch(root.id, h.scan_gen, &batch)
                    .expect("upsert");
                batch.clear();
            }
        }
        if !batch.is_empty() {
            db.upsert_entries_batch(root.id, h.scan_gen, &batch)
                .expect("upsert final");
        }
        db.finish_scan(root.id, h, RootStatus::Completed, count as i64, 1, 0, None)
            .expect("finish");

        // Cold parse + DB insert
        let t_cold = Instant::now();
        let cands = db
            .entries_needing_parsing(Some(root.id), PARSER_VERSION, count + 10)
            .expect("cands");
        assert_eq!(cands.len(), count);

        for c in &cands {
            let p = Storage::path_from_bytes(&c.path_bytes);
            let out = parse_file_structure(&p, c.extension.as_deref());
            db.replace_entry_structure(
                c.entry_id,
                c.root_id,
                PARSER_VERSION,
                &c.source_hash,
                out.status,
                out.error.as_deref(),
                &out.symbols,
                &out.relationships,
                &out.sections,
            )
            .expect("store");
        }
        let cold_ms = t_cold.elapsed().as_secs_f64() * 1000.0;

        // Incremental reparse on unchanged files (should skip all)
        let t_inc = Instant::now();
        let inc_cands = db
            .entries_needing_parsing(Some(root.id), PARSER_VERSION, count + 10)
            .expect("inc");
        let inc_ms = t_inc.elapsed().as_secs_f64() * 1000.0;
        assert!(inc_cands.is_empty());

        let (sym_cnt, rel_cnt, sec_cnt) = db.count_structured_for_root(root.id).expect("counts");
        let t_q = Instant::now();
        let hits = db
            .search_structured(&["compute_42".to_string()], &SearchFilters::default(), 10)
            .expect("struct search");
        let q_ms = t_q.elapsed().as_secs_f64() * 1000.0;
        assert!(!hits.is_empty());
        let _ = SearchMode::Hybrid;

        let db_bytes = std::fs::metadata(&db_path).expect("stat").len();
        eprintln!(
            "[p5_bench n={count}] cold_parse+db={cold_ms:.1}ms ({:.0} files/s) | inc_check={inc_ms:.2}ms | struct_q={q_ms:.2}ms | syms={sym_cnt} rels={rel_cnt} secs={sec_cnt} | db={:.2}MiB",
            count as f64 / (cold_ms / 1000.0),
            db_bytes as f64 / (1024.0 * 1024.0)
        );

        let _ = std::fs::remove_dir_all(&base);
    }
}
