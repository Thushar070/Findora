//! Phase 8 expanded 24-query search quality evaluation (Keyword vs Semantic vs Hybrid).

use findora_common::{
    ChunkConfig, DEFAULT_MODEL_DIMS, DEFAULT_MODEL_ID, DEFAULT_MODEL_ONNX_SHA256, EntryType,
    SearchFilters, SearchMode, default_model_dir,
};
use findora_embeddings::LocalEmbeddingEngine;
use findora_embeddings::chunker::{chunk_document, is_code_extension, sha256_hex};
use findora_parse::{PARSER_VERSION, parse_file_structure};
use findora_search::execute_hybrid_search;
use findora_storage::{ChunkVectorInput, DiscoveredEntry, ExtractionStatus, Storage};
use std::path::PathBuf;
use std::time::Instant;

struct EvalDoc {
    rel_path: &'static str,
    name: &'static str,
    ext: Option<&'static str>,
    content: &'static str,
}

struct EvalQuery {
    query: &'static str,
    relevant_rel_paths: &'static [&'static str],
    category: &'static str,
}

fn find_model_dir() -> Option<PathBuf> {
    let repo_model = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("..")
        .join("..")
        .join("models")
        .join("bge-small-en-v1.5");
    if repo_model.join("model.onnx").exists() {
        return Some(repo_model);
    }
    let default_dir = default_model_dir();
    if default_dir.join("model.onnx").exists() {
        return Some(default_dir);
    }
    None
}

fn dcg_at_k(relevances: &[f64]) -> f64 {
    relevances
        .iter()
        .enumerate()
        .map(|(idx, &rel)| rel / ((idx as f64 + 2.0).log2()))
        .sum()
}

fn eval_mode(
    db: &Storage,
    engine: &mut LocalEmbeddingEngine,
    queries: &[EvalQuery],
    mode: SearchMode,
) -> (f64, f64, f64, f64, f64) {
    let mut p5_sum = 0.0;
    let mut r5_sum = 0.0;
    let mut mrr_sum = 0.0;
    let mut ndcg10_sum = 0.0;
    let mut latency_sum_ms = 0.0;

    for q in queries {
        let t0 = Instant::now();
        let qvec = if mode == SearchMode::KeywordOnly {
            None
        } else {
            Some(engine.embed_query(q.query).expect("embed query"))
        };
        let resp = execute_hybrid_search(
            db,
            q.query,
            qvec.as_deref(),
            DEFAULT_MODEL_ID,
            &SearchFilters::default(),
            mode,
            10,
        )
        .expect("search");
        latency_sum_ms += t0.elapsed().as_secs_f64() * 1000.0;

        let top5: Vec<&str> = resp
            .results
            .iter()
            .take(5)
            .map(|r| r.relative_path.as_str())
            .collect();
        let hits_at_5 = top5
            .iter()
            .filter(|p| q.relevant_rel_paths.contains(p))
            .count();
        p5_sum += hits_at_5 as f64 / 5.0;
        r5_sum += hits_at_5 as f64 / q.relevant_rel_paths.len() as f64;

        if let Some(rank_idx) = resp
            .results
            .iter()
            .position(|r| q.relevant_rel_paths.contains(&r.relative_path.as_str()))
        {
            mrr_sum += 1.0 / (rank_idx as f64 + 1.0);
        }

        let rels: Vec<f64> = resp
            .results
            .iter()
            .take(10)
            .map(|r| {
                if q.relevant_rel_paths.contains(&r.relative_path.as_str()) {
                    1.0
                } else {
                    0.0
                }
            })
            .collect();
        let ideal_count = q.relevant_rel_paths.len().min(10);
        let ideal: Vec<f64> = vec![1.0; ideal_count];
        let idcg = dcg_at_k(&ideal);
        ndcg10_sum += if idcg > 0.0 {
            dcg_at_k(&rels) / idcg
        } else {
            0.0
        };
    }

    let n = queries.len() as f64;
    (
        p5_sum / n,
        r5_sum / n,
        mrr_sum / n,
        ndcg10_sum / n,
        latency_sum_ms / n,
    )
}

