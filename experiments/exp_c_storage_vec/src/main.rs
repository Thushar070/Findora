use std::time::Instant;
use rusqlite::{Connection, ffi::sqlite3_auto_extension};
use sqlite_vec::sqlite3_vec_init;
use zerocopy::IntoBytes;

fn make_vec(seed: usize, dims: usize) -> Vec<f32> {
    let mut v = Vec::with_capacity(dims);
    let mut norm = 0.0f32;
    for i in 0..dims {
        let val = (((seed * 31 + i * 17) % 1000) as f32 / 500.0) - 1.0;
        norm += val * val;
        v.push(val);
    }
    let inv = 1.0 / norm.sqrt().max(1e-6);
    for x in &mut v {
        *x *= inv;
    }
    v
}

fn main() -> Result<(), Box<dyn std::error::Error>> {
    unsafe {
        sqlite3_auto_extension(Some(std::mem::transmute(sqlite3_vec_init as *const ())));
    }

    let tmp_dir = std::env::temp_dir().join("findora_exp_c");
    std::fs::create_dir_all(&tmp_dir)?;
    let db_path = tmp_dir.join("test_vec.db");
    if db_path.exists() {
        std::fs::remove_file(&db_path)?;
    }

    let dims = 384usize;
    let num_docs = 1000usize;

    {
        let conn = Connection::open(&db_path)?;
        conn.execute_batch(
            "PRAGMA foreign_keys = ON;
             PRAGMA journal_mode = WAL;
             CREATE TABLE files (
                 id INTEGER PRIMARY KEY,
                 path TEXT NOT NULL UNIQUE,
                 title TEXT NOT NULL,
                 body TEXT NOT NULL
             );
             CREATE VIRTUAL TABLE files_fts USING fts5(
                 title, body, content='files', content_rowid='id'
             );
             CREATE VIRTUAL TABLE vec_chunks USING vec0(
                 embedding float[384]
             );",
        )?;

        let t_insert = Instant::now();
        let tx = conn.unchecked_transaction()?;
        {
            let mut stmt_file =
                tx.prepare("INSERT INTO files (id, path, title, body) VALUES (?1, ?2, ?3, ?4)")?;
            let mut stmt_fts =
                tx.prepare("INSERT INTO files_fts (rowid, title, body) VALUES (?1, ?2, ?3)")?;
            let mut stmt_vec =
                tx.prepare("INSERT INTO vec_chunks (rowid, embedding) VALUES (?1, ?2)")?;

            for i in 1..=num_docs {
                let path = format!("/tmp/root/doc_{i}.txt");
                let title = format!("Document {i}");
                let body = if i % 25 == 0 {
                    format!("Machine learning experiment notes on gradient descent and neural networks item {i}")
                } else {
                    format!("General software engineering notes and project logs item {i}")
                };
                stmt_file.execute(rusqlite::params![i as i64, path, title, body])?;
                stmt_fts.execute(rusqlite::params![i as i64, title, body])?;
                let emb = make_vec(i, dims);
                stmt_vec.execute(rusqlite::params![i as i64, emb.as_bytes()])?;
            }
        }
        tx.commit()?;
        println!(
            "Inserted {num_docs} docs + FTS5 + 384-d vectors in {:.2} ms",
            t_insert.elapsed().as_secs_f64() * 1000.0
        );
    }

    // Reopen database to verify persistence across restart
    let conn = Connection::open(&db_path)?;
    let count: i64 = conn.query_row("SELECT COUNT(*) FROM files", [], |r| r.get(0))?;
    let vec_count: i64 = conn.query_row("SELECT COUNT(*) FROM vec_chunks", [], |r| r.get(0))?;
    println!("After reopen: files={count}, vec_chunks={vec_count}");

    let t_fts = Instant::now();
    let fts_hits: Vec<i64> = {
        let mut stmt = conn.prepare(
            "SELECT rowid FROM files_fts WHERE files_fts MATCH 'gradient AND descent' LIMIT 10",
        )?;
        let rows = stmt.query_map([], |r| r.get(0))?;
        rows.collect::<Result<Vec<_>, _>>()?
    };
    println!(
        "FTS5 query returned {} hits in {:.3} ms (first={:?})",
        fts_hits.len(),
        t_fts.elapsed().as_secs_f64() * 1000.0,
        fts_hits.first()
    );

    let query_vec = make_vec(25, dims);
    let t_vec = Instant::now();
    let vec_hits: Vec<(i64, f64)> = {
        let mut stmt = conn.prepare(
            "SELECT rowid, distance FROM vec_chunks WHERE embedding MATCH ?1 ORDER BY distance LIMIT 5",
        )?;
        let rows = stmt.query_map([query_vec.as_bytes()], |r| Ok((r.get(0)?, r.get(1)?)))?;
        rows.collect::<Result<Vec<_>, _>>()?
    };
    println!(
        "sqlite-vec KNN query (1000 x 384d) returned {} hits in {:.3} ms; top={:?}",
        vec_hits.len(),
        t_vec.elapsed().as_secs_f64() * 1000.0,
        vec_hits.first()
    );

    let db_size = std::fs::metadata(&db_path)?.len();
    println!("SQLite DB size on disk: {} bytes ({:.2} MiB)", db_size, db_size as f64 / (1024.0 * 1024.0));

    std::fs::remove_dir_all(&tmp_dir)?;
    Ok(())
}
