use findora_common::{EntryType, RootStatus, SearchFilters};
use findora_storage::{
    ChunkVectorInput, DiscoveredEntry, ExtractionBatchItem, ExtractionStatus, Storage,
};
use std::path::PathBuf;

fn temp_db(name: &str) -> (PathBuf, PathBuf) {
    let dir = std::env::temp_dir().join(name);
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).expect("mkdir");
    let db = dir.join("cache_correctness.db");
    (dir, db)
}

fn make_file(rel: &str, name: &str, size: i64, mtime: i64) -> DiscoveredEntry {
    DiscoveredEntry {
        relative_path: rel.to_string(),
        path_bytes: format!("/tmp/cc/{rel}").into_bytes(),
        parent_rel_path: String::new(),
        name: name.to_string(),
        extension: Some("txt".to_string()),
        entry_type: EntryType::File,
        size_bytes: size,
        modified_ts: Some(mtime),
        created_ts: Some(mtime),
        inode: Some(42),
        device_id: Some(1),
    }
}

#[test]
fn cache_correctness_modify_rename_delete_root_readd_model_chunk_version_restart() {
    let (dir, db_path) = temp_db("findora_cache_correctness_8");
    let root_id: i64;
    let entry_id: i64;

    {
        let mut db = Storage::open(&db_path).expect("open db");
        let root = db.add_root("/tmp/cc", b"/tmp/cc", "cc").expect("add root");
        root_id = root.id;

        // 1. Initial index
        let h1 = db.begin_scan(root_id).expect("s1");
        let e1 = make_file("alpha.txt", "alpha.txt", 20, 1000);
        db.upsert_entries_batch(root_id, h1.scan_gen, &[e1])
            .expect("u1");
        db.finish_scan(root_id, h1, RootStatus::Completed, 1, 0, 0, None)
            .expect("f1");

        let cands = db
            .entries_needing_extraction_after(root_id, 1, 0, 10)
            .expect("cands");
        assert_eq!(cands.len(), 1);
        entry_id = cands[0].entry_id;

        db.store_extraction_results_batch(&[ExtractionBatchItem {
            entry_id,
            root_id,
            status: ExtractionStatus::Ok,
            extracted_text: Some("unique_alpha_token".to_string()),
            source_size: 20,
            source_modified_ts: Some(1000),
            error_message: None,
            extractor_version: 1,
            content_sha256: Some("sha_v1".to_string()),
            extension: "txt".to_string(),
            cache_hit: false,
        }])
        .expect("store ext");

        // Store chunk vector under modelA + chunk_chars=800
        let vec_a = vec![0.5f32; 384];
        db.store_embedding_cache_batch(
            &[("th_alpha", vec_a.as_slice())],
            "modelA|shaA|384|800:160:40",
            384,
        )
        .expect("store emb cache");
        db.replace_entry_chunks_and_vectors(
            entry_id,
            root_id,
            "ch1",
            "modelA",
            384,
            &[ChunkVectorInput {
                chunk_index: 0,
                start_char: 0,
                end_char: 18,
                text_hash: "th_alpha".to_string(),
                content_text: "unique_alpha_token".to_string(),
                embedding: vec_a.clone(),
            }],
        )
        .expect("vec ins");

        // 2. File modification invalidates old FTS5 & triggers re-extraction
        let h2 = db.begin_scan(root_id).expect("s2");
        let e2 = make_file("alpha.txt", "alpha.txt", 25, 2000);
        db.upsert_entries_batch(root_id, h2.scan_gen, &[e2])
            .expect("u2");
        db.finish_scan(root_id, h2, RootStatus::Completed, 1, 0, 0, None)
            .expect("f2");
        let cands2 = db
            .entries_needing_extraction_after(root_id, 1, 0, 10)
            .expect("cands2");
        assert_eq!(cands2.len(), 1);
        db.store_extraction_results_batch(&[ExtractionBatchItem {
            entry_id,
            root_id,
            status: ExtractionStatus::Ok,
            extracted_text: Some("unique_beta_token".to_string()),
            source_size: 25,
            source_modified_ts: Some(2000),
            error_message: None,
            extractor_version: 1,
            content_sha256: Some("sha_v2".to_string()),
            extension: "txt".to_string(),
            cache_hit: false,
        }])
        .expect("store ext 2");
        assert!(
            db.search_fts("unique_alpha_token", &SearchFilters::default(), 5)
                .expect("fts old")
                .is_empty()
        );
        assert_eq!(
            db.search_fts("unique_beta_token", &SearchFilters::default(), 5)
                .expect("fts new")
                .len(),
            1
        );

        // 3. File rename reuses extraction_cache and updates path with zero stale hits
        db.rename_entry_path(
            root_id,
            "alpha.txt",
            "beta.txt",
            b"/tmp/cc/beta.txt",
            "",
            "beta.txt",
            Some("txt"),
        )
        .expect("rename");
        let cached_hit = db
            .lookup_extraction_cache("sha_v2", 1, "txt")
            .expect("cache")
            .expect("hit");
        assert_eq!(
            cached_hit.extracted_text.as_deref(),
            Some("unique_beta_token")
        );
        let fts_ren = db
            .search_fts("unique_beta_token", &SearchFilters::default(), 5)
            .expect("fts ren");
        assert_eq!(fts_ren.len(), 1);
        assert_eq!(fts_ren[0].relative_path, "beta.txt");

        // 4. Extractor version bump (1 -> 2) invalidates v1 entries
        let v2_cands = db
            .entries_needing_extraction_after(root_id, 2, 0, 10)
            .expect("v2 cands");
        assert_eq!(v2_cands.len(), 1);
        assert!(
            db.lookup_extraction_cache("sha_v2", 2, "txt")
                .expect("v2 miss")
                .is_none()
        );

        // 5. Model switch & chunking config isolation
        let reset = db
            .switch_embedding_model("modelB", 768, Some("shaB"))
            .expect("switch model");
        assert!(reset);
        assert!(
            db.lookup_embedding_cache_batch(&["th_alpha"], "modelB|shaB|768|800:160:40", 768)
                .expect("mB")
                .is_empty()
        );
        assert!(
            db.lookup_embedding_cache_batch(&["th_alpha"], "modelA|shaA|384|400:80:40", 384)
                .expect("chunk diff")
                .is_empty()
        );

        // 6. File deletion leaves zero stale results
        db.delete_entry_by_rel_path(root_id, "beta.txt")
            .expect("delete");
        assert!(
            db.search_fts("unique_beta_token", &SearchFilters::default(), 5)
                .expect("fts gone")
                .is_empty()
        );

        // 7. Root removal & re-addition
        db.remove_root(root_id).expect("remove root");
        let r2 = db
            .add_root("/tmp/cc", b"/tmp/cc", "cc")
            .expect("readd root");
        assert_ne!(r2.id, root_id);
        assert!(db.verify_consistency().expect("clean").is_clean());
    }

    // 8. Restart & persistent cache recovery
    {
        let reopened = Storage::open(&db_path).expect("reopen");
        let persisted_ext = reopened
            .lookup_extraction_cache("sha_v2", 1, "txt")
            .expect("persisted ext");
        assert!(persisted_ext.is_some());
        let persisted_emb = reopened
            .lookup_embedding_cache_batch(&["th_alpha"], "modelA|shaA|384|800:160:40", 384)
            .expect("persisted emb");
        assert_eq!(persisted_emb.len(), 1);
        assert!(
            reopened
                .verify_consistency()
                .expect("clean after restart")
                .is_clean()
        );
    }

    let _ = std::fs::remove_dir_all(&dir);
}
