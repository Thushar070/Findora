use findora_common::{
    ChunkConfig, DEFAULT_MODEL_DIMS, DEFAULT_MODEL_ID, DEFAULT_MODEL_ONNX_SHA256, EntryType,
    RootStatus, SearchFilters, SearchMode,
};
use findora_embeddings::LocalEmbeddingEngine;
use findora_embeddings::chunker::{chunk_document, is_code_extension};
use findora_search::execute_hybrid_search;
use findora_storage::{ChunkVectorInput, DiscoveredEntry, ExtractionStatus, Storage};
use std::collections::HashSet;
use std::path::PathBuf;
use std::time::Instant;

fn repo_model_dir() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("..")
        .join("..")
        .join("models")
        .join("bge-small-en-v1.5")
}

fn precision_at_5(retrieved: &[String], relevant: &HashSet<&str>) -> f64 {
    let top5 = &retrieved[..retrieved.len().min(5)];
    if top5.is_empty() {
        return 0.0;
    }
    let hits = top5
        .iter()
        .filter(|n| relevant.contains(n.as_str()))
        .count();
    hits as f64 / 5.0
}

fn recall_at_5(retrieved: &[String], relevant: &HashSet<&str>) -> f64 {
    if relevant.is_empty() {
        return 1.0;
    }
    let top5 = &retrieved[..retrieved.len().min(5)];
    let hits = top5
        .iter()
        .filter(|n| relevant.contains(n.as_str()))
        .count();
    hits as f64 / relevant.len() as f64
}

fn mrr(retrieved: &[String], relevant: &HashSet<&str>) -> f64 {
    for (idx, name) in retrieved.iter().enumerate() {
        if relevant.contains(name.as_str()) {
            return 1.0 / (idx + 1) as f64;
        }
    }
    0.0
}