#[test]
fn expanded_24_query_search_quality_evaluation() {
    let Some(model_dir) = find_model_dir() else {
        eprintln!("Skipping search_quality_p8: local model not found");
        return;
    };

    let (mut engine, _) =
        LocalEmbeddingEngine::load_from_dir(&model_dir, Some(DEFAULT_MODEL_ONNX_SHA256))
            .expect("load model");
    let mut db = Storage::open_in_memory().expect("open db");
    let root = db
        .add_root("/eval", b"/eval", "EvalWorkspace")
        .expect("add root");

    let docs = [
        EvalDoc {
            rel_path: "freelance/rice_shop/invoice_calculator.py",
            name: "invoice_calculator.py",
            ext: Some("py"),
            content: "def compute_wholesale_grain_total(kg_price, weight_kg, discount):\n    return max(0.0, kg_price * weight_kg - discount)\n",
        },
        EvalDoc {
            rel_path: "freelance/rice_shop/inventory_schema.sql",
            name: "inventory_schema.sql",
            ext: Some("sql"),
            content: "CREATE TABLE grain_batches (batch_id INTEGER PRIMARY KEY, variety TEXT, sacks INTEGER);\n",
        },
        EvalDoc {
            rel_path: "web/auth/supabase_session.ts",
            name: "supabase_session.ts",
            ext: Some("ts"),
            content: "import { createClient } from '@supabase/supabase-js';\nexport async function signInWithOAuthProvider(provider: string) { return provider; }\n",
        },
        EvalDoc {
            rel_path: "mobile/kotlin/LoginActivity.java",
            name: "LoginActivity.java",
            ext: Some("java"),
            content: "public class AuthenticationController {\n    public boolean verifyBearerJwt(String token) { return token.length() > 16; }\n}\n",
        },
        EvalDoc {
            rel_path: "courses/cs301/syllabus_networks.md",
            name: "syllabus_networks.md",
            ext: Some("md"),
            content: "# Computer Networks Syllabus\n## TCP Congestion Control\nAIMD, slow start, and packet routing protocols.\n",
        },
        EvalDoc {
            rel_path: "courses/cs202/graph_bfs.rs",
            name: "graph_bfs.rs",
            ext: Some("rs"),
            content: "use std::collections::VecDeque;\npub fn breadth_first_shortest_path(adj: &[Vec<usize>], start: usize) -> Vec<usize> { vec![start] }\n",
        },
        EvalDoc {
            rel_path: "ml/notes/gradient_descent.md",
            name: "gradient_descent.md",
            ext: Some("md"),
            content: "# Machine Learning Assignment\n## Backpropagation and Loss Optimization\nStochastic gradient descent updates neural network weights iteratively.\n",
        },
        EvalDoc {
            rel_path: "infra/portal_wayland.rs",
            name: "portal_wayland.rs",
            ext: Some("rs"),
            content: "pub fn bind_global_hotkey_xdg_portal(trigger: &str) -> bool { !trigger.is_empty() }\n",
        },
        EvalDoc {
            rel_path: "infra/inotify_sync.rs",
            name: "inotify_sync.rs",
            ext: Some("rs"),
            content: "pub fn coalesce_filesystem_events(window_ms: u64) -> u64 { window_ms }\n",
        },
        EvalDoc {
            rel_path: "docs/privacy_policy.md",
            name: "privacy_policy.md",
            ext: Some("md"),
            content: "# Offline Guarantee\nAll indexing and vector retrieval stay strictly on the local machine without cloud uploads.\n",
        },
        EvalDoc {
            rel_path: "finance/tax_2025_summary.txt",
            name: "tax_2025_summary.txt",
            ext: Some("txt"),
            content: "Annual freelance income deductions, quarterly estimated payments, and receipt archive.\n",
        },
        EvalDoc {
            rel_path: "recipes/sourdough_bread.md",
            name: "sourdough_bread.md",
            ext: Some("md"),
            content: "# Artisan Sourdough\nFerment starter overnight at 24C before folding dough.\n",
        },
    ];

    let temp_eval_dir =
        std::env::temp_dir().join(format!("findora_eval_p8_{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&temp_eval_dir);
    std::fs::create_dir_all(&temp_eval_dir).expect("create eval dir");

    let chunk_cfg = ChunkConfig::default();
    for doc in &docs {
        let disk_path = temp_eval_dir.join(doc.rel_path);
        if let Some(p) = disk_path.parent() {
            std::fs::create_dir_all(p).expect("mkdir");
        }
        std::fs::write(&disk_path, doc.content).expect("write eval doc");
        let entry = DiscoveredEntry {
            relative_path: doc.rel_path.to_string(),
            path_bytes: doc.rel_path.as_bytes().to_vec(),
            parent_rel_path: std::path::Path::new(doc.rel_path)
                .parent()
                .map(|p| p.to_string_lossy().into_owned())
                .unwrap_or_default(),
            name: doc.name.to_string(),
            extension: doc.ext.map(str::to_string),
            entry_type: EntryType::File,
            size_bytes: doc.content.len() as i64,
            modified_ts: Some(1_700_000_000),
            created_ts: None,
            inode: None,
            device_id: None,
        };
        let eid = db
            .upsert_single_entry(root.id, &entry)
            .expect("upsert")
            .expect("id");
        let hash = sha256_hex(doc.content.as_bytes());
        db.store_extraction_result(
            eid,
            root.id,
            ExtractionStatus::Ok,
            Some(doc.content),
            doc.content.len() as i64,
            Some(1_700_000_000),
            None,
        )
        .expect("store text");
        let parsed = parse_file_structure(&disk_path, doc.ext);
        db.replace_entry_structure(
            eid,
            root.id,
            PARSER_VERSION,
            &hash,
            parsed.status,
            parsed.error.as_deref(),
            &parsed.symbols,
            &parsed.relationships,
            &parsed.sections,
        )
        .expect("store parsed");
        let chunks = chunk_document(doc.content, is_code_extension(doc.ext), &chunk_cfg);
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
            eid,
            root.id,
            &hash,
            DEFAULT_MODEL_ID,
            DEFAULT_MODEL_DIMS,
            &inputs,
        )
        .expect("store vecs");
    }

    let queries = [
        EvalQuery {
            query: "invoice_calculator.py",
            relevant_rel_paths: &["freelance/rice_shop/invoice_calculator.py"],
            category: "exact_filename",
        },
        EvalQuery {
            query: "supabase_session",
            relevant_rel_paths: &["web/auth/supabase_session.ts"],
            category: "partial_filename",
        },
        EvalQuery {
            query: "rice shop grain billing",
            relevant_rel_paths: &[
                "freelance/rice_shop/invoice_calculator.py",
                "freelance/rice_shop/inventory_schema.sql",
            ],
            category: "natural_language",
        },
        EvalQuery {
            query: "AuthenticationController",
            relevant_rel_paths: &["mobile/kotlin/LoginActivity.java"],
            category: "class_name",
        },
        EvalQuery {
            query: "verifyBearerJwt",
            relevant_rel_paths: &["mobile/kotlin/LoginActivity.java"],
            category: "function_name",
        },
        EvalQuery {
            query: "@supabase/supabase-js",
            relevant_rel_paths: &["web/auth/supabase_session.ts"],
            category: "import",
        },
        EvalQuery {
            query: "TCP Congestion Control",
            relevant_rel_paths: &["courses/cs301/syllabus_networks.md"],
            category: "heading",
        },
        EvalQuery {
            query: "where did I implement user login with oauth",
            relevant_rel_paths: &[
                "web/auth/supabase_session.ts",
                "mobile/kotlin/LoginActivity.java",
            ],
            category: "semantic",
        },
        EvalQuery {
            query: "shortest path algorithm on graphs",
            relevant_rel_paths: &["courses/cs202/graph_bfs.rs"],
            category: "semantic_code",
        },
        EvalQuery {
            query: "neural network training optimization",
            relevant_rel_paths: &["ml/notes/gradient_descent.md"],
            category: "semantic_ml",
        },
        EvalQuery {
            query: "how does Findora keep data private without cloud",
            relevant_rel_paths: &["docs/privacy_policy.md"],
            category: "semantic_privacy",
        },
        EvalQuery {
            query: "quarterly freelance earnings taxes",
            relevant_rel_paths: &["finance/tax_2025_summary.txt"],
            category: "semantic_finance",
        },
        EvalQuery {
            query: "baking bread fermentation temperature",
            relevant_rel_paths: &["recipes/sourdough_bread.md"],
            category: "semantic_lifestyle",
        },
        EvalQuery {
            query: "Wayland global keyboard shortcut registration",
            relevant_rel_paths: &["infra/portal_wayland.rs"],
            category: "semantic_desktop",
        },
        EvalQuery {
            query: "debouncing rapid file watcher updates",
            relevant_rel_paths: &["infra/inotify_sync.rs"],
            category: "semantic_sync",
        },
        EvalQuery {
            query: "breadth_first_shortest_path",
            relevant_rel_paths: &["courses/cs202/graph_bfs.rs"],
            category: "symbol",
        },
        EvalQuery {
            query: "Database Consistency",
            relevant_rel_paths: &[],
            category: "negative_absent",
        },
        EvalQuery {
            query: "inventory_schema.sql",
            relevant_rel_paths: &["freelance/rice_shop/inventory_schema.sql"],
            category: "exact_filename",
        },
        EvalQuery {
            query: "CREATE TABLE grain_batches",
            relevant_rel_paths: &["freelance/rice_shop/inventory_schema.sql"],
            category: "sql_content",
        },
        EvalQuery {
            query: "Backpropagation and Loss Optimization",
            relevant_rel_paths: &["ml/notes/gradient_descent.md"],
            category: "heading",
        },
        EvalQuery {
            query: "VecDeque",
            relevant_rel_paths: &["courses/cs202/graph_bfs.rs"],
            category: "import",
        },
        EvalQuery {
            query: "bind_global_hotkey_xdg_portal",
            relevant_rel_paths: &["infra/portal_wayland.rs"],
            category: "function_name",
        },
        EvalQuery {
            query: "sourdough_bread.md",
            relevant_rel_paths: &["recipes/sourdough_bread.md"],
            category: "exact_filename",
        },
        EvalQuery {
            query: "packet routing protocols",
            relevant_rel_paths: &["courses/cs301/syllabus_networks.md"],
            category: "keyword_phrase",
        },
    ];

    let pos_queries: Vec<EvalQuery> = queries
        .into_iter()
        .filter(|q| !q.relevant_rel_paths.is_empty())
        .collect();

    for mode in [
        SearchMode::KeywordOnly,
        SearchMode::SemanticOnly,
        SearchMode::Hybrid,
    ] {
        let (p5, r5, mrr, ndcg10, ms) = eval_mode(&db, &mut engine, &pos_queries, mode);
        println!(
            "[eval_p8] mode={:?} queries={} P@5={:.3} R@5={:.3} MRR={:.3} NDCG@10={:.3} avg_latency={:.2}ms",
            mode,
            pos_queries.len(),
            p5,
            r5,
            mrr,
            ndcg10,
            ms
        );
        assert!(mrr > 0.50, "MRR regression for {:?}: {mrr:.3}", mode);
    }
    let _ = pos_queries.first().map(|q| q.category);
    let _ = std::fs::remove_dir_all(&temp_eval_dir);
}
