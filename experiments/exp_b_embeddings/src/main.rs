use std::path::Path;
use std::time::Instant;
use fastembed::{InitOptionsUserDefined, Pooling, TextEmbedding, TokenizerFiles, UserDefinedEmbeddingModel};
use sha2::{Digest, Sha256};

fn sha256_bytes(data: &[u8]) -> String {
    let mut hasher = Sha256::new();
    hasher.update(data);
    hex::encode(hasher.finalize())
}

fn cosine_sim(a: &[f32], b: &[f32]) -> f32 {
    let dot: f32 = a.iter().zip(b.iter()).map(|(x, y)| x * y).sum();
    let na: f32 = a.iter().map(|x| x * x).sum::<f32>().sqrt();
    let nb: f32 = b.iter().map(|x| x * x).sum::<f32>().sqrt();
    if na == 0.0 || nb == 0.0 {
        0.0
    } else {
        dot / (na * nb)
    }
}

fn read_vm_hwm_kib() -> Option<u64> {
    let status = std::fs::read_to_string("/proc/self/status").ok()?;
    for line in status.lines() {
        if let Some(rest) = line.strip_prefix("VmHWM:") {
            let num = rest.split_whitespace().next()?.parse::<u64>().ok()?;
            return Some(num);
        }
    }
    None
}

fn load_local_model(dir: &Path, expected_onnx_sha256: Option<&str>) -> Result<TextEmbedding, Box<dyn std::error::Error>> {
    let onnx_path = dir.join("model.onnx");
    if !onnx_path.exists() {
        return Err(format!("missing local model file: {}", onnx_path.display()).into());
    }
    let onnx_file = std::fs::read(&onnx_path)?;
    let actual_hash = sha256_bytes(&onnx_file);
    println!("model.onnx size={} bytes, sha256={actual_hash}", onnx_file.len());
    if let Some(expected) = expected_onnx_sha256 {
        if actual_hash != expected {
            return Err(format!("checksum mismatch: expected {expected}, got {actual_hash}").into());
        }
        println!("Checksum verified.");
    }

    let tokenizer_files = TokenizerFiles {
        tokenizer_file: std::fs::read(dir.join("tokenizer.json"))?,
        config_file: std::fs::read(dir.join("config.json"))?,
        special_tokens_map_file: std::fs::read(dir.join("special_tokens_map.json"))?,
        tokenizer_config_file: std::fs::read(dir.join("tokenizer_config.json"))?,
    };

    let user_model = UserDefinedEmbeddingModel::new(onnx_file, tokenizer_files)
        .with_pooling(Pooling::Cls);
    let model = TextEmbedding::try_new_from_user_defined(user_model, InitOptionsUserDefined::default())?;
    Ok(model)
}

fn main() -> Result<(), Box<dyn std::error::Error>> {
    // 1. Verify missing model fails cleanly without network download
    let missing = Path::new("/tmp/nonexistent_findora_model_dir");
    match load_local_model(missing, None) {
        Ok(_) => return Err("expected missing model error".into()),
        Err(e) => println!("Missing-model check passed: {e}"),
    }

    let model_dir = Path::new("../../models/bge-small-en-v1.5");
    let expected_sha = std::env::var("FINDORA_EXPECTED_SHA256").ok();

    let t_load = Instant::now();
    let mut model = load_local_model(model_dir, expected_sha.as_deref())?;
    println!("Model loaded in {:.2} ms", t_load.elapsed().as_secs_f64() * 1000.0);

    let docs = vec![
        (
            "freelance_project.md",
            "Client Web Portal Redesign: Milestone 2 covers Stripe payment integration, weekly timesheet tracking, contractor retainer agreement, and final deliverable handoff.",
        ),
        (
            "ml_experiment.md",
            "Experiment 14: Fine-tuning a transformer classifier with AdamW optimizer, cosine learning rate schedule, dropout 0.2, and tracking epoch F1 score on held-out split.",
        ),
        (
            "networks_syllabus.md",
            "CS304 Syllabus: Socket programming, HTTP/3, congestion control, BGP autonomous systems, subnetting, DNS resolution, and TLS handshake internals.",
        ),
        (
            "supabase_app.md",
            "NotesApp Architecture: PostgreSQL tables with row-level security policies, magic-link user sign-in, edge functions, and realtime channel subscriptions.",
        ),
    ];

    let doc_texts: Vec<&str> = docs.iter().map(|(_, t)| *t).collect();
    let t_batch = Instant::now();
    let doc_embeddings = model.embed(doc_texts, None)?;
    let batch_ms = t_batch.elapsed().as_secs_f64() * 1000.0;
    println!(
        "Batch embedded {} docs (dims={}) in {:.2} ms ({:.2} ms/doc)",
        doc_embeddings.len(),
        doc_embeddings[0].len(),
        batch_ms,
        batch_ms / docs.len() as f64
    );

    let queries = [
        "invoice payment and contractor agreement",
        "neural network training optimizer and accuracy metrics",
        "OSI layers IP routing and packet switching course",
        "database auth policies and Postgres backend",
    ];

    for q in queries {
        let t_q = Instant::now();
        let q_emb = model.embed(vec![q], None)?;
        let q_ms = t_q.elapsed().as_secs_f64() * 1000.0;

        let mut scored: Vec<(&str, f32)> = docs
            .iter()
            .zip(doc_embeddings.iter())
            .map(|((name, _), d_emb)| (*name, cosine_sim(&q_emb[0], d_emb)))
            .collect();
        scored.sort_by(|a, b| b.1.partial_cmp(&a.1).unwrap_or(std::cmp::Ordering::Equal));

        println!("\nQuery ({q_ms:.2} ms): \"{q}\"");
        for (rank, (name, score)) in scored.iter().enumerate() {
            println!("  #{}: {name} (cosine={score:.4})", rank + 1);
        }
    }

    if let Some(hwm) = read_vm_hwm_kib() {
        println!("\nPeak RSS (VmHWM): {:.2} MiB ({hwm} KiB)", hwm as f64 / 1024.0);
    }

    Ok(())
}