#[test]
fn search_quality_eval_and_vector_scale_benchmark() {
    let model_dir = repo_model_dir();
    if !model_dir.exists() {
        return;
    }

    let t_load = Instant::now();
    let (mut engine, _) =
        LocalEmbeddingEngine::load_from_dir(&model_dir, Some(DEFAULT_MODEL_ONNX_SHA256))
            .expect("load model");
    let load_ms = t_load.elapsed().as_secs_f64() * 1000.0;

    let mut db = Storage::open_in_memory().expect("open");
    let root = db
        .add_root("/tmp/eval", b"/tmp/eval", "eval")
        .expect("root");
    let h = db.begin_scan(root.id).expect("scan");

    let corpus: Vec<(&str, &str, &str)> = vec![
        (
            "rice_merchant_pos.md",
            "md",
            "Freelance client project for a grain and paddy shop: billing invoices, inventory stock, customer receipts, and delivery tracking.",
        ),
        (
            "supabase_auth.ts",
            "ts",
            "export async function signInWithMagicLink(email: string) { return supabase.auth.signInWithOtp({ email }); }",
        ),
        (
            "cs304_network_course.pdf",
            "pdf",
            "Course outline covering TCP/IP, UDP sockets, HTTP/3, BGP routing protocols, DNS, and TLS handshakes.",
        ),
        (
            "graph_traversal.rs",
            "rs",
            "pub fn breadth_first_search(adj: &[Vec<usize>], start: usize) -> Vec<usize> { /* queue-based level order */ vec![] }",
        ),
        (
            "pg_vector_notes.md",
            "md",
            "Storing embeddings in PostgreSQL with pgvector HNSW indexes and cosine distance operators.",
        ),
        (
            "ml_eval_metrics.py",
            "py",
            "def compute_f1_precision_recall(y_true, y_pred): # model evaluation on validation split\n    pass",
        ),
        (
            "os_cpu_scheduler.txt",
            "txt",
            "Operating systems lecture: preemptive round-robin, shortest job next, multilevel feedback queue, and context switch overhead.",
        ),
    ];

    let entries: Vec<DiscoveredEntry> = corpus
        .iter()
        .enumerate()
        .map(|(i, (name, ext, _))| DiscoveredEntry {
            relative_path: (*name).to_string(),
            path_bytes: format!("/tmp/eval/{name}").into_bytes(),
            parent_rel_path: String::new(),
            name: (*name).to_string(),
            extension: Some((*ext).to_string()),
            entry_type: EntryType::File,
            size_bytes: 512,
            modified_ts: Some(1_700_000_000 + i as i64),
            created_ts: None,
            inode: Some(i as i64),
            device_id: Some(1),
        })
        .collect();
    db.upsert_entries_batch(root.id, h.scan_gen, &entries)
        .expect("upsert");
    db.finish_scan(
        root.id,
        h,
        RootStatus::Completed,
        entries.len() as i64,
        0,
        0,
        None,
    )
    .expect("finish");

    let cands = db.entries_needing_extraction(root.id, 20).expect("cands");
    for c in cands {
        let txt = corpus
            .iter()
            .find(|(n, _, _)| *n == c.name)
            .map(|(_, _, t)| *t)
            .expect("corpus doc");
        db.store_extraction_result(
            c.entry_id,
            root.id,
            ExtractionStatus::Ok,
            Some(txt),
            512,
            Some(1_700_000_000),
            None,
        )
        .expect("store");
    }

    let emb_cands = db
        .entries_needing_embedding(Some(root.id), DEFAULT_MODEL_ID, DEFAULT_MODEL_DIMS, 20)
        .expect("emb cands");
    let cfg = ChunkConfig::default();
    for ec in emb_cands {
        let chunks = chunk_document(
            &ec.extracted_text,
            is_code_extension(ec.extension.as_deref()),
            &cfg,
        );
        let texts: Vec<&str> = chunks.iter().map(|c| c.text.as_str()).collect();
        let vecs = engine.embed_documents(&texts).expect("embed");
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
        db.replace_entry_chunks_and_vectors(
            ec.entry_id,
            ec.root_id,
            &ec.content_hash,
            DEFAULT_MODEL_ID,
            DEFAULT_MODEL_DIMS,
            &inputs,
        )
        .expect("save vec");
    }

    // Ground-truth labeled queries
    let eval_cases: Vec<(&str, Vec<&str>)> = vec![
        ("supabase authentication", vec!["supabase_auth.ts"]),
        (
            "where is my freelance rice shop project",
            vec!["rice_merchant_pos.md"],
        ),
        (
            "computer networks syllabus",
            vec!["cs304_network_course.pdf"],
        ),
        ("where did I implement BFS", vec!["graph_traversal.rs"]),
        (
            "PostgreSQL and vector databases",
            vec!["pg_vector_notes.md"],
        ),
        (
            "machine learning model evaluation",
            vec!["ml_eval_metrics.py"],
        ),
        ("operating systems scheduling", vec!["os_cpu_scheduler.txt"]),
    ];

    for mode in [
        SearchMode::KeywordOnly,
        SearchMode::SemanticOnly,
        SearchMode::Hybrid,
    ] {
        let mut sum_p5 = 0.0;
        let mut sum_r5 = 0.0;
        let mut sum_mrr = 0.0;
        let mut total_ms = 0.0;

        for (q, rel_list) in &eval_cases {
            let rel: HashSet<&str> = rel_list.iter().copied().collect();
            let t0 = Instant::now();
            let qvec = if mode == SearchMode::KeywordOnly {
                None
            } else {
                Some(engine.embed_query(q).expect("embed query"))
            };
            let resp = execute_hybrid_search(
                &db,
                q,
                qvec.as_deref(),
                DEFAULT_MODEL_ID,
                &SearchFilters::default(),
                mode,
                5,
            )
            .expect("search");
            total_ms += t0.elapsed().as_secs_f64() * 1000.0;

            let names: Vec<String> = resp.results.into_iter().map(|r| r.name).collect();
            sum_p5 += precision_at_5(&names, &rel);
            sum_r5 += recall_at_5(&names, &rel);
            sum_mrr += mrr(&names, &rel);
        }

        let n = eval_cases.len() as f64;
        eprintln!(
            "[eval mode={mode:?}] model_load={load_ms:.1}ms | P@5={:.3} | R@5={:.3} | MRR={:.3} | avg_query={:.2}ms",
            sum_p5 / n,
            sum_r5 / n,
            sum_mrr / n,
            total_ms / n
        );

        if mode == SearchMode::Hybrid {
            assert!((sum_mrr / n) >= 0.85, "Hybrid MRR should be >= 0.85");
            assert!((sum_r5 / n) >= 0.99, "Hybrid Recall@5 should be 1.0");
        }
    }
}
