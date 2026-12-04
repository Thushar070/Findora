//! SQLite persistence, schema migrations, FTS5 index, and metadata/full-text queries for Findora.

use findora_common::{
    CacheStats, DEFAULT_MODEL_DIMS, EmbeddingIndexStats, EntryType, FindoraError, RootStatus,
    RootSummary, SearchFilters, StructuredMatchInfo,
};
use rusqlite::{Connection, OpenFlags, OptionalExtension, params, types::Value};
use std::collections::HashMap;
use std::ffi::OsStr;
use std::os::unix::ffi::OsStrExt;
use std::path::{Path, PathBuf};
use std::sync::Once;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};
use zerocopy::IntoBytes;

static INIT_SQLITE_VEC: Once = Once::new();

fn ensure_sqlite_vec_registered() {
    // SAFETY: sqlite3_vec_init is a static C entry point from sqlite-vec registered once
    // before any Connection is opened.
    INIT_SQLITE_VEC.call_once(|| unsafe {
        type AutoExtFn = unsafe extern "C" fn(
            *mut rusqlite::ffi::sqlite3,
            *mut *mut std::ffi::c_char,
            *const rusqlite::ffi::sqlite3_api_routines,
        ) -> std::ffi::c_int;
        let func: AutoExtFn =
            std::mem::transmute::<*const (), AutoExtFn>(sqlite_vec::sqlite3_vec_init as *const ());
        rusqlite::ffi::sqlite3_auto_extension(Some(func));
    });
}

/// Metadata record for a discovered filesystem entry.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DiscoveredEntry {
    pub relative_path: String,
    pub path_bytes: Vec<u8>,
    pub parent_rel_path: String,
    pub name: String,
    pub extension: Option<String>,
    pub entry_type: EntryType,
    pub size_bytes: i64,
    pub modified_ts: Option<i64>,
    pub created_ts: Option<i64>,
    pub inode: Option<i64>,
    pub device_id: Option<i64>,
}

/// Active scan handle returned by [`Storage::begin_scan`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ScanHandle {
    pub job_id: i64,
    pub scan_gen: i64,
}

/// Candidate file awaiting content extraction.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ExtractionCandidate {
    pub entry_id: i64,
    pub root_id: i64,
    pub path_bytes: Vec<u8>,
    pub name: String,
    pub extension: Option<String>,
    pub size_bytes: i64,
    pub modified_ts: Option<i64>,
}

/// Extraction outcome persisted to SQLite.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ExtractionStatus {
    Ok,
    Unsupported,
    SkippedOversized,
    Error,
}

impl ExtractionStatus {
    #[must_use]
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Ok => "ok",
            Self::Unsupported => "unsupported",
            Self::SkippedOversized => "skipped_oversized",
            Self::Error => "error",
        }
    }

    #[must_use]
    pub fn from_db(s: &str) -> Self {
        match s {
            "ok" => Self::Ok,
            "unsupported" => Self::Unsupported,
            "skipped_oversized" => Self::SkippedOversized,
            _ => Self::Error,
        }
    }
}

/// Cached content extraction payload keyed by content SHA-256 + extractor version + extension.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CachedExtraction {
    pub status: ExtractionStatus,
    pub extracted_text: Option<String>,
    pub error_message: Option<String>,
}

/// Batch item for storing extracted content in a single SQLite transaction.
#[derive(Debug, Clone)]
pub struct ExtractionBatchItem {
    pub entry_id: i64,
    pub root_id: i64,
    pub status: ExtractionStatus,
    pub extracted_text: Option<String>,
    pub source_size: i64,
    pub source_modified_ts: Option<i64>,
    pub error_message: Option<String>,
    pub extractor_version: i64,
    pub content_sha256: Option<String>,
    pub extension: String,
    pub cache_hit: bool,
}

/// Batch item for storing structured AST/document parse results in a single SQLite transaction.
#[derive(Debug, Clone)]
pub struct ParseBatchItem {
    pub entry_id: i64,
    pub root_id: i64,
    pub parser_version: i64,
    pub source_hash: String,
    pub status: String,
    pub error_message: Option<String>,
    pub symbols: Vec<SymbolInput>,
    pub relationships: Vec<RelationshipInput>,
    pub sections: Vec<DocumentSectionInput>,
}

/// Raw hit returned from metadata search.
#[derive(Debug, Clone, PartialEq)]
pub struct StoredSearchHit {
    pub entry_id: i64,
    pub root_id: i64,
    pub root_name: String,
    pub root_path: String,
    pub name: String,
    pub relative_path: String,
    pub path_bytes: Vec<u8>,
    pub extension: Option<String>,
    pub entry_type: EntryType,
    pub size_bytes: i64,
    pub modified_ts: Option<i64>,
    pub bm25_score: Option<f64>,
    pub snippet: Option<String>,
}

/// Tuple returned by [`Storage::get_root_sync_state`].
pub type RootSyncStateRow = (Option<i64>, Option<i64>, bool, i64, Option<String>);

/// Database consistency & integrity check report.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ConsistencyReport {
    pub sqlite_integrity_ok: bool,
    pub orphaned_contents: i64,
    pub orphaned_fts: i64,
    pub missing_fts: i64,
    pub orphaned_chunks: i64,
    pub orphaned_vectors: i64,
    pub orphaned_symbols: i64,
    pub orphaned_relationships: i64,
    pub orphaned_sections: i64,
    pub stale_sync_states: i64,
}

impl ConsistencyReport {
    /// Returns true if SQLite integrity is OK and zero orphaned/missing index rows exist.
    #[must_use]
    pub fn is_clean(&self) -> bool {
        self.sqlite_integrity_ok
            && self.orphaned_contents == 0
            && self.orphaned_fts == 0
            && self.missing_fts == 0
            && self.orphaned_chunks == 0
            && self.orphaned_vectors == 0
            && self.orphaned_symbols == 0
            && self.orphaned_relationships == 0
            && self.orphaned_sections == 0
            && self.stale_sync_states == 0
    }
}

/// Candidate file awaiting chunking & embedding generation.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EmbeddingCandidate {
    pub entry_id: i64,
    pub root_id: i64,
    pub extension: Option<String>,
    pub extracted_text: String,
    pub content_hash: String,
}

/// Chunk record + normalized embedding vector ready for persistence.
#[derive(Debug, Clone)]
pub struct ChunkVectorInput {
    pub chunk_index: usize,
    pub start_char: usize,
    pub end_char: usize,
    pub text_hash: String,
    pub content_text: String,
    pub embedding: Vec<f32>,
}

/// Nearest-neighbor vector hit aggregated per file.
#[derive(Debug, Clone, PartialEq)]
pub struct VectorSearchHit {
    pub entry_id: i64,
    pub root_id: i64,
    pub root_name: String,
    pub root_path: String,
    pub name: String,
    pub relative_path: String,
    pub path_bytes: Vec<u8>,
    pub extension: Option<String>,
    pub entry_type: EntryType,
    pub size_bytes: i64,
    pub modified_ts: Option<i64>,
    pub chunk_index: usize,
    pub chunk_text: String,
    pub cosine_similarity: f64,
}

/// Candidate file awaiting structured AST / document parsing.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ParseCandidate {
    pub entry_id: i64,
    pub root_id: i64,
    pub path_bytes: Vec<u8>,
    pub name: String,
    pub extension: Option<String>,
    pub size_bytes: i64,
    pub modified_ts: Option<i64>,
    pub source_hash: String,
}

/// Parsed source-code symbol ready for persistence.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SymbolInput {
    pub name: String,
    pub kind: String,
    pub language: String,
    pub parent_symbol: Option<String>,
    pub signature: Option<String>,
    pub visibility: Option<String>,
    pub doc_comment: Option<String>,
    pub start_line: usize,
    pub end_line: usize,
    pub start_byte: usize,
    pub end_byte: usize,
}

/// Parsed symbol relationship (import, inheritance, call, etc.).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RelationshipInput {
    pub source_symbol: Option<String>,
    pub relationship_kind: String,
    pub target_name: String,
    pub alias: Option<String>,
    pub inferred: bool,
    pub start_line: usize,
}

/// Parsed document section (heading, page, table, etc.).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DocumentSectionInput {
    pub heading: Option<String>,
    pub heading_level: usize,
    pub section_kind: String,
    pub page_number: Option<usize>,
    pub start_line: Option<usize>,
    pub end_line: Option<usize>,
    pub content_preview: String,
}

/// Kind of structured match found in SQLite.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StructuredHitKind {
    SymbolExact,
    SymbolSignature,
    DocumentHeading,
    ImportMatch,
}

/// Structured hit returned from `symbols`, `symbol_relationships`, or `document_sections`.
#[derive(Debug, Clone, PartialEq)]
pub struct StructuredSearchHit {
    pub entry_id: i64,
    pub root_id: i64,
    pub root_name: String,
    pub root_path: String,
    pub name: String,
    pub relative_path: String,
    pub path_bytes: Vec<u8>,
    pub extension: Option<String>,
    pub entry_type: EntryType,
    pub size_bytes: i64,
    pub modified_ts: Option<i64>,
    pub hit_kind: StructuredHitKind,
    pub info: StructuredMatchInfo,
    pub preview: String,
}

/// SQLite storage wrapper for roots, entries, extracted content, FTS5, and vectors.
pub struct Storage {
    conn: Connection,
    metadata_hits: AtomicU64,
    metadata_misses: AtomicU64,
    extraction_hits: AtomicU64,
    extraction_misses: AtomicU64,
    embedding_hits: AtomicU64,
    embedding_misses: AtomicU64,
}

fn now_unix_secs() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0)
}

fn map_sqlite_err(err: rusqlite::Error) -> FindoraError {
    FindoraError::Storage(err.to_string())
}

impl Storage {
    /// Opens or creates a SQLite database at `path` and applies pending migrations.
    pub fn open(path: &Path) -> Result<Self, FindoraError> {
        ensure_sqlite_vec_registered();
        if let Some(parent) = path.parent()
            && !parent.as_os_str().is_empty()
        {
            std::fs::create_dir_all(parent).map_err(|e| {
                FindoraError::Storage(format!(
                    "failed to create db directory {}: {e}",
                    parent.display()
                ))
            })?;
        }
        let conn = Connection::open(path).map_err(map_sqlite_err)?;
        Self::init_conn(conn)
    }

    /// Opens an in-memory SQLite database (for testing) and applies migrations.
    pub fn open_in_memory() -> Result<Self, FindoraError> {
        ensure_sqlite_vec_registered();
        let conn = Connection::open_in_memory().map_err(map_sqlite_err)?;
        Self::init_conn(conn)
    }

    /// Opens a read-only SQLite connection to `path` for lock-free concurrent WAL reads.
    /// Assumes the primary read-write `Storage` has already initialized and migrated the database.
    pub fn open_read_only(path: &Path) -> Result<Self, FindoraError> {
        ensure_sqlite_vec_registered();
        let conn = Connection::open_with_flags(
            path,
            OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_NO_MUTEX,
        )
        .map_err(map_sqlite_err)?;
        conn.execute_batch(
            "PRAGMA query_only = ON;
             PRAGMA cache_size = -16384;
             PRAGMA busy_timeout = 5000;",
        )
        .map_err(map_sqlite_err)?;
        Ok(Self {
            conn,
            metadata_hits: AtomicU64::new(0),
            metadata_misses: AtomicU64::new(0),
            extraction_hits: AtomicU64::new(0),
            extraction_misses: AtomicU64::new(0),
            embedding_hits: AtomicU64::new(0),
            embedding_misses: AtomicU64::new(0),
        })
    }

    fn init_conn(conn: Connection) -> Result<Self, FindoraError> {
        conn.execute_batch(
            "PRAGMA foreign_keys = ON;
             PRAGMA journal_mode = WAL;
             PRAGMA synchronous = NORMAL;
             PRAGMA wal_autocheckpoint = 1000;
             PRAGMA journal_size_limit = 67108864;
             PRAGMA cache_size = -16384;
             PRAGMA busy_timeout = 5000;",
        )
        .map_err(map_sqlite_err)?;
        let mut storage = Self {
            conn,
            metadata_hits: AtomicU64::new(0),
            metadata_misses: AtomicU64::new(0),
            extraction_hits: AtomicU64::new(0),
            extraction_misses: AtomicU64::new(0),
            embedding_hits: AtomicU64::new(0),
            embedding_misses: AtomicU64::new(0),
        };
        storage.migrate()?;
        Ok(storage)
    }

    fn migrate(&mut self) -> Result<(), FindoraError> {
        self.conn
            .execute_batch(
                "CREATE TABLE IF NOT EXISTS schema_migrations (
                    version INTEGER PRIMARY KEY,
                    name TEXT NOT NULL,
                    applied_at INTEGER NOT NULL
                );",
            )
            .map_err(map_sqlite_err)?;

        let current: i64 = self
            .conn
            .query_row(
                "SELECT COALESCE(MAX(version), 0) FROM schema_migrations",
                [],
                |r| r.get(0),
            )
            .map_err(map_sqlite_err)?;

        if current < 1 {
            let tx = self.conn.transaction().map_err(map_sqlite_err)?;
            tx.execute_batch(
                "CREATE TABLE roots (
                    id INTEGER PRIMARY KEY AUTOINCREMENT,
                    path TEXT NOT NULL UNIQUE,
                    path_bytes BLOB NOT NULL,
                    display_name TEXT NOT NULL,
                    status TEXT NOT NULL DEFAULT 'idle',
                    paused INTEGER NOT NULL DEFAULT 0,
                    last_scan_at INTEGER,
                    file_count INTEGER NOT NULL DEFAULT 0,
                    dir_count INTEGER NOT NULL DEFAULT 0,
                    last_error TEXT,
                    created_at INTEGER NOT NULL
                );

                CREATE TABLE entries (
                    id INTEGER PRIMARY KEY AUTOINCREMENT,
                    root_id INTEGER NOT NULL REFERENCES roots(id) ON DELETE CASCADE,
                    relative_path TEXT NOT NULL,
                    path_bytes BLOB NOT NULL,
                    parent_rel_path TEXT NOT NULL,
                    name TEXT NOT NULL,
                    extension TEXT,
                    entry_type TEXT NOT NULL,
                    size_bytes INTEGER NOT NULL,
                    modified_ts INTEGER,
                    created_ts INTEGER,
                    inode INTEGER,
                    device_id INTEGER,
                    scan_gen INTEGER NOT NULL,
                    UNIQUE(root_id, relative_path)
                );

                CREATE TABLE scan_jobs (
                    id INTEGER PRIMARY KEY AUTOINCREMENT,
                    root_id INTEGER NOT NULL REFERENCES roots(id) ON DELETE CASCADE,
                    status TEXT NOT NULL,
                    started_at INTEGER NOT NULL,
                    finished_at INTEGER,
                    files_discovered INTEGER NOT NULL DEFAULT 0,
                    dirs_discovered INTEGER NOT NULL DEFAULT 0,
                    errors_count INTEGER NOT NULL DEFAULT 0,
                    error_message TEXT
                );

                CREATE INDEX idx_entries_root_id ON entries(root_id);
                CREATE INDEX idx_entries_root_gen ON entries(root_id, scan_gen);
                CREATE INDEX idx_entries_name ON entries(name);
                CREATE INDEX idx_scan_jobs_root ON scan_jobs(root_id);",
            )
            .map_err(map_sqlite_err)?;

            tx.execute(
                "INSERT INTO schema_migrations (version, name, applied_at) VALUES (?1, ?2, ?3)",
                params![1i64, "initial_roots_entries_and_scan_jobs", now_unix_secs()],
            )
            .map_err(map_sqlite_err)?;
            tx.commit().map_err(map_sqlite_err)?;
        }

        if current < 2 {
            let tx = self.conn.transaction().map_err(map_sqlite_err)?;
            tx.execute_batch(
                "CREATE TABLE entry_contents (
                    entry_id INTEGER PRIMARY KEY REFERENCES entries(id) ON DELETE CASCADE,
                    root_id INTEGER NOT NULL REFERENCES roots(id) ON DELETE CASCADE,
                    status TEXT NOT NULL,
                    extracted_text TEXT,
                    source_size INTEGER NOT NULL,
                    source_modified_ts INTEGER,
                    error_message TEXT,
                    indexed_at INTEGER NOT NULL
                );

                CREATE INDEX idx_entry_contents_root ON entry_contents(root_id);
                CREATE INDEX IF NOT EXISTS idx_entries_ext ON entries(extension);
                CREATE INDEX IF NOT EXISTS idx_entries_mtime ON entries(modified_ts DESC);
                CREATE INDEX IF NOT EXISTS idx_entries_size ON entries(size_bytes);
                CREATE INDEX IF NOT EXISTS idx_entries_type ON entries(entry_type);

                CREATE VIRTUAL TABLE entries_fts USING fts5(
                    name,
                    relative_path,
                    content,
                    tokenize='unicode61 remove_diacritics 2'
                );

                CREATE TRIGGER trg_entries_fts_delete AFTER DELETE ON entries BEGIN
                    DELETE FROM entries_fts WHERE rowid = OLD.id;
                END;

                INSERT INTO entries_fts(rowid, name, relative_path, content)
                SELECT id, name, relative_path, '' FROM entries;",
            )
            .map_err(map_sqlite_err)?;

            tx.execute(
                "INSERT INTO schema_migrations (version, name, applied_at) VALUES (?1, ?2, ?3)",
                params![2i64, "fts5_content_and_extraction_state", now_unix_secs()],
            )
            .map_err(map_sqlite_err)?;
            tx.commit().map_err(map_sqlite_err)?;
        }

        if current < 3 {
            let tx = self.conn.transaction().map_err(map_sqlite_err)?;
            tx.execute_batch(
                "CREATE TABLE chunks (
                    id INTEGER PRIMARY KEY AUTOINCREMENT,
                    entry_id INTEGER NOT NULL REFERENCES entries(id) ON DELETE CASCADE,
                    root_id INTEGER NOT NULL REFERENCES roots(id) ON DELETE CASCADE,
                    chunk_index INTEGER NOT NULL,
                    start_char INTEGER NOT NULL,
                    end_char INTEGER NOT NULL,
                    text_hash TEXT NOT NULL,
                    content_text TEXT NOT NULL,
                    model_id TEXT NOT NULL,
                    dimensions INTEGER NOT NULL,
                    created_at INTEGER NOT NULL,
                    UNIQUE(entry_id, chunk_index)
                );

                CREATE INDEX idx_chunks_entry ON chunks(entry_id);
                CREATE INDEX idx_chunks_root ON chunks(root_id);

                CREATE TABLE entry_embedding_state (
                    entry_id INTEGER PRIMARY KEY REFERENCES entries(id) ON DELETE CASCADE,
                    root_id INTEGER NOT NULL REFERENCES roots(id) ON DELETE CASCADE,
                    content_hash TEXT NOT NULL,
                    model_id TEXT NOT NULL,
                    dimensions INTEGER NOT NULL,
                    embedded_at INTEGER NOT NULL
                );

                CREATE INDEX idx_emb_state_root ON entry_embedding_state(root_id);

                CREATE VIRTUAL TABLE vec_chunks USING vec0(
                    embedding float[384] distance_metric=cosine
                );

                CREATE TRIGGER trg_chunks_vec_delete AFTER DELETE ON chunks BEGIN
                    DELETE FROM vec_chunks WHERE rowid = OLD.id;
                END;",
            )
            .map_err(map_sqlite_err)?;

            tx.execute(
                "INSERT INTO schema_migrations (version, name, applied_at) VALUES (?1, ?2, ?3)",
                params![3i64, "chunks_and_sqlite_vec", now_unix_secs()],
            )
            .map_err(map_sqlite_err)?;
            tx.commit().map_err(map_sqlite_err)?;
        }

        if current < 4 {
            let tx = self.conn.transaction().map_err(map_sqlite_err)?;
            tx.execute_batch(
                "CREATE TABLE symbols (
                    id INTEGER PRIMARY KEY AUTOINCREMENT,
                    entry_id INTEGER NOT NULL REFERENCES entries(id) ON DELETE CASCADE,
                    root_id INTEGER NOT NULL REFERENCES roots(id) ON DELETE CASCADE,
                    name TEXT NOT NULL,
                    kind TEXT NOT NULL,
                    language TEXT NOT NULL,
                    parent_symbol TEXT,
                    signature TEXT,
                    visibility TEXT,
                    doc_comment TEXT,
                    start_line INTEGER NOT NULL,
                    end_line INTEGER NOT NULL,
                    start_byte INTEGER NOT NULL,
                    end_byte INTEGER NOT NULL
                );

                CREATE TABLE symbol_relationships (
                    id INTEGER PRIMARY KEY AUTOINCREMENT,
                    entry_id INTEGER NOT NULL REFERENCES entries(id) ON DELETE CASCADE,
                    root_id INTEGER NOT NULL REFERENCES roots(id) ON DELETE CASCADE,
                    source_symbol TEXT,
                    relationship_kind TEXT NOT NULL,
                    target_name TEXT NOT NULL,
                    alias TEXT,
                    inferred INTEGER NOT NULL DEFAULT 0,
                    start_line INTEGER NOT NULL
                );

                CREATE TABLE document_sections (
                    id INTEGER PRIMARY KEY AUTOINCREMENT,
                    entry_id INTEGER NOT NULL REFERENCES entries(id) ON DELETE CASCADE,
                    root_id INTEGER NOT NULL REFERENCES roots(id) ON DELETE CASCADE,
                    heading TEXT,
                    heading_level INTEGER NOT NULL DEFAULT 0,
                    section_kind TEXT NOT NULL,
                    page_number INTEGER,
                    start_line INTEGER,
                    end_line INTEGER,
                    content_preview TEXT NOT NULL
                );

                CREATE TABLE entry_parse_state (
                    entry_id INTEGER PRIMARY KEY REFERENCES entries(id) ON DELETE CASCADE,
                    root_id INTEGER NOT NULL REFERENCES roots(id) ON DELETE CASCADE,
                    parser_version INTEGER NOT NULL,
                    source_hash TEXT NOT NULL,
                    status TEXT NOT NULL,
                    error_message TEXT,
                    parsed_at INTEGER NOT NULL
                );

                CREATE INDEX idx_symbols_name ON symbols(LOWER(name));
                CREATE INDEX idx_symbols_entry ON symbols(entry_id);
                CREATE INDEX idx_rel_target ON symbol_relationships(LOWER(target_name));
                CREATE INDEX idx_rel_entry ON symbol_relationships(entry_id);
                CREATE INDEX idx_sections_heading ON document_sections(LOWER(heading));
                CREATE INDEX idx_sections_entry ON document_sections(entry_id);
                CREATE INDEX idx_parse_state_root ON entry_parse_state(root_id);",
            )
            .map_err(map_sqlite_err)?;

            tx.execute(
                "INSERT INTO schema_migrations (version, name, applied_at) VALUES (?1, ?2, ?3)",
                params![4i64, "structured_symbols_and_sections", now_unix_secs()],
            )
            .map_err(map_sqlite_err)?;
            tx.commit().map_err(map_sqlite_err)?;
        }

        if current < 5 {
            let tx = self.conn.transaction().map_err(map_sqlite_err)?;
            tx.execute_batch(
                "CREATE TABLE root_sync_state (
                    root_id INTEGER PRIMARY KEY REFERENCES roots(id) ON DELETE CASCADE,
                    last_sync_at INTEGER,
                    last_reconcile_at INTEGER,
                    needs_reconcile INTEGER NOT NULL DEFAULT 1,
                    overflow_count INTEGER NOT NULL DEFAULT 0,
                    last_error TEXT
                );

                INSERT OR IGNORE INTO root_sync_state (root_id, last_reconcile_at, needs_reconcile)
                SELECT id, last_scan_at, CASE WHEN last_scan_at IS NULL THEN 1 ELSE 0 END FROM roots;",
            )
            .map_err(map_sqlite_err)?;

            tx.execute(
                "INSERT INTO schema_migrations (version, name, applied_at) VALUES (?1, ?2, ?3)",
                params![5i64, "sync_state_and_incremental_ops", now_unix_secs()],
            )
            .map_err(map_sqlite_err)?;
            tx.commit().map_err(map_sqlite_err)?;
        }

        if current < 6 {
            let tx = self.conn.transaction().map_err(map_sqlite_err)?;
            tx.execute_batch(
                "CREATE TABLE embedding_model_metadata (
                    id INTEGER PRIMARY KEY CHECK (id = 1),
                    model_id TEXT NOT NULL,
                    dimensions INTEGER NOT NULL,
                    sha256 TEXT,
                    updated_at INTEGER NOT NULL
                );",
            )
            .map_err(map_sqlite_err)?;

            tx.execute(
                "INSERT INTO schema_migrations (version, name, applied_at) VALUES (?1, ?2, ?3)",
                params![6i64, "embedding_model_metadata", now_unix_secs()],
            )
            .map_err(map_sqlite_err)?;
            tx.commit().map_err(map_sqlite_err)?;
        }

        if current < 7 {
            let tx = self.conn.transaction().map_err(map_sqlite_err)?;
            tx.execute_batch(
                "ALTER TABLE entry_contents ADD COLUMN extractor_version INTEGER NOT NULL DEFAULT 1;
                ALTER TABLE entry_contents ADD COLUMN content_sha256 TEXT;
                ALTER TABLE entry_parse_state ADD COLUMN content_sha256 TEXT;

                CREATE TABLE IF NOT EXISTS extraction_cache (
                    content_sha256 TEXT NOT NULL,
                    extractor_version INTEGER NOT NULL,
                    extension TEXT NOT NULL,
                    status TEXT NOT NULL,
                    extracted_text TEXT,
                    error_message TEXT,
                    byte_size INTEGER NOT NULL DEFAULT 0,
                    last_accessed_at INTEGER NOT NULL,
                    PRIMARY KEY (content_sha256, extractor_version, extension)
                );
                CREATE INDEX IF NOT EXISTS idx_extraction_cache_lru
                    ON extraction_cache(last_accessed_at ASC);

                CREATE TABLE IF NOT EXISTS embedding_cache (
                    text_hash TEXT NOT NULL,
                    cache_key TEXT NOT NULL,
                    dimensions INTEGER NOT NULL,
                    vector_blob BLOB NOT NULL,
                    last_accessed_at INTEGER NOT NULL,
                    PRIMARY KEY (text_hash, cache_key)
                );
                CREATE INDEX IF NOT EXISTS idx_embedding_cache_lru
                    ON embedding_cache(last_accessed_at ASC);",
            )
            .map_err(map_sqlite_err)?;

            tx.execute(
                "INSERT INTO schema_migrations (version, name, applied_at) VALUES (?1, ?2, ?3)",
                params![7i64, "persistent_multi_layer_cache", now_unix_secs()],
            )
            .map_err(map_sqlite_err)?;
            tx.commit().map_err(map_sqlite_err)?;
        }

        Ok(())
    }

    /// Returns the highest applied migration version.
    pub fn schema_version(&self) -> Result<i64, FindoraError> {
        self.conn
            .query_row(
                "SELECT COALESCE(MAX(version), 0) FROM schema_migrations",
                [],
                |r| r.get(0),
            )
            .map_err(map_sqlite_err)
    }

    /// Registers a new validated root in the database.
    pub fn add_root(
        &mut self,
        path: &str,
        path_bytes: &[u8],
        display_name: &str,
    ) -> Result<RootSummary, FindoraError> {
        let now = now_unix_secs();
        self.conn
            .execute(
                "INSERT INTO roots (path, path_bytes, display_name, status, paused, created_at)
                 VALUES (?1, ?2, ?3, ?4, 0, ?5)",
                params![
                    path,
                    path_bytes,
                    display_name,
                    RootStatus::Idle.as_str(),
                    now
                ],
            )
            .map_err(|e| {
                if matches!(
                    e,
                    rusqlite::Error::SqliteFailure(
                        rusqlite::ffi::Error {
                            code: rusqlite::ErrorCode::ConstraintViolation,
                            ..
                        },
                        _
                    )
                ) {
                    FindoraError::InvalidRoot(format!("root already registered: {path}"))
                } else {
                    map_sqlite_err(e)
                }
            })?;

        let id = self.conn.last_insert_rowid();
        self.get_root(id)?
            .ok_or_else(|| FindoraError::Storage("inserted root not found".to_string()))
    }

    /// Lists all registered roots ordered by creation id.
    pub fn list_roots(&self) -> Result<Vec<RootSummary>, FindoraError> {
        let mut stmt = self
            .conn
            .prepare(
                "SELECT id, path, display_name, status, paused, last_scan_at, file_count, dir_count, last_error
                 FROM roots ORDER BY id ASC",
            )
            .map_err(map_sqlite_err)?;

        let rows = stmt
            .query_map([], |row| {
                let status_str: String = row.get(3)?;
                let paused_int: i64 = row.get(4)?;
                Ok(RootSummary {
                    id: row.get(0)?,
                    path: row.get(1)?,
                    display_name: row.get(2)?,
                    status: RootStatus::from_db(&status_str),
                    paused: paused_int != 0,
                    last_scan_at: row.get(5)?,
                    file_count: row.get(6)?,
                    dir_count: row.get(7)?,
                    last_error: row.get(8)?,
                })
            })
            .map_err(map_sqlite_err)?;

        rows.collect::<Result<Vec<_>, _>>().map_err(map_sqlite_err)
    }

    /// Fetches a single root by `id`.
    pub fn get_root(&self, root_id: i64) -> Result<Option<RootSummary>, FindoraError> {
        self.conn
            .query_row(
                "SELECT id, path, display_name, status, paused, last_scan_at, file_count, dir_count, last_error
                 FROM roots WHERE id = ?1",
                params![root_id],
                |row| {
                    let status_str: String = row.get(3)?;
                    let paused_int: i64 = row.get(4)?;
                    Ok(RootSummary {
                        id: row.get(0)?,
                        path: row.get(1)?,
                        display_name: row.get(2)?,
                        status: RootStatus::from_db(&status_str),
                        paused: paused_int != 0,
                        last_scan_at: row.get(5)?,
                        file_count: row.get(6)?,
                        dir_count: row.get(7)?,
                        last_error: row.get(8)?,
                    })
                },
            )
            .optional()
            .map_err(map_sqlite_err)
    }

    /// Pauses or resumes a root.
    pub fn set_root_paused(
        &mut self,
        root_id: i64,
        paused: bool,
    ) -> Result<RootSummary, FindoraError> {
        let new_status = if paused {
            RootStatus::Paused
        } else {
            RootStatus::Idle
        };
        let changed = self
            .conn
            .execute(
                "UPDATE roots SET paused = ?1, status = ?2 WHERE id = ?3",
                params![i64::from(paused), new_status.as_str(), root_id],
            )
            .map_err(map_sqlite_err)?;

        if changed == 0 {
            return Err(FindoraError::InvalidRoot(format!(
                "root id {root_id} does not exist"
            )));
        }

        self.get_root(root_id)?
            .ok_or_else(|| FindoraError::InvalidRoot(format!("root id {root_id} not found")))
    }

    /// Removes a root and all its derived entries, contents, FTS5 rows, and scan jobs.
    /// Never modifies or deletes original filesystem files.
    pub fn remove_root(&mut self, root_id: i64) -> Result<(), FindoraError> {
        let tx = self.conn.transaction().map_err(map_sqlite_err)?;
        let affected = tx
            .execute("DELETE FROM roots WHERE id = ?1", params![root_id])
            .map_err(map_sqlite_err)?;
        if affected == 0 {
            return Err(FindoraError::InvalidRoot(format!(
                "root id {root_id} does not exist"
            )));
        }
        tx.commit().map_err(map_sqlite_err)?;
        Ok(())
    }

    /// Begins a scan job for `root_id` and returns a [`ScanHandle`].
    pub fn begin_scan(&mut self, root_id: i64) -> Result<ScanHandle, FindoraError> {
        let tx = self.conn.transaction().map_err(map_sqlite_err)?;
        let exists: Option<i64> = tx
            .query_row(
                "SELECT paused FROM roots WHERE id = ?1",
                params![root_id],
                |r| r.get(0),
            )
            .optional()
            .map_err(map_sqlite_err)?;

        match exists {
            None => {
                return Err(FindoraError::InvalidRoot(format!(
                    "root id {root_id} does not exist"
                )));
            }
            Some(1) => {
                return Err(FindoraError::InvalidRoot(format!(
                    "root id {root_id} is paused"
                )));
            }
            Some(_) => {}
        }

        let prev_gen: i64 = tx
            .query_row(
                "SELECT COALESCE(MAX(scan_gen), 0) FROM entries WHERE root_id = ?1",
                params![root_id],
                |r| r.get(0),
            )
            .map_err(map_sqlite_err)?;
        let scan_gen = prev_gen + 1;
        let now = now_unix_secs();

        tx.execute(
            "UPDATE roots SET status = ?1, last_error = NULL WHERE id = ?2",
            params![RootStatus::Scanning.as_str(), root_id],
        )
        .map_err(map_sqlite_err)?;

        tx.execute(
            "INSERT INTO scan_jobs (root_id, status, started_at) VALUES (?1, ?2, ?3)",
            params![root_id, RootStatus::Scanning.as_str(), now],
        )
        .map_err(map_sqlite_err)?;
        let job_id = tx.last_insert_rowid();
        tx.commit().map_err(map_sqlite_err)?;

        Ok(ScanHandle { job_id, scan_gen })
    }

    /// Atomically upserts a batch of discovered entries and keeps `entries_fts` synchronized.
    /// Returns `Ok(false)` if the root was removed concurrently.
    pub fn upsert_entries_batch(
        &mut self,
        root_id: i64,
        scan_gen: i64,
        entries: &[DiscoveredEntry],
    ) -> Result<bool, FindoraError> {
        if entries.is_empty() {
            return Ok(true);
        }

        let tx = self.conn.transaction().map_err(map_sqlite_err)?;
        let root_exists: Option<i64> = tx
            .query_row(
                "SELECT id FROM roots WHERE id = ?1",
                params![root_id],
                |r| r.get(0),
            )
            .optional()
            .map_err(map_sqlite_err)?;
        if root_exists.is_none() {
            return Ok(false);
        }

        {
            let mut check_stmt = tx
                .prepare_cached(
                    "SELECT id, entry_type, size_bytes, modified_ts, inode, device_id, scan_gen
                     FROM entries WHERE root_id = ?1 AND relative_path = ?2",
                )
                .map_err(map_sqlite_err)?;

            let mut bump_gen_stmt = tx
                .prepare_cached("UPDATE entries SET scan_gen = ?1 WHERE id = ?2")
                .map_err(map_sqlite_err)?;

            let mut stmt = tx
                .prepare_cached(
                    "INSERT INTO entries (
                        root_id, relative_path, path_bytes, parent_rel_path, name,
                        extension, entry_type, size_bytes, modified_ts, created_ts,
                        inode, device_id, scan_gen
                    ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13)
                    ON CONFLICT(root_id, relative_path) DO UPDATE SET
                        path_bytes = excluded.path_bytes,
                        parent_rel_path = excluded.parent_rel_path,
                        name = excluded.name,
                        extension = excluded.extension,
                        entry_type = excluded.entry_type,
                        size_bytes = excluded.size_bytes,
                        modified_ts = excluded.modified_ts,
                        created_ts = excluded.created_ts,
                        inode = excluded.inode,
                        device_id = excluded.device_id,
                        scan_gen = excluded.scan_gen
                    RETURNING id",
                )
                .map_err(map_sqlite_err)?;

            let mut fts_del = tx
                .prepare_cached("DELETE FROM entries_fts WHERE rowid = ?1")
                .map_err(map_sqlite_err)?;
            let mut fts_ins_new = tx
                .prepare_cached(
                    "INSERT INTO entries_fts(rowid, name, relative_path, content) VALUES (?1, ?2, ?3, '')",
                )
                .map_err(map_sqlite_err)?;
            let mut fts_ins_upd = tx
                .prepare_cached(
                    "INSERT INTO entries_fts(rowid, name, relative_path, content)
                     VALUES (?1, ?2, ?3, COALESCE((SELECT extracted_text FROM entry_contents WHERE entry_id = ?1), ''))",
                )
                .map_err(map_sqlite_err)?;

            let mut hits: u64 = 0;
            let mut misses: u64 = 0;

            struct CachedMetaRow {
                eid: i64,
                etype: String,
                sz: i64,
                mt: Option<i64>,
                ino: Option<i64>,
                dev: Option<i64>,
                old_gen: i64,
            }

            for entry in entries {
                let cached: Option<CachedMetaRow> = check_stmt
                    .query_row(params![root_id, entry.relative_path], |r| {
                        Ok(CachedMetaRow {
                            eid: r.get(0)?,
                            etype: r.get(1)?,
                            sz: r.get(2)?,
                            mt: r.get(3)?,
                            ino: r.get(4)?,
                            dev: r.get(5)?,
                            old_gen: r.get(6)?,
                        })
                    })
                    .optional()
                    .map_err(map_sqlite_err)?;

                let was_existing = cached.is_some();
                if let Some(c) = cached
                    && c.etype == entry.entry_type.as_str()
                    && c.sz == entry.size_bytes
                    && c.mt == entry.modified_ts
                    && c.ino == entry.inode
                    && c.dev == entry.device_id
                {
                    if c.old_gen != scan_gen {
                        bump_gen_stmt
                            .execute(params![scan_gen, c.eid])
                            .map_err(map_sqlite_err)?;
                    }
                    hits += 1;
                    continue;
                }

                misses += 1;
                let entry_id: i64 = stmt
                    .query_row(
                        params![
                            root_id,
                            entry.relative_path,
                            entry.path_bytes,
                            entry.parent_rel_path,
                            entry.name,
                            entry.extension,
                            entry.entry_type.as_str(),
                            entry.size_bytes,
                            entry.modified_ts,
                            entry.created_ts,
                            entry.inode,
                            entry.device_id,
                            scan_gen,
                        ],
                        |r| r.get(0),
                    )
                    .map_err(map_sqlite_err)?;

                if was_existing {
                    fts_del.execute(params![entry_id]).map_err(map_sqlite_err)?;
                    fts_ins_upd
                        .execute(params![entry_id, entry.name, entry.relative_path])
                        .map_err(map_sqlite_err)?;
                } else {
                    fts_ins_new
                        .execute(params![entry_id, entry.name, entry.relative_path])
                        .map_err(map_sqlite_err)?;
                }
            }

            self.metadata_hits.fetch_add(hits, Ordering::Relaxed);
            self.metadata_misses.fetch_add(misses, Ordering::Relaxed);
        }

        tx.commit().map_err(map_sqlite_err)?;
        Ok(true)
    }

    /// Finalizes a scan job. On `RootStatus::Completed`, removes stale entries from earlier generations.
    #[allow(clippy::too_many_arguments)]
    pub fn finish_scan(
        &mut self,
        root_id: i64,
        handle: ScanHandle,
        status: RootStatus,
        files_discovered: i64,
        dirs_discovered: i64,
        errors_count: i64,
        error_message: Option<&str>,
    ) -> Result<(), FindoraError> {
        let tx = self.conn.transaction().map_err(map_sqlite_err)?;
        let exists: Option<i64> = tx
            .query_row(
                "SELECT id FROM roots WHERE id = ?1",
                params![root_id],
                |r| r.get(0),
            )
            .optional()
            .map_err(map_sqlite_err)?;
        if exists.is_none() {
            return Ok(());
        }

        let now = now_unix_secs();

        if status == RootStatus::Completed {
            tx.execute(
                "DELETE FROM entries WHERE root_id = ?1 AND scan_gen < ?2",
                params![root_id, handle.scan_gen],
            )
            .map_err(map_sqlite_err)?;

            tx.execute(
                "UPDATE roots
                 SET status = ?1, last_scan_at = ?2, file_count = ?3, dir_count = ?4, last_error = ?5
                 WHERE id = ?6",
                params![
                    status.as_str(),
                    now,
                    files_discovered,
                    dirs_discovered,
                    error_message,
                    root_id
                ],
            )
            .map_err(map_sqlite_err)?;
        } else {
            tx.execute(
                "UPDATE roots SET status = ?1, last_error = ?2 WHERE id = ?3",
                params![status.as_str(), error_message, root_id],
            )
            .map_err(map_sqlite_err)?;
        }

        tx.execute(
            "UPDATE scan_jobs
             SET status = ?1, finished_at = ?2, files_discovered = ?3, dirs_discovered = ?4,
                 errors_count = ?5, error_message = ?6
             WHERE id = ?7 AND root_id = ?8",
            params![
                status.as_str(),
                now,
                files_discovered,
                dirs_discovered,
                errors_count,
                error_message,
                handle.job_id,
                root_id
            ],
        )
        .map_err(map_sqlite_err)?;

        tx.commit().map_err(map_sqlite_err)?;
        Ok(())
    }

    /// Returns file entries for `root_id` whose content has not yet been extracted or whose metadata/version changed.
    pub fn entries_needing_extraction(
        &self,
        root_id: i64,
        limit: usize,
    ) -> Result<Vec<ExtractionCandidate>, FindoraError> {
        self.entries_needing_extraction_versioned(root_id, 1, limit)
    }

    /// Version-aware extraction candidate query.
    pub fn entries_needing_extraction_versioned(
        &self,
        root_id: i64,
        extractor_version: i64,
        limit: usize,
    ) -> Result<Vec<ExtractionCandidate>, FindoraError> {
        self.entries_needing_extraction_after(root_id, extractor_version, 0, limit)
    }

    /// Keyset-paginated (`e.id > after_entry_id`) extraction candidate query for O(N) large-root scans.
    pub fn entries_needing_extraction_after(
        &self,
        root_id: i64,
        extractor_version: i64,
        after_entry_id: i64,
        limit: usize,
    ) -> Result<Vec<ExtractionCandidate>, FindoraError> {
        let mut stmt = self
            .conn
            .prepare_cached(
                "SELECT e.id, e.root_id, e.path_bytes, e.name, e.extension, e.size_bytes, e.modified_ts
                 FROM entries e
                 LEFT JOIN entry_contents c ON c.entry_id = e.id
                 WHERE e.root_id = ?1
                   AND e.id > ?2
                   AND e.entry_type = 'file'
                   AND (
                       c.entry_id IS NULL
                       OR c.extractor_version != ?3
                       OR c.source_size != e.size_bytes
                       OR c.source_modified_ts IS NOT e.modified_ts
                   )
                 ORDER BY e.id ASC
                 LIMIT ?4",
            )
            .map_err(map_sqlite_err)?;

        let rows = stmt
            .query_map(
                params![root_id, after_entry_id, extractor_version, limit as i64],
                |r| {
                    Ok(ExtractionCandidate {
                        entry_id: r.get(0)?,
                        root_id: r.get(1)?,
                        path_bytes: r.get(2)?,
                        name: r.get(3)?,
                        extension: r.get(4)?,
                        size_bytes: r.get(5)?,
                        modified_ts: r.get(6)?,
                    })
                },
            )
            .map_err(map_sqlite_err)?;

        rows.collect::<Result<Vec<_>, _>>().map_err(map_sqlite_err)
    }

    /// Looks up cached extracted text by content SHA-256, extractor version, and extension.
    pub fn lookup_extraction_cache(
        &self,
        content_sha256: &str,
        extractor_version: i64,
        extension: &str,
    ) -> Result<Option<CachedExtraction>, FindoraError> {
        let mut stmt = self
            .conn
            .prepare_cached(
                "SELECT status, extracted_text, error_message
                 FROM extraction_cache
                 WHERE content_sha256 = ?1 AND extractor_version = ?2 AND extension = ?3",
            )
            .map_err(map_sqlite_err)?;
        let res = stmt
            .query_row(params![content_sha256, extractor_version, extension], |r| {
                let st: String = r.get(0)?;
                Ok(CachedExtraction {
                    status: ExtractionStatus::from_db(&st),
                    extracted_text: r.get(1)?,
                    error_message: r.get(2)?,
                })
            })
            .optional()
            .map_err(map_sqlite_err)?;
        if res.is_some() {
            self.extraction_hits.fetch_add(1, Ordering::Relaxed);
        } else {
            self.extraction_misses.fetch_add(1, Ordering::Relaxed);
        }
        Ok(res)
    }

    /// Stores a batch of extraction results and updates `entry_contents`, `entries_fts`, and `extraction_cache`
    /// inside a single SQLite transaction.
    pub fn store_extraction_results_batch(
        &mut self,
        items: &[ExtractionBatchItem],
    ) -> Result<usize, FindoraError> {
        if items.is_empty() {
            return Ok(0);
        }
        let tx = self.conn.transaction().map_err(map_sqlite_err)?;
        let now = now_unix_secs();
        let mut stored = 0usize;
        {
            let mut meta_stmt = tx
                .prepare_cached(
                    "SELECT e.name, e.relative_path, COALESCE(LENGTH(c.extracted_text), 0)
                     FROM entries e
                     LEFT JOIN entry_contents c ON c.entry_id = e.id
                     WHERE e.id = ?1 AND e.root_id = ?2",
                )
                .map_err(map_sqlite_err)?;
            let mut up_stmt = tx
                .prepare_cached(
                    "INSERT INTO entry_contents (
                        entry_id, root_id, status, extracted_text, source_size, source_modified_ts,
                        error_message, indexed_at, extractor_version, content_sha256
                    ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10)
                    ON CONFLICT(entry_id) DO UPDATE SET
                        status = excluded.status,
                        extracted_text = excluded.extracted_text,
                        source_size = excluded.source_size,
                        source_modified_ts = excluded.source_modified_ts,
                        error_message = excluded.error_message,
                        indexed_at = excluded.indexed_at,
                        extractor_version = excluded.extractor_version,
                        content_sha256 = excluded.content_sha256",
                )
                .map_err(map_sqlite_err)?;
            let mut fts_del = tx
                .prepare_cached("DELETE FROM entries_fts WHERE rowid = ?1")
                .map_err(map_sqlite_err)?;
            let mut fts_ins = tx
                .prepare_cached(
                    "INSERT INTO entries_fts(rowid, name, relative_path, content) VALUES (?1, ?2, ?3, ?4)",
                )
                .map_err(map_sqlite_err)?;
            let mut cache_ins = tx
                .prepare_cached(
                    "INSERT INTO extraction_cache (
                        content_sha256, extractor_version, extension, status, extracted_text,
                        error_message, byte_size, last_accessed_at
                    ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)
                    ON CONFLICT(content_sha256, extractor_version, extension) DO UPDATE SET
                        last_accessed_at = excluded.last_accessed_at",
                )
                .map_err(map_sqlite_err)?;

            for item in items {
                let meta: Option<(String, String, i64)> = meta_stmt
                    .query_row(params![item.entry_id, item.root_id], |r| {
                        Ok((r.get(0)?, r.get(1)?, r.get(2)?))
                    })
                    .optional()
                    .map_err(map_sqlite_err)?;
                let Some((name, relative_path, prev_text_len)) = meta else {
                    continue;
                };
                up_stmt
                    .execute(params![
                        item.entry_id,
                        item.root_id,
                        item.status.as_str(),
                        item.extracted_text.as_deref(),
                        item.source_size,
                        item.source_modified_ts,
                        item.error_message.as_deref(),
                        now,
                        item.extractor_version,
                        item.content_sha256.as_deref(),
                    ])
                    .map_err(map_sqlite_err)?;
                let text_ref = item.extracted_text.as_deref().unwrap_or("");
                if !text_ref.is_empty() || prev_text_len > 0 {
                    fts_del
                        .execute(params![item.entry_id])
                        .map_err(map_sqlite_err)?;
                    fts_ins
                        .execute(params![item.entry_id, name, relative_path, text_ref])
                        .map_err(map_sqlite_err)?;
                }
                if let Some(ref sha) = item.content_sha256 {
                    let byte_size = item
                        .extracted_text
                        .as_ref()
                        .map(|t| t.len() as i64)
                        .unwrap_or(0);
                    cache_ins
                        .execute(params![
                            sha,
                            item.extractor_version,
                            item.extension,
                            item.status.as_str(),
                            item.extracted_text.as_deref(),
                            item.error_message.as_deref(),
                            byte_size,
                            now,
                        ])
                        .map_err(map_sqlite_err)?;
                }
                stored += 1;
            }
        }
        tx.commit().map_err(map_sqlite_err)?;
        Ok(stored)
    }

    /// Stores extracted content (or extraction status) and updates the FTS5 index transactionally.
    #[allow(clippy::too_many_arguments)]
    pub fn store_extraction_result(
        &mut self,
        entry_id: i64,
        root_id: i64,
        status: ExtractionStatus,
        extracted_text: Option<&str>,
        source_size: i64,
        source_modified_ts: Option<i64>,
        error_message: Option<&str>,
    ) -> Result<bool, FindoraError> {
        let tx = self.conn.transaction().map_err(map_sqlite_err)?;
        let meta: Option<(String, String)> = tx
            .query_row(
                "SELECT name, relative_path FROM entries WHERE id = ?1 AND root_id = ?2",
                params![entry_id, root_id],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .optional()
            .map_err(map_sqlite_err)?;

        let Some((name, relative_path)) = meta else {
            return Ok(false);
        };

        tx.execute(
            "INSERT INTO entry_contents (
                entry_id, root_id, status, extracted_text, source_size, source_modified_ts, error_message, indexed_at
            ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)
            ON CONFLICT(entry_id) DO UPDATE SET
                status = excluded.status,
                extracted_text = excluded.extracted_text,
                source_size = excluded.source_size,
                source_modified_ts = excluded.source_modified_ts,
                error_message = excluded.error_message,
                indexed_at = excluded.indexed_at",
            params![
                entry_id,
                root_id,
                status.as_str(),
                extracted_text,
                source_size,
                source_modified_ts,
                error_message,
                now_unix_secs(),
            ],
        )
        .map_err(map_sqlite_err)?;

        tx.execute(
            "DELETE FROM entries_fts WHERE rowid = ?1",
            params![entry_id],
        )
        .map_err(map_sqlite_err)?;
        tx.execute(
            "INSERT INTO entries_fts(rowid, name, relative_path, content) VALUES (?1, ?2, ?3, ?4)",
            params![entry_id, name, relative_path, extracted_text.unwrap_or("")],
        )
        .map_err(map_sqlite_err)?;

        tx.commit().map_err(map_sqlite_err)?;
        Ok(true)
    }

    /// Searches entries by metadata filters and optional name/path terms.
    pub fn search_metadata(
        &self,
        terms: &[String],
        filters: &SearchFilters,
        limit: usize,
    ) -> Result<Vec<StoredSearchHit>, FindoraError> {
        let mut sql = String::from(
            "SELECT e.id, e.root_id, r.display_name, r.path, e.name, e.relative_path, e.path_bytes,
                    e.extension, e.entry_type, e.size_bytes, e.modified_ts
             FROM entries e
             JOIN roots r ON r.id = e.root_id
             WHERE 1=1",
        );
        let mut bind_vals: Vec<Value> = Vec::new();
        append_filter_clauses(&mut sql, &mut bind_vals, filters);

        for term in terms {
            let pattern = format!("%{}%", escape_like(term));
            sql.push_str(" AND (e.name LIKE ? ESCAPE '\\' OR e.relative_path LIKE ? ESCAPE '\\')");
            bind_vals.push(Value::Text(pattern.clone()));
            bind_vals.push(Value::Text(pattern));
        }

        sql.push_str(" ORDER BY e.modified_ts DESC NULLS LAST, e.name ASC LIMIT ?");
        bind_vals.push(Value::Integer(limit as i64));

        let mut stmt = self.conn.prepare(&sql).map_err(map_sqlite_err)?;
        let rows = stmt
            .query_map(rusqlite::params_from_iter(bind_vals), |row| {
                let et_str: String = row.get(8)?;
                Ok(StoredSearchHit {
                    entry_id: row.get(0)?,
                    root_id: row.get(1)?,
                    root_name: row.get(2)?,
                    root_path: row.get(3)?,
                    name: row.get(4)?,
                    relative_path: row.get(5)?,
                    path_bytes: row.get(6)?,
                    extension: row.get(7)?,
                    entry_type: EntryType::from_db(&et_str),
                    size_bytes: row.get(9)?,
                    modified_ts: row.get(10)?,
                    bm25_score: None,
                    snippet: None,
                })
            })
            .map_err(map_sqlite_err)?;

        rows.collect::<Result<Vec<_>, _>>().map_err(map_sqlite_err)
    }

    /// Searches FTS5 index using a sanitized FTS5 `MATCH` expression and metadata filters.
    pub fn search_fts(
        &self,
        fts_expr: &str,
        filters: &SearchFilters,
        limit: usize,
    ) -> Result<Vec<StoredSearchHit>, FindoraError> {
        let mut sql = String::from(
            "SELECT e.id, e.root_id, r.display_name, r.path, e.name, e.relative_path, e.path_bytes,
                    e.extension, e.entry_type, e.size_bytes, e.modified_ts,
                    bm25(entries_fts, 4.0, 2.0, 1.0) AS rank_score,
                    snippet(entries_fts, 2, '[', ']', '…', 18) AS snip
             FROM entries_fts
             JOIN entries e ON e.id = entries_fts.rowid
             JOIN roots r ON r.id = e.root_id
             WHERE entries_fts MATCH ?",
        );
        let mut bind_vals: Vec<Value> = vec![Value::Text(fts_expr.to_string())];
        append_filter_clauses(&mut sql, &mut bind_vals, filters);

        sql.push_str(" ORDER BY rank_score ASC LIMIT ?");
        bind_vals.push(Value::Integer(limit as i64));

        let mut stmt = self.conn.prepare(&sql).map_err(map_sqlite_err)?;
        let rows = stmt
            .query_map(rusqlite::params_from_iter(bind_vals), |row| {
                let et_str: String = row.get(8)?;
                let snip: Option<String> = row.get(12)?;
                Ok(StoredSearchHit {
                    entry_id: row.get(0)?,
                    root_id: row.get(1)?,
                    root_name: row.get(2)?,
                    root_path: row.get(3)?,
                    name: row.get(4)?,
                    relative_path: row.get(5)?,
                    path_bytes: row.get(6)?,
                    extension: row.get(7)?,
                    entry_type: EntryType::from_db(&et_str),
                    size_bytes: row.get(9)?,
                    modified_ts: row.get(10)?,
                    bm25_score: row.get(11)?,
                    snippet: snip.filter(|s| !s.trim().is_empty()),
                })
            })
            .map_err(map_sqlite_err)?;

        rows.collect::<Result<Vec<_>, _>>().map_err(map_sqlite_err)
    }

    /// Verifies that `candidate` is inside a configured root and returns its canonicalized `PathBuf`.
    pub fn validate_path_in_roots(&self, candidate: &Path) -> Result<PathBuf, FindoraError> {
        let canonical = std::fs::canonicalize(candidate).map_err(|e| {
            FindoraError::InvalidRoot(format!("cannot resolve {}: {e}", candidate.display()))
        })?;
        let roots = self.list_roots()?;
        for root in roots {
            let root_canon = std::fs::canonicalize(Path::new(&root.path))
                .unwrap_or_else(|_| PathBuf::from(&root.path));
            if canonical.starts_with(&root_canon) {
                return Ok(canonical);
            }
        }
        Err(FindoraError::InvalidRoot(format!(
            "path is outside all configured roots: {}",
            canonical.display()
        )))
    }

    /// Reconstructs a `PathBuf` from stored `path_bytes`.
    #[must_use]
    pub fn path_from_bytes(bytes: &[u8]) -> PathBuf {
        PathBuf::from(OsStr::from_bytes(bytes))
    }

    /// Counts entries stored for `root_id`.
    pub fn count_entries_for_root(&self, root_id: i64) -> Result<i64, FindoraError> {
        self.conn
            .query_row(
                "SELECT COUNT(*) FROM entries WHERE root_id = ?1",
                params![root_id],
                |r| r.get(0),
            )
            .map_err(map_sqlite_err)
    }

    /// Returns extracted files that need chunking & embedding for `(model_id, dimensions)`.
    pub fn entries_needing_embedding(
        &self,
        root_id: Option<i64>,
        model_id: &str,
        dimensions: usize,
        limit: usize,
    ) -> Result<Vec<EmbeddingCandidate>, FindoraError> {
        let mut sql = String::from(
            "SELECT e.id, e.root_id, e.extension, c.extracted_text, c.source_size, COALESCE(c.source_modified_ts, 0)
             FROM entry_contents c
             JOIN entries e ON e.id = c.entry_id
             JOIN roots r ON r.id = e.root_id
             LEFT JOIN entry_embedding_state s ON s.entry_id = e.id
             WHERE c.status = 'ok'
               AND c.extracted_text IS NOT NULL
               AND LENGTH(TRIM(c.extracted_text)) > 0
               AND r.paused = 0",
        );
        let mut bind_vals: Vec<Value> = Vec::new();
        if let Some(rid) = root_id {
            sql.push_str(" AND e.root_id = ?");
            bind_vals.push(Value::Integer(rid));
        }
        sql.push_str(
            " AND (
                s.entry_id IS NULL
                OR s.model_id != ?
                OR s.dimensions != ?
                OR s.content_hash != (CAST(c.source_size AS TEXT) || ':' || COALESCE(CAST(c.source_modified_ts AS TEXT), '0') || ':' || CAST(LENGTH(c.extracted_text) AS TEXT))
            )
            ORDER BY e.id ASC
            LIMIT ?",
        );
        bind_vals.push(Value::Text(model_id.to_string()));
        bind_vals.push(Value::Integer(dimensions as i64));
        bind_vals.push(Value::Integer(limit as i64));

        let mut stmt = self.conn.prepare(&sql).map_err(map_sqlite_err)?;
        let rows = stmt
            .query_map(rusqlite::params_from_iter(bind_vals), |r| {
                let sz: i64 = r.get(4)?;
                let mt: i64 = r.get(5)?;
                let txt: String = r.get(3)?;
                let content_hash = format!("{sz}:{mt}:{}", txt.len());
                Ok(EmbeddingCandidate {
                    entry_id: r.get(0)?,
                    root_id: r.get(1)?,
                    extension: r.get(2)?,
                    extracted_text: txt,
                    content_hash,
                })
            })
            .map_err(map_sqlite_err)?;

        rows.collect::<Result<Vec<_>, _>>().map_err(map_sqlite_err)
    }

    /// Transactionally replaces all chunks and vectors for `entry_id`.
    /// Returns `Ok(false)` if `entry_id` or `root_id` was removed concurrently.
    pub fn replace_entry_chunks_and_vectors(
        &mut self,
        entry_id: i64,
        root_id: i64,
        content_hash: &str,
        model_id: &str,
        dimensions: usize,
        chunks: &[ChunkVectorInput],
    ) -> Result<bool, FindoraError> {
        let expected_dims = self
            .active_vector_model()?
            .map(|(_, d, _)| d)
            .unwrap_or(DEFAULT_MODEL_DIMS);
        if dimensions != expected_dims {
            return Err(FindoraError::ModelUnavailable(format!(
                "vector dimension mismatch: expected {expected_dims}, got {dimensions}"
            )));
        }
        for c in chunks {
            if c.embedding.len() != dimensions {
                return Err(FindoraError::ModelUnavailable(format!(
                    "chunk {} vector length {} != expected {}",
                    c.chunk_index,
                    c.embedding.len(),
                    dimensions
                )));
            }
        }

        let tx = self.conn.transaction().map_err(map_sqlite_err)?;
        let exists: Option<i64> = tx
            .query_row(
                "SELECT id FROM entries WHERE id = ?1 AND root_id = ?2",
                params![entry_id, root_id],
                |r| r.get(0),
            )
            .optional()
            .map_err(map_sqlite_err)?;
        if exists.is_none() {
            return Ok(false);
        }

        // Deleting from `chunks` automatically deletes from `vec_chunks` via `trg_chunks_vec_delete`.
        tx.execute("DELETE FROM chunks WHERE entry_id = ?1", params![entry_id])
            .map_err(map_sqlite_err)?;

        let now = now_unix_secs();
        {
            let mut stmt_chunk = tx
                .prepare_cached(
                    "INSERT INTO chunks (
                        entry_id, root_id, chunk_index, start_char, end_char,
                        text_hash, content_text, model_id, dimensions, created_at
                    ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10)",
                )
                .map_err(map_sqlite_err)?;
            let mut stmt_vec = tx
                .prepare_cached("INSERT INTO vec_chunks (rowid, embedding) VALUES (?1, ?2)")
                .map_err(map_sqlite_err)?;

            for chunk in chunks {
                stmt_chunk
                    .execute(params![
                        entry_id,
                        root_id,
                        chunk.chunk_index as i64,
                        chunk.start_char as i64,
                        chunk.end_char as i64,
                        chunk.text_hash,
                        chunk.content_text,
                        model_id,
                        dimensions as i64,
                        now,
                    ])
                    .map_err(map_sqlite_err)?;
                let chunk_id = tx.last_insert_rowid();
                stmt_vec
                    .execute(params![chunk_id, chunk.embedding.as_slice().as_bytes()])
                    .map_err(map_sqlite_err)?;
            }
        }

        tx.execute(
            "INSERT INTO entry_embedding_state (
                entry_id, root_id, content_hash, model_id, dimensions, embedded_at
            ) VALUES (?1, ?2, ?3, ?4, ?5, ?6)
            ON CONFLICT(entry_id) DO UPDATE SET
                content_hash = excluded.content_hash,
                model_id = excluded.model_id,
                dimensions = excluded.dimensions,
                embedded_at = excluded.embedded_at",
            params![
                entry_id,
                root_id,
                content_hash,
                model_id,
                dimensions as i64,
                now,
            ],
        )
        .map_err(map_sqlite_err)?;

        tx.commit().map_err(map_sqlite_err)?;
        Ok(true)
    }

    /// Performs nearest-neighbor vector search in `sqlite-vec`, applying metadata filters
    /// and aggregating to the highest-similarity chunk per file.
    pub fn search_vector_knn(
        &self,
        query_vec: &[f32],
        filters: &SearchFilters,
        model_id: &str,
        limit: usize,
    ) -> Result<Vec<VectorSearchHit>, FindoraError> {
        let expected_dims = self
            .active_vector_model()?
            .map(|(_, d, _)| d)
            .unwrap_or(DEFAULT_MODEL_DIMS);
        if query_vec.len() != expected_dims {
            return Err(FindoraError::ModelUnavailable(format!(
                "query vector dimension mismatch: expected {expected_dims}, got {}",
                query_vec.len()
            )));
        }

        let k = (limit.saturating_mul(6)).clamp(50, 500) as i64;
        let mut sql = String::from(
            "WITH knn AS (
                SELECT rowid AS chunk_id, distance
                FROM vec_chunks
                WHERE embedding MATCH ? AND k = ?
            )
            SELECT e.id, e.root_id, r.display_name, r.path, e.name, e.relative_path, e.path_bytes,
                   e.extension, e.entry_type, e.size_bytes, e.modified_ts,
                   c.chunk_index, c.content_text, knn.distance
            FROM knn
            JOIN chunks c ON c.id = knn.chunk_id
            JOIN entries e ON e.id = c.entry_id
            JOIN roots r ON r.id = e.root_id
            WHERE c.model_id = ?",
        );
        let mut bind_vals: Vec<Value> = vec![
            Value::Blob(query_vec.as_bytes().to_vec()),
            Value::Integer(k),
            Value::Text(model_id.to_string()),
        ];
        append_filter_clauses(&mut sql, &mut bind_vals, filters);
        sql.push_str(" ORDER BY knn.distance ASC");

        let mut stmt = self.conn.prepare(&sql).map_err(map_sqlite_err)?;
        let rows = stmt
            .query_map(rusqlite::params_from_iter(bind_vals), |row| {
                let et_str: String = row.get(8)?;
                let distance: f64 = row.get(13)?;
                let cosine = (1.0 - distance).clamp(-1.0, 1.0);
                Ok(VectorSearchHit {
                    entry_id: row.get(0)?,
                    root_id: row.get(1)?,
                    root_name: row.get(2)?,
                    root_path: row.get(3)?,
                    name: row.get(4)?,
                    relative_path: row.get(5)?,
                    path_bytes: row.get(6)?,
                    extension: row.get(7)?,
                    entry_type: EntryType::from_db(&et_str),
                    size_bytes: row.get(9)?,
                    modified_ts: row.get(10)?,
                    chunk_index: row.get::<_, i64>(11)? as usize,
                    chunk_text: row.get(12)?,
                    cosine_similarity: cosine,
                })
            })
            .map_err(map_sqlite_err)?;

        let mut best_by_entry: HashMap<i64, VectorSearchHit> = HashMap::new();
        for row_res in rows {
            let hit = row_res.map_err(map_sqlite_err)?;
            best_by_entry
                .entry(hit.entry_id)
                .and_modify(|existing| {
                    if hit.cosine_similarity > existing.cosine_similarity {
                        *existing = hit.clone();
                    }
                })
                .or_insert(hit);
        }

        let mut deduped: Vec<VectorSearchHit> = best_by_entry.into_values().collect();
        deduped.sort_by(|a, b| {
            b.cosine_similarity
                .partial_cmp(&a.cosine_similarity)
                .unwrap_or(std::cmp::Ordering::Equal)
                .then_with(|| a.entry_id.cmp(&b.entry_id))
        });
        deduped.truncate(limit);
        Ok(deduped)
    }

    /// Returns aggregate counts of chunks, vectors, embedded files, and pending files.
    pub fn embedding_index_stats(
        &self,
        model_id: &str,
        dimensions: usize,
    ) -> Result<EmbeddingIndexStats, FindoraError> {
        let total_chunks: i64 = self
            .conn
            .query_row("SELECT COUNT(*) FROM chunks", [], |r| r.get(0))
            .map_err(map_sqlite_err)?;
        let total_vectors: i64 = self
            .conn
            .query_row("SELECT COUNT(*) FROM vec_chunks", [], |r| r.get(0))
            .map_err(map_sqlite_err)?;
        let embedded_files: i64 = self
            .conn
            .query_row(
                "SELECT COUNT(*) FROM entry_embedding_state WHERE model_id = ?1 AND dimensions = ?2",
                params![model_id, dimensions as i64],
                |r| r.get(0),
            )
            .map_err(map_sqlite_err)?;
        let pending_files: i64 = self
            .conn
            .query_row(
                "SELECT COUNT(*)
                 FROM entry_contents c
                 JOIN entries e ON e.id = c.entry_id
                 JOIN roots r ON r.id = e.root_id
                 LEFT JOIN entry_embedding_state s ON s.entry_id = e.id
                 WHERE c.status = 'ok'
                   AND c.extracted_text IS NOT NULL
                   AND LENGTH(TRIM(c.extracted_text)) > 0
                   AND r.paused = 0
                   AND (
                       s.entry_id IS NULL
                       OR s.model_id != ?1
                       OR s.dimensions != ?2
                       OR s.content_hash != (CAST(c.source_size AS TEXT) || ':' || COALESCE(CAST(c.source_modified_ts AS TEXT), '0') || ':' || CAST(LENGTH(c.extracted_text) AS TEXT))
                   )",
                params![model_id, dimensions as i64],
                |r| r.get(0),
            )
            .map_err(map_sqlite_err)?;

        Ok(EmbeddingIndexStats {
            total_chunks,
            total_vectors,
            embedded_files,
            pending_files,
        })
    }

    /// Clears all persisted chunks, vectors, and embedding state for clean reindexing.
    pub fn clear_embeddings(&mut self) -> Result<(), FindoraError> {
        let tx = self.conn.transaction().map_err(map_sqlite_err)?;
        tx.execute_batch(
            "DELETE FROM chunks;
             DELETE FROM entry_embedding_state;",
        )
        .map_err(map_sqlite_err)?;
        tx.commit().map_err(map_sqlite_err)?;
        Ok(())
    }

    /// Returns file entries that need structured AST/document parsing for `parser_version`.
    pub fn entries_needing_parsing(
        &self,
        root_id: Option<i64>,
        parser_version: i64,
        limit: usize,
    ) -> Result<Vec<ParseCandidate>, FindoraError> {
        self.entries_needing_parsing_after(root_id, parser_version, 0, limit)
    }

    /// Keyset-paginated (`e.id > after_entry_id`) parse candidate query for O(N) large-root scans.
    pub fn entries_needing_parsing_after(
        &self,
        root_id: Option<i64>,
        parser_version: i64,
        after_entry_id: i64,
        limit: usize,
    ) -> Result<Vec<ParseCandidate>, FindoraError> {
        let mut sql = String::from(
            "SELECT e.id, e.root_id, e.path_bytes, e.name, e.extension, e.size_bytes, e.modified_ts
             FROM entries e
             JOIN roots r ON r.id = e.root_id
             LEFT JOIN entry_parse_state p ON p.entry_id = e.id
             WHERE e.entry_type = 'file'
               AND e.id > ?
               AND r.paused = 0",
        );
        let mut bind_vals: Vec<Value> = vec![Value::Integer(after_entry_id)];
        if let Some(rid) = root_id {
            sql.push_str(" AND e.root_id = ?");
            bind_vals.push(Value::Integer(rid));
        }
        sql.push_str(
            " AND (
                p.entry_id IS NULL
                OR p.parser_version != ?
                OR p.source_hash != (CAST(e.size_bytes AS TEXT) || ':' || COALESCE(CAST(e.modified_ts AS TEXT), '0'))
            )
            ORDER BY e.id ASC
            LIMIT ?",
        );
        bind_vals.push(Value::Integer(parser_version));
        bind_vals.push(Value::Integer(limit as i64));

        let mut stmt = self.conn.prepare(&sql).map_err(map_sqlite_err)?;
        let rows = stmt
            .query_map(rusqlite::params_from_iter(bind_vals), |r| {
                let sz: i64 = r.get(5)?;
                let mt: Option<i64> = r.get(6)?;
                let source_hash = format!("{sz}:{}", mt.unwrap_or(0));
                Ok(ParseCandidate {
                    entry_id: r.get(0)?,
                    root_id: r.get(1)?,
                    path_bytes: r.get(2)?,
                    name: r.get(3)?,
                    extension: r.get(4)?,
                    size_bytes: sz,
                    modified_ts: mt,
                    source_hash,
                })
            })
            .map_err(map_sqlite_err)?;

        rows.collect::<Result<Vec<_>, _>>().map_err(map_sqlite_err)
    }

    /// Transactionally replaces all symbols, relationships, and document sections for `entry_id`.
    #[allow(clippy::too_many_arguments)]
    pub fn replace_entry_structure(
        &mut self,
        entry_id: i64,
        root_id: i64,
        parser_version: i64,
        source_hash: &str,
        status: &str,
        error_message: Option<&str>,
        symbols: &[SymbolInput],
        relationships: &[RelationshipInput],
        sections: &[DocumentSectionInput],
    ) -> Result<bool, FindoraError> {
        let tx = self.conn.transaction().map_err(map_sqlite_err)?;
        let exists: Option<i64> = tx
            .query_row(
                "SELECT id FROM entries WHERE id = ?1 AND root_id = ?2",
                params![entry_id, root_id],
                |r| r.get(0),
            )
            .optional()
            .map_err(map_sqlite_err)?;
        if exists.is_none() {
            return Ok(false);
        }

        tx.execute("DELETE FROM symbols WHERE entry_id = ?1", params![entry_id])
            .map_err(map_sqlite_err)?;
        tx.execute(
            "DELETE FROM symbol_relationships WHERE entry_id = ?1",
            params![entry_id],
        )
        .map_err(map_sqlite_err)?;
        tx.execute(
            "DELETE FROM document_sections WHERE entry_id = ?1",
            params![entry_id],
        )
        .map_err(map_sqlite_err)?;

        if !symbols.is_empty() {
            let mut stmt = tx
                .prepare_cached(
                    "INSERT INTO symbols (
                        entry_id, root_id, name, kind, language, parent_symbol,
                        signature, visibility, doc_comment, start_line, end_line, start_byte, end_byte
                    ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13)",
                )
                .map_err(map_sqlite_err)?;
            for s in symbols {
                stmt.execute(params![
                    entry_id,
                    root_id,
                    s.name,
                    s.kind,
                    s.language,
                    s.parent_symbol,
                    s.signature,
                    s.visibility,
                    s.doc_comment,
                    s.start_line as i64,
                    s.end_line as i64,
                    s.start_byte as i64,
                    s.end_byte as i64,
                ])
                .map_err(map_sqlite_err)?;
            }
        }

        if !relationships.is_empty() {
            let mut stmt = tx
                .prepare_cached(
                    "INSERT INTO symbol_relationships (
                        entry_id, root_id, source_symbol, relationship_kind,
                        target_name, alias, inferred, start_line
                    ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)",
                )
                .map_err(map_sqlite_err)?;
            for rel in relationships {
                stmt.execute(params![
                    entry_id,
                    root_id,
                    rel.source_symbol,
                    rel.relationship_kind,
                    rel.target_name,
                    rel.alias,
                    i64::from(rel.inferred),
                    rel.start_line as i64,
                ])
                .map_err(map_sqlite_err)?;
            }
        }

        if !sections.is_empty() {
            let mut stmt = tx
                .prepare_cached(
                    "INSERT INTO document_sections (
                        entry_id, root_id, heading, heading_level, section_kind,
                        page_number, start_line, end_line, content_preview
                    ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9)",
                )
                .map_err(map_sqlite_err)?;
            for sec in sections {
                stmt.execute(params![
                    entry_id,
                    root_id,
                    sec.heading,
                    sec.heading_level as i64,
                    sec.section_kind,
                    sec.page_number.map(|p| p as i64),
                    sec.start_line.map(|l| l as i64),
                    sec.end_line.map(|l| l as i64),
                    sec.content_preview,
                ])
                .map_err(map_sqlite_err)?;
            }
        }

        tx.execute(
            "INSERT INTO entry_parse_state (
                entry_id, root_id, parser_version, source_hash, status, error_message, parsed_at
            ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)
            ON CONFLICT(entry_id) DO UPDATE SET
                parser_version = excluded.parser_version,
                source_hash = excluded.source_hash,
                status = excluded.status,
                error_message = excluded.error_message,
                parsed_at = excluded.parsed_at",
            params![
                entry_id,
                root_id,
                parser_version,
                source_hash,
                status,
                error_message,
                now_unix_secs(),
            ],
        )
        .map_err(map_sqlite_err)?;

        tx.commit().map_err(map_sqlite_err)?;
        Ok(true)
    }

    /// Searches structured symbols, imports/relationships, and document headings/pages.
    pub fn search_structured(
        &self,
        terms: &[String],
        filters: &SearchFilters,
        limit: usize,
    ) -> Result<Vec<StructuredSearchHit>, FindoraError> {
        if terms.is_empty() {
            return Ok(Vec::new());
        }

        let mut by_entry: HashMap<i64, (u8, StructuredSearchHit)> = HashMap::new();
        let clean_terms: Vec<String> = terms
            .iter()
            .map(|t| t.trim().to_ascii_lowercase())
            .filter(|t| !t.is_empty())
            .collect();
        if clean_terms.is_empty() {
            return Ok(Vec::new());
        }

        // 1. Symbols (exact or substring on name/signature)
        {
            let mut sql = String::from(
                "SELECT e.id, e.root_id, r.display_name, r.path, e.name, e.relative_path, e.path_bytes,
                        e.extension, e.entry_type, e.size_bytes, e.modified_ts,
                        s.name, s.kind, s.language, s.signature, s.start_line, s.end_line
                 FROM symbols s
                 JOIN entries e ON e.id = s.entry_id
                 JOIN roots r ON r.id = e.root_id
                 WHERE 1=1",
            );
            let mut bind_vals: Vec<Value> = Vec::new();
            append_filter_clauses(&mut sql, &mut bind_vals, filters);

            sql.push_str(" AND (");
            for (idx, t) in clean_terms.iter().enumerate() {
                if idx > 0 {
                    sql.push_str(" OR ");
                }
                let pat = format!("%{}%", escape_like(t));
                sql.push_str("(LOWER(s.name) LIKE ? ESCAPE '\\' OR LOWER(COALESCE(s.signature, '')) LIKE ? ESCAPE '\\')");
                bind_vals.push(Value::Text(pat.clone()));
                bind_vals.push(Value::Text(pat));
            }
            sql.push_str(") LIMIT ?");
            bind_vals.push(Value::Integer((limit * 3) as i64));

            let mut stmt = self.conn.prepare(&sql).map_err(map_sqlite_err)?;
            let rows = stmt
                .query_map(rusqlite::params_from_iter(bind_vals), |row| {
                    let et_str: String = row.get(8)?;
                    let sym_name: String = row.get(11)?;
                    let sym_kind: String = row.get(12)?;
                    let lang: String = row.get(13)?;
                    let sig: Option<String> = row.get(14)?;
                    let start_line = row.get::<_, i64>(15)? as usize;
                    let end_line = row.get::<_, i64>(16)? as usize;

                    let exact = clean_terms.iter().any(|t| sym_name.eq_ignore_ascii_case(t));
                    let (hit_kind, prio) = if exact {
                        (StructuredHitKind::SymbolExact, 4u8)
                    } else {
                        (StructuredHitKind::SymbolSignature, 3u8)
                    };
                    let preview = sig
                        .clone()
                        .unwrap_or_else(|| format!("{sym_kind} {sym_name}"));
                    Ok((
                        prio,
                        StructuredSearchHit {
                            entry_id: row.get(0)?,
                            root_id: row.get(1)?,
                            root_name: row.get(2)?,
                            root_path: row.get(3)?,
                            name: row.get(4)?,
                            relative_path: row.get(5)?,
                            path_bytes: row.get(6)?,
                            extension: row.get(7)?,
                            entry_type: EntryType::from_db(&et_str),
                            size_bytes: row.get(9)?,
                            modified_ts: row.get(10)?,
                            hit_kind,
                            info: StructuredMatchInfo {
                                symbol_name: Some(sym_name),
                                symbol_kind: Some(sym_kind),
                                language: Some(lang),
                                signature: sig,
                                start_line: Some(start_line),
                                end_line: Some(end_line),
                                section_heading: None,
                                page_number: None,
                            },
                            preview,
                        },
                    ))
                })
                .map_err(map_sqlite_err)?;

            for r in rows {
                let (prio, hit) = r.map_err(map_sqlite_err)?;
                by_entry
                    .entry(hit.entry_id)
                    .and_modify(|(p, existing)| {
                        if prio > *p {
                            *p = prio;
                            *existing = hit.clone();
                        }
                    })
                    .or_insert((prio, hit));
            }
        }

        // 2. Document sections (headings & page previews)
        {
            let mut sql = String::from(
                "SELECT e.id, e.root_id, r.display_name, r.path, e.name, e.relative_path, e.path_bytes,
                        e.extension, e.entry_type, e.size_bytes, e.modified_ts,
                        d.heading, d.page_number, d.start_line, d.end_line, d.content_preview
                 FROM document_sections d
                 JOIN entries e ON e.id = d.entry_id
                 JOIN roots r ON r.id = e.root_id
                 WHERE d.heading IS NOT NULL",
            );
            let mut bind_vals: Vec<Value> = Vec::new();
            append_filter_clauses(&mut sql, &mut bind_vals, filters);

            sql.push_str(" AND (");
            for (idx, t) in clean_terms.iter().enumerate() {
                if idx > 0 {
                    sql.push_str(" OR ");
                }
                let pat = format!("%{}%", escape_like(t));
                sql.push_str("LOWER(d.heading) LIKE ? ESCAPE '\\'");
                bind_vals.push(Value::Text(pat));
            }
            sql.push_str(") LIMIT ?");
            bind_vals.push(Value::Integer((limit * 2) as i64));

            let mut stmt = self.conn.prepare(&sql).map_err(map_sqlite_err)?;
            let rows = stmt
                .query_map(rusqlite::params_from_iter(bind_vals), |row| {
                    let et_str: String = row.get(8)?;
                    let heading: Option<String> = row.get(11)?;
                    let page_number = row.get::<_, Option<i64>>(12)?.map(|p| p as usize);
                    let start_line = row.get::<_, Option<i64>>(13)?.map(|l| l as usize);
                    let end_line = row.get::<_, Option<i64>>(14)?.map(|l| l as usize);
                    let preview: String = row.get(15)?;
                    Ok((
                        2u8,
                        StructuredSearchHit {
                            entry_id: row.get(0)?,
                            root_id: row.get(1)?,
                            root_name: row.get(2)?,
                            root_path: row.get(3)?,
                            name: row.get(4)?,
                            relative_path: row.get(5)?,
                            path_bytes: row.get(6)?,
                            extension: row.get(7)?,
                            entry_type: EntryType::from_db(&et_str),
                            size_bytes: row.get(9)?,
                            modified_ts: row.get(10)?,
                            hit_kind: StructuredHitKind::DocumentHeading,
                            info: StructuredMatchInfo {
                                symbol_name: None,
                                symbol_kind: None,
                                language: None,
                                signature: None,
                                start_line,
                                end_line,
                                section_heading: heading,
                                page_number,
                            },
                            preview,
                        },
                    ))
                })
                .map_err(map_sqlite_err)?;

            for r in rows {
                let (prio, hit) = r.map_err(map_sqlite_err)?;
                by_entry.entry(hit.entry_id).or_insert((prio, hit));
            }
        }

        // 3. Imports & relationships
        {
            let mut sql = String::from(
                "SELECT e.id, e.root_id, r.display_name, r.path, e.name, e.relative_path, e.path_bytes,
                        e.extension, e.entry_type, e.size_bytes, e.modified_ts,
                        rel.relationship_kind, rel.target_name, rel.start_line
                 FROM symbol_relationships rel
                 JOIN entries e ON e.id = rel.entry_id
                 JOIN roots r ON r.id = e.root_id
                 WHERE rel.relationship_kind IN ('import', 'inherits', 'implements')",
            );
            let mut bind_vals: Vec<Value> = Vec::new();
            append_filter_clauses(&mut sql, &mut bind_vals, filters);

            sql.push_str(" AND (");
            for (idx, t) in clean_terms.iter().enumerate() {
                if idx > 0 {
                    sql.push_str(" OR ");
                }
                let pat = format!("%{}%", escape_like(t));
                sql.push_str("LOWER(rel.target_name) LIKE ? ESCAPE '\\'");
                bind_vals.push(Value::Text(pat));
            }
            sql.push_str(") LIMIT ?");
            bind_vals.push(Value::Integer((limit * 2) as i64));

            let mut stmt = self.conn.prepare(&sql).map_err(map_sqlite_err)?;
            let rows = stmt
                .query_map(rusqlite::params_from_iter(bind_vals), |row| {
                    let et_str: String = row.get(8)?;
                    let rel_kind: String = row.get(11)?;
                    let target: String = row.get(12)?;
                    let line = row.get::<_, i64>(13)? as usize;
                    Ok((
                        1u8,
                        StructuredSearchHit {
                            entry_id: row.get(0)?,
                            root_id: row.get(1)?,
                            root_name: row.get(2)?,
                            root_path: row.get(3)?,
                            name: row.get(4)?,
                            relative_path: row.get(5)?,
                            path_bytes: row.get(6)?,
                            extension: row.get(7)?,
                            entry_type: EntryType::from_db(&et_str),
                            size_bytes: row.get(9)?,
                            modified_ts: row.get(10)?,
                            hit_kind: StructuredHitKind::ImportMatch,
                            info: StructuredMatchInfo {
                                symbol_name: Some(target.clone()),
                                symbol_kind: Some(rel_kind.clone()),
                                language: None,
                                signature: None,
                                start_line: Some(line),
                                end_line: Some(line),
                                section_heading: None,
                                page_number: None,
                            },
                            preview: format!("{rel_kind} {target}"),
                        },
                    ))
                })
                .map_err(map_sqlite_err)?;

            for r in rows {
                let (prio, hit) = r.map_err(map_sqlite_err)?;
                by_entry.entry(hit.entry_id).or_insert((prio, hit));
            }
        }

        let mut results: Vec<StructuredSearchHit> =
            by_entry.into_values().map(|(_, h)| h).collect();
        results.truncate(limit);
        Ok(results)
    }

    /// Returns `(symbol_count, relationship_count, section_count)` for `root_id`.
    pub fn count_structured_for_root(&self, root_id: i64) -> Result<(i64, i64, i64), FindoraError> {
        let sym: i64 = self
            .conn
            .query_row(
                "SELECT COUNT(*) FROM symbols WHERE root_id = ?1",
                params![root_id],
                |r| r.get(0),
            )
            .map_err(map_sqlite_err)?;
        let rel: i64 = self
            .conn
            .query_row(
                "SELECT COUNT(*) FROM symbol_relationships WHERE root_id = ?1",
                params![root_id],
                |r| r.get(0),
            )
            .map_err(map_sqlite_err)?;
        let sec: i64 = self
            .conn
            .query_row(
                "SELECT COUNT(*) FROM document_sections WHERE root_id = ?1",
                params![root_id],
                |r| r.get(0),
            )
            .map_err(map_sqlite_err)?;
        Ok((sym, rel, sec))
    }

    /// Upserts a single entry (file or directory) and updates `entries_fts` transactionally.
    pub fn upsert_single_entry(
        &mut self,
        root_id: i64,
        entry: &DiscoveredEntry,
    ) -> Result<Option<i64>, FindoraError> {
        let tx = self.conn.transaction().map_err(map_sqlite_err)?;
        let exists: Option<i64> = tx
            .query_row(
                "SELECT id FROM roots WHERE id = ?1",
                params![root_id],
                |r| r.get(0),
            )
            .optional()
            .map_err(map_sqlite_err)?;
        if exists.is_none() {
            return Ok(None);
        }

        let scan_gen: i64 = tx
            .query_row(
                "SELECT COALESCE(MAX(scan_gen), 1) FROM entries WHERE root_id = ?1",
                params![root_id],
                |r| r.get(0),
            )
            .map_err(map_sqlite_err)?;

        let entry_id: i64 = tx
            .query_row(
                "INSERT INTO entries (
                    root_id, relative_path, path_bytes, parent_rel_path, name,
                    extension, entry_type, size_bytes, modified_ts, created_ts,
                    inode, device_id, scan_gen
                ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13)
                ON CONFLICT(root_id, relative_path) DO UPDATE SET
                    path_bytes = excluded.path_bytes,
                    parent_rel_path = excluded.parent_rel_path,
                    name = excluded.name,
                    extension = excluded.extension,
                    entry_type = excluded.entry_type,
                    size_bytes = excluded.size_bytes,
                    modified_ts = excluded.modified_ts,
                    created_ts = excluded.created_ts,
                    inode = excluded.inode,
                    device_id = excluded.device_id,
                    scan_gen = excluded.scan_gen
                RETURNING id",
                params![
                    root_id,
                    entry.relative_path,
                    entry.path_bytes,
                    entry.parent_rel_path,
                    entry.name,
                    entry.extension,
                    entry.entry_type.as_str(),
                    entry.size_bytes,
                    entry.modified_ts,
                    entry.created_ts,
                    entry.inode,
                    entry.device_id,
                    scan_gen,
                ],
                |r| r.get(0),
            )
            .map_err(map_sqlite_err)?;

        tx.execute(
            "DELETE FROM entries_fts WHERE rowid = ?1",
            params![entry_id],
        )
        .map_err(map_sqlite_err)?;
        tx.execute(
            "INSERT INTO entries_fts(rowid, name, relative_path, content)
             VALUES (?1, ?2, ?3, COALESCE((SELECT extracted_text FROM entry_contents WHERE entry_id = ?1), ''))",
            params![entry_id, entry.name, entry.relative_path],
        )
        .map_err(map_sqlite_err)?;

        tx.commit().map_err(map_sqlite_err)?;
        Ok(Some(entry_id))
    }

    /// Deletes a single entry by `(root_id, relative_path)` and cascades all derived records.
    pub fn delete_entry_by_rel_path(
        &mut self,
        root_id: i64,
        relative_path: &str,
    ) -> Result<bool, FindoraError> {
        let tx = self.conn.transaction().map_err(map_sqlite_err)?;
        let affected = tx
            .execute(
                "DELETE FROM entries WHERE root_id = ?1 AND relative_path = ?2",
                params![root_id, relative_path],
            )
            .map_err(map_sqlite_err)?;
        tx.commit().map_err(map_sqlite_err)?;
        Ok(affected > 0)
    }

    /// Deletes a directory entry and all descendant entries under `dir_rel_path`.
    pub fn delete_directory_subtree(
        &mut self,
        root_id: i64,
        dir_rel_path: &str,
    ) -> Result<usize, FindoraError> {
        let tx = self.conn.transaction().map_err(map_sqlite_err)?;
        let prefix_pattern = format!("{}/%", escape_like(dir_rel_path));
        let affected = tx
            .execute(
                "DELETE FROM entries WHERE root_id = ?1 AND (relative_path = ?2 OR relative_path LIKE ?3 ESCAPE '\\')",
                params![root_id, dir_rel_path, prefix_pattern],
            )
            .map_err(map_sqlite_err)?;
        tx.commit().map_err(map_sqlite_err)?;
        Ok(affected)
    }

    /// Renames/moves an existing entry within `root_id`, preserving its ID and derived records
    /// while updating path metadata and FTS5 filename/path tokens.
    #[allow(clippy::too_many_arguments)]
    pub fn rename_entry_path(
        &mut self,
        root_id: i64,
        old_rel_path: &str,
        new_rel_path: &str,
        new_path_bytes: &[u8],
        new_parent_rel: &str,
        new_name: &str,
        new_ext: Option<&str>,
    ) -> Result<Option<i64>, FindoraError> {
        let tx = self.conn.transaction().map_err(map_sqlite_err)?;
        let existing_id: Option<i64> = tx
            .query_row(
                "SELECT id FROM entries WHERE root_id = ?1 AND relative_path = ?2",
                params![root_id, old_rel_path],
                |r| r.get(0),
            )
            .optional()
            .map_err(map_sqlite_err)?;

        let Some(entry_id) = existing_id else {
            return Ok(None);
        };

        // Remove any stale target row if overwriting an existing destination path.
        tx.execute(
            "DELETE FROM entries WHERE root_id = ?1 AND relative_path = ?2 AND id != ?3",
            params![root_id, new_rel_path, entry_id],
        )
        .map_err(map_sqlite_err)?;

        tx.execute(
            "UPDATE entries
             SET relative_path = ?1, path_bytes = ?2, parent_rel_path = ?3, name = ?4, extension = ?5
             WHERE id = ?6 AND root_id = ?7",
            params![
                new_rel_path,
                new_path_bytes,
                new_parent_rel,
                new_name,
                new_ext,
                entry_id,
                root_id
            ],
        )
        .map_err(map_sqlite_err)?;

        tx.execute(
            "DELETE FROM entries_fts WHERE rowid = ?1",
            params![entry_id],
        )
        .map_err(map_sqlite_err)?;
        tx.execute(
            "INSERT INTO entries_fts(rowid, name, relative_path, content)
             VALUES (?1, ?2, ?3, COALESCE((SELECT extracted_text FROM entry_contents WHERE entry_id = ?1), ''))",
            params![entry_id, new_name, new_rel_path],
        )
        .map_err(map_sqlite_err)?;

        tx.commit().map_err(map_sqlite_err)?;
        Ok(Some(entry_id))
    }

    /// Recomputes `file_count` and `dir_count` on `roots` from `entries`.
    pub fn refresh_root_counts(&mut self, root_id: i64) -> Result<(), FindoraError> {
        let tx = self.conn.transaction().map_err(map_sqlite_err)?;
        let files: i64 = tx
            .query_row(
                "SELECT COUNT(*) FROM entries WHERE root_id = ?1 AND entry_type = 'file'",
                params![root_id],
                |r| r.get(0),
            )
            .map_err(map_sqlite_err)?;
        let dirs: i64 = tx
            .query_row(
                "SELECT COUNT(*) FROM entries WHERE root_id = ?1 AND entry_type = 'dir'",
                params![root_id],
                |r| r.get(0),
            )
            .map_err(map_sqlite_err)?;
        tx.execute(
            "UPDATE roots SET file_count = ?1, dir_count = ?2 WHERE id = ?3",
            params![files, dirs, root_id],
        )
        .map_err(map_sqlite_err)?;
        tx.commit().map_err(map_sqlite_err)?;
        Ok(())
    }

    /// Marks `root_id` as needing reconciliation (e.g. after overflow or watcher restart).
    pub fn mark_root_sync_issue(
        &mut self,
        root_id: i64,
        needs_reconcile: bool,
        overflow_increment: i64,
        last_error: Option<&str>,
    ) -> Result<(), FindoraError> {
        self.conn
            .execute(
                "INSERT INTO root_sync_state (root_id, needs_reconcile, overflow_count, last_error)
                 VALUES (?1, ?2, ?3, ?4)
                 ON CONFLICT(root_id) DO UPDATE SET
                     needs_reconcile = excluded.needs_reconcile,
                     overflow_count = root_sync_state.overflow_count + excluded.overflow_count,
                     last_error = excluded.last_error",
                params![
                    root_id,
                    i64::from(needs_reconcile),
                    overflow_increment,
                    last_error
                ],
            )
            .map_err(map_sqlite_err)?;
        Ok(())
    }

    /// Records a successful incremental sync or full reconciliation timestamp for `root_id`.
    pub fn record_root_sync(
        &mut self,
        root_id: i64,
        is_reconcile: bool,
    ) -> Result<(), FindoraError> {
        let now = now_unix_secs();
        if is_reconcile {
            self.conn
                .execute(
                    "INSERT INTO root_sync_state (root_id, last_sync_at, last_reconcile_at, needs_reconcile, last_error)
                     VALUES (?1, ?2, ?2, 0, NULL)
                     ON CONFLICT(root_id) DO UPDATE SET
                         last_sync_at = excluded.last_sync_at,
                         last_reconcile_at = excluded.last_reconcile_at,
                         needs_reconcile = 0,
                         last_error = NULL",
                    params![root_id, now],
                )
                .map_err(map_sqlite_err)?;
        } else {
            self.conn
                .execute(
                    "INSERT INTO root_sync_state (root_id, last_sync_at, last_error)
                     VALUES (?1, ?2, NULL)
                     ON CONFLICT(root_id) DO UPDATE SET
                         last_sync_at = excluded.last_sync_at,
                         last_error = NULL",
                    params![root_id, now],
                )
                .map_err(map_sqlite_err)?;
        }
        Ok(())
    }

    /// Returns `(last_sync_at, last_reconcile_at, needs_reconcile, overflow_count, last_error)`.
    pub fn get_root_sync_state(&self, root_id: i64) -> Result<RootSyncStateRow, FindoraError> {
        let row = self
            .conn
            .query_row(
                "SELECT last_sync_at, last_reconcile_at, needs_reconcile, overflow_count, last_error
                 FROM root_sync_state WHERE root_id = ?1",
                params![root_id],
                |r| {
                    Ok((
                        r.get::<_, Option<i64>>(0)?,
                        r.get::<_, Option<i64>>(1)?,
                        r.get::<_, i64>(2)? != 0,
                        r.get::<_, i64>(3)?,
                        r.get::<_, Option<String>>(4)?,
                    ))
                },
            )
            .optional()
            .map_err(map_sqlite_err)?;

        Ok(row.unwrap_or((None, None, true, 0, None)))
    }

    fn count_query(&self, sql: &str) -> Result<i64, FindoraError> {
        self.conn
            .query_row(sql, [], |r| r.get(0))
            .map_err(map_sqlite_err)
    }

    /// Checks SQLite `PRAGMA integrity_check` and cross-table index consistency.
    pub fn verify_consistency(&self) -> Result<ConsistencyReport, FindoraError> {
        let integrity: String = self
            .conn
            .query_row("PRAGMA integrity_check(1)", [], |r| r.get(0))
            .map_err(map_sqlite_err)?;

        Ok(ConsistencyReport {
            sqlite_integrity_ok: integrity.eq_ignore_ascii_case("ok"),
            orphaned_contents: self.count_query(
                "SELECT COUNT(*) FROM entry_contents WHERE entry_id NOT IN (SELECT id FROM entries)",
            )?,
            orphaned_fts: self.count_query(
                "SELECT COUNT(*) FROM entries_fts WHERE rowid NOT IN (SELECT id FROM entries)",
            )?,
            missing_fts: self.count_query(
                "SELECT COUNT(*) FROM entries WHERE id NOT IN (SELECT rowid FROM entries_fts)",
            )?,
            orphaned_chunks: self.count_query(
                "SELECT COUNT(*) FROM chunks WHERE entry_id NOT IN (SELECT id FROM entries)",
            )?,
            orphaned_vectors: self.count_query(
                "SELECT COUNT(*) FROM vec_chunks WHERE rowid NOT IN (SELECT id FROM chunks)",
            )?,
            orphaned_symbols: self.count_query(
                "SELECT COUNT(*) FROM symbols WHERE entry_id NOT IN (SELECT id FROM entries)",
            )?,
            orphaned_relationships: self.count_query(
                "SELECT COUNT(*) FROM symbol_relationships WHERE entry_id NOT IN (SELECT id FROM entries)",
            )?,
            orphaned_sections: self.count_query(
                "SELECT COUNT(*) FROM document_sections WHERE entry_id NOT IN (SELECT id FROM entries)",
            )?,
            stale_sync_states: self.count_query(
                "SELECT COUNT(*) FROM root_sync_state WHERE root_id NOT IN (SELECT id FROM roots)",
            )?,
        })
    }

    /// Safely repairs any orphaned index rows or stale FTS5 rows without touching user files.
    pub fn repair_consistency(&mut self) -> Result<ConsistencyReport, FindoraError> {
        let before = self.verify_consistency()?;
        if before.is_clean() {
            return Ok(before);
        }

        let tx = self.conn.transaction().map_err(map_sqlite_err)?;
        tx.execute_batch(
            "DELETE FROM entry_contents WHERE entry_id NOT IN (SELECT id FROM entries);
             DELETE FROM vec_chunks WHERE rowid NOT IN (SELECT id FROM chunks);
             DELETE FROM chunks WHERE entry_id NOT IN (SELECT id FROM entries);
             DELETE FROM vec_chunks WHERE rowid NOT IN (SELECT id FROM chunks);
             DELETE FROM symbols WHERE entry_id NOT IN (SELECT id FROM entries);
             DELETE FROM symbol_relationships WHERE entry_id NOT IN (SELECT id FROM entries);
             DELETE FROM document_sections WHERE entry_id NOT IN (SELECT id FROM entries);
             DELETE FROM root_sync_state WHERE root_id NOT IN (SELECT id FROM roots);",
        )
        .map_err(map_sqlite_err)?;

        if before.orphaned_fts > 0 || before.missing_fts > 0 {
            tx.execute_batch(
                "DELETE FROM entries_fts;
                 INSERT INTO entries_fts(rowid, name, relative_path, content)
                 SELECT e.id, e.name, e.relative_path, COALESCE(ec.extracted_text, '')
                 FROM entries e
                 LEFT JOIN entry_contents ec ON ec.entry_id = e.id;",
            )
            .map_err(map_sqlite_err)?;
        }
        tx.commit().map_err(map_sqlite_err)?;

        self.verify_consistency()
    }

    /// Returns the currently tracked `(model_id, dimensions, sha256)` for `vec_chunks`, if any.
    pub fn active_vector_model(
        &self,
    ) -> Result<Option<(String, usize, Option<String>)>, FindoraError> {
        self.conn
            .query_row(
                "SELECT model_id, dimensions, sha256 FROM embedding_model_metadata WHERE id = 1",
                [],
                |r| {
                    Ok((
                        r.get::<_, String>(0)?,
                        r.get::<_, i64>(1)? as usize,
                        r.get::<_, Option<String>>(2)?,
                    ))
                },
            )
            .optional()
            .map_err(map_sqlite_err)
    }

    /// Safely switches the vector index to `(model_id, dimensions, sha256)`.
    /// If model identity or dimensions changed, clears incompatible chunks/vectors and recreates
    /// `vec_chunks` with `float[dimensions]`, preserving all file metadata, FTS5, and symbols.
    /// Returns `true` if existing embeddings were reset for re-embedding.
    pub fn switch_embedding_model(
        &mut self,
        model_id: &str,
        dimensions: usize,
        sha256: Option<&str>,
    ) -> Result<bool, FindoraError> {
        if !(64..=4096).contains(&dimensions) {
            return Err(FindoraError::InvalidConfig(format!(
                "invalid embedding dimensions {dimensions}; expected 64..=4096"
            )));
        }

        let current = self.active_vector_model()?;
        let same_model = match &current {
            Some((cur_id, cur_dims, cur_sha)) => {
                cur_id == model_id
                    && *cur_dims == dimensions
                    && (sha256.is_none() || cur_sha.as_deref() == sha256)
            }
            None => dimensions == DEFAULT_MODEL_DIMS,
        };

        let tx = self.conn.transaction().map_err(map_sqlite_err)?;
        let mut reset = false;
        if !same_model {
            tx.execute_batch(
                "DROP TRIGGER IF EXISTS trg_chunks_vec_delete;
                 DROP TABLE IF EXISTS vec_chunks;
                 DELETE FROM chunks;
                 DELETE FROM entry_embedding_state;",
            )
            .map_err(map_sqlite_err)?;

            let create_vec = format!(
                "CREATE VIRTUAL TABLE vec_chunks USING vec0(
                    embedding float[{dimensions}] distance_metric=cosine
                );
                CREATE TRIGGER trg_chunks_vec_delete AFTER DELETE ON chunks BEGIN
                    DELETE FROM vec_chunks WHERE rowid = OLD.id;
                END;"
            );
            tx.execute_batch(&create_vec).map_err(map_sqlite_err)?;
            reset = true;
        }

        tx.execute(
            "INSERT INTO embedding_model_metadata (id, model_id, dimensions, sha256, updated_at)
             VALUES (1, ?1, ?2, ?3, ?4)
             ON CONFLICT(id) DO UPDATE SET
               model_id = excluded.model_id,
               dimensions = excluded.dimensions,
               sha256 = excluded.sha256,
               updated_at = excluded.updated_at",
            params![model_id, dimensions as i64, sha256, now_unix_secs()],
        )
        .map_err(map_sqlite_err)?;
        tx.commit().map_err(map_sqlite_err)?;
        Ok(reset)
    }

    /// Transactionally replaces structured AST/document parse results for a batch of entries.
    pub fn replace_entry_structures_batch(
        &mut self,
        items: &[ParseBatchItem],
    ) -> Result<usize, FindoraError> {
        if items.is_empty() {
            return Ok(0);
        }
        let tx = self.conn.transaction().map_err(map_sqlite_err)?;
        let now = now_unix_secs();
        let mut stored = 0usize;
        {
            let mut exists_stmt = tx
                .prepare_cached("SELECT id FROM entries WHERE id = ?1 AND root_id = ?2")
                .map_err(map_sqlite_err)?;
            let mut del_sym = tx
                .prepare_cached("DELETE FROM symbols WHERE entry_id = ?1")
                .map_err(map_sqlite_err)?;
            let mut del_rel = tx
                .prepare_cached("DELETE FROM symbol_relationships WHERE entry_id = ?1")
                .map_err(map_sqlite_err)?;
            let mut del_sec = tx
                .prepare_cached("DELETE FROM document_sections WHERE entry_id = ?1")
                .map_err(map_sqlite_err)?;
            let mut ins_sym = tx
                .prepare_cached(
                    "INSERT INTO symbols (
                        entry_id, root_id, name, kind, language, parent_symbol,
                        signature, visibility, doc_comment, start_line, end_line, start_byte, end_byte
                    ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13)",
                )
                .map_err(map_sqlite_err)?;
            let mut ins_rel = tx
                .prepare_cached(
                    "INSERT INTO symbol_relationships (
                        entry_id, root_id, source_symbol, relationship_kind,
                        target_name, alias, inferred, start_line
                    ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)",
                )
                .map_err(map_sqlite_err)?;
            let mut ins_sec = tx
                .prepare_cached(
                    "INSERT INTO document_sections (
                        entry_id, root_id, heading, heading_level, section_kind,
                        page_number, start_line, end_line, content_preview
                    ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9)",
                )
                .map_err(map_sqlite_err)?;
            let mut up_state = tx
                .prepare_cached(
                    "INSERT INTO entry_parse_state (
                        entry_id, root_id, parser_version, source_hash, status, error_message, parsed_at
                    ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)
                    ON CONFLICT(entry_id) DO UPDATE SET
                        parser_version = excluded.parser_version,
                        source_hash = excluded.source_hash,
                        status = excluded.status,
                        error_message = excluded.error_message,
                        parsed_at = excluded.parsed_at",
                )
                .map_err(map_sqlite_err)?;

            for item in items {
                let exists: Option<i64> = exists_stmt
                    .query_row(params![item.entry_id, item.root_id], |r| r.get(0))
                    .optional()
                    .map_err(map_sqlite_err)?;
                if exists.is_none() {
                    continue;
                }
                del_sym
                    .execute(params![item.entry_id])
                    .map_err(map_sqlite_err)?;
                del_rel
                    .execute(params![item.entry_id])
                    .map_err(map_sqlite_err)?;
                del_sec
                    .execute(params![item.entry_id])
                    .map_err(map_sqlite_err)?;

                for s in &item.symbols {
                    ins_sym
                        .execute(params![
                            item.entry_id,
                            item.root_id,
                            s.name,
                            s.kind,
                            s.language,
                            s.parent_symbol,
                            s.signature,
                            s.visibility,
                            s.doc_comment,
                            s.start_line as i64,
                            s.end_line as i64,
                            s.start_byte as i64,
                            s.end_byte as i64,
                        ])
                        .map_err(map_sqlite_err)?;
                }
                for rel in &item.relationships {
                    ins_rel
                        .execute(params![
                            item.entry_id,
                            item.root_id,
                            rel.source_symbol,
                            rel.relationship_kind,
                            rel.target_name,
                            rel.alias,
                            i64::from(rel.inferred),
                            rel.start_line as i64,
                        ])
                        .map_err(map_sqlite_err)?;
                }
                for sec in &item.sections {
                    ins_sec
                        .execute(params![
                            item.entry_id,
                            item.root_id,
                            sec.heading,
                            sec.heading_level as i64,
                            sec.section_kind,
                            sec.page_number.map(|p| p as i64),
                            sec.start_line.map(|l| l as i64),
                            sec.end_line.map(|l| l as i64),
                            sec.content_preview,
                        ])
                        .map_err(map_sqlite_err)?;
                }
                up_state
                    .execute(params![
                        item.entry_id,
                        item.root_id,
                        item.parser_version,
                        item.source_hash,
                        item.status,
                        item.error_message,
                        now,
                    ])
                    .map_err(map_sqlite_err)?;
                stored += 1;
            }
        }
        tx.commit().map_err(map_sqlite_err)?;
        Ok(stored)
    }

    /// Looks up cached embedding vectors for `(text_hashes, cache_key)`.
    pub fn lookup_embedding_cache_batch(
        &self,
        text_hashes: &[&str],
        cache_key: &str,
        expected_dims: usize,
    ) -> Result<HashMap<String, Vec<f32>>, FindoraError> {
        let mut found = HashMap::new();
        if text_hashes.is_empty() {
            return Ok(found);
        }
        let mut stmt = self
            .conn
            .prepare_cached(
                "SELECT dimensions, vector_blob
                 FROM embedding_cache
                 WHERE text_hash = ?1 AND cache_key = ?2",
            )
            .map_err(map_sqlite_err)?;
        for &th in text_hashes {
            if found.contains_key(th) {
                self.embedding_hits.fetch_add(1, Ordering::Relaxed);
                continue;
            }
            let row: Option<(i64, Vec<u8>)> = stmt
                .query_row(params![th, cache_key], |r| Ok((r.get(0)?, r.get(1)?)))
                .optional()
                .map_err(map_sqlite_err)?;
            if let Some((dims, blob)) = row
                && dims as usize == expected_dims
                && blob.len() == expected_dims * std::mem::size_of::<f32>()
            {
                let vec: Vec<f32> = blob
                    .chunks_exact(4)
                    .map(|c| f32::from_le_bytes([c[0], c[1], c[2], c[3]]))
                    .collect();
                found.insert(th.to_string(), vec);
                self.embedding_hits.fetch_add(1, Ordering::Relaxed);
            } else {
                self.embedding_misses.fetch_add(1, Ordering::Relaxed);
            }
        }
        Ok(found)
    }

    /// Stores computed chunk embeddings in `embedding_cache` keyed by `(text_hash, cache_key)`.
    pub fn store_embedding_cache_batch(
        &mut self,
        entries: &[(&str, &[f32])],
        cache_key: &str,
        dimensions: usize,
    ) -> Result<(), FindoraError> {
        if entries.is_empty() {
            return Ok(());
        }
        let tx = self.conn.transaction().map_err(map_sqlite_err)?;
        let now = now_unix_secs();
        {
            let mut stmt = tx
                .prepare_cached(
                    "INSERT INTO embedding_cache (text_hash, cache_key, dimensions, vector_blob, last_accessed_at)
                     VALUES (?1, ?2, ?3, ?4, ?5)
                     ON CONFLICT(text_hash, cache_key) DO UPDATE SET
                         last_accessed_at = excluded.last_accessed_at",
                )
                .map_err(map_sqlite_err)?;
            for &(th, vec) in entries {
                if vec.len() != dimensions {
                    continue;
                }
                stmt.execute(params![
                    th,
                    cache_key,
                    dimensions as i64,
                    vec.as_bytes(),
                    now
                ])
                .map_err(map_sqlite_err)?;
            }
        }
        tx.commit().map_err(map_sqlite_err)?;
        Ok(())
    }

    /// Enforces bounded LRU eviction on `extraction_cache` and `embedding_cache`.
    pub fn prune_caches(
        &mut self,
        max_extraction_rows: i64,
        max_embedding_rows: i64,
    ) -> Result<(usize, usize), FindoraError> {
        let tx = self.conn.transaction().map_err(map_sqlite_err)?;
        let ext_count: i64 = tx
            .query_row("SELECT COUNT(*) FROM extraction_cache", [], |r| r.get(0))
            .unwrap_or(0);
        let mut ext_deleted = 0usize;
        if ext_count > max_extraction_rows {
            let excess = ext_count - max_extraction_rows;
            ext_deleted = tx
                .execute(
                    "DELETE FROM extraction_cache WHERE rowid IN (
                        SELECT rowid FROM extraction_cache ORDER BY last_accessed_at ASC LIMIT ?1
                    )",
                    params![excess],
                )
                .map_err(map_sqlite_err)?;
        }

        let emb_count: i64 = tx
            .query_row("SELECT COUNT(*) FROM embedding_cache", [], |r| r.get(0))
            .unwrap_or(0);
        let mut emb_deleted = 0usize;
        if emb_count > max_embedding_rows {
            let excess = emb_count - max_embedding_rows;
            emb_deleted = tx
                .execute(
                    "DELETE FROM embedding_cache WHERE rowid IN (
                        SELECT rowid FROM embedding_cache ORDER BY last_accessed_at ASC LIMIT ?1
                    )",
                    params![excess],
                )
                .map_err(map_sqlite_err)?;
        }
        tx.commit().map_err(map_sqlite_err)?;
        Ok((ext_deleted, emb_deleted))
    }

    /// Returns persistent and in-flight cache hit/miss and size statistics.
    pub fn cache_stats(&self) -> Result<CacheStats, FindoraError> {
        let (ext_rows, ext_bytes): (i64, i64) = self
            .conn
            .query_row(
                "SELECT COUNT(*), COALESCE(SUM(byte_size), 0) FROM extraction_cache",
                [],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .unwrap_or((0, 0));
        let (emb_rows, emb_bytes): (i64, i64) = self
            .conn
            .query_row(
                "SELECT COUNT(*), COALESCE(SUM(LENGTH(vector_blob)), 0) FROM embedding_cache",
                [],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .unwrap_or((0, 0));

        Ok(CacheStats {
            metadata_hits: self.metadata_hits.load(Ordering::Relaxed),
            metadata_misses: self.metadata_misses.load(Ordering::Relaxed),
            extraction_hits: self.extraction_hits.load(Ordering::Relaxed),
            extraction_misses: self.extraction_misses.load(Ordering::Relaxed),
            embedding_hits: self.embedding_hits.load(Ordering::Relaxed),
            embedding_misses: self.embedding_misses.load(Ordering::Relaxed),
            query_hits: 0,
            query_misses: 0,
            query_evictions: 0,
            extraction_cache_rows: ext_rows,
            extraction_cache_bytes: ext_bytes,
            embedding_cache_rows: emb_rows,
            embedding_cache_bytes: emb_bytes,
            query_cache_entries: 0,
            index_generation: 0,
        })
    }
}

fn escape_like(input: &str) -> String {
    let mut out = String::with_capacity(input.len());
    for ch in input.chars() {
        match ch {
            '\\' | '%' | '_' => {
                out.push('\\');
                out.push(ch);
            }
            _ => out.push(ch),
        }
    }
    out
}

fn append_filter_clauses(sql: &mut String, bind_vals: &mut Vec<Value>, filters: &SearchFilters) {
    if let Some(root_id) = filters.root_id {
        sql.push_str(" AND e.root_id = ?");
        bind_vals.push(Value::Integer(root_id));
    }
    if let Some(ref ext) = filters.extension {
        let clean = ext.trim().trim_start_matches('.').to_ascii_lowercase();
        if !clean.is_empty() {
            sql.push_str(" AND LOWER(e.extension) = ?");
            bind_vals.push(Value::Text(clean));
        }
    }
    if let Some(et) = filters.entry_type {
        sql.push_str(" AND e.entry_type = ?");
        bind_vals.push(Value::Text(et.as_str().to_string()));
    }
    if let Some(min_sz) = filters.min_size_bytes {
        sql.push_str(" AND e.size_bytes >= ?");
        bind_vals.push(Value::Integer(min_sz));
    }
    if let Some(max_sz) = filters.max_size_bytes {
        sql.push_str(" AND e.size_bytes <= ?");
        bind_vals.push(Value::Integer(max_sz));
    }
    if let Some(after_ts) = filters.modified_after_ts {
        sql.push_str(" AND e.modified_ts >= ?");
        bind_vals.push(Value::Integer(after_ts));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample_entry(rel: &str, name: &str, entry_type: EntryType) -> DiscoveredEntry {
        DiscoveredEntry {
            relative_path: rel.to_string(),
            path_bytes: rel.as_bytes().to_vec(),
            parent_rel_path: String::new(),
            name: name.to_string(),
            extension: Path::new(name)
                .extension()
                .map(|e| e.to_string_lossy().into_owned()),
            entry_type,
            size_bytes: 128,
            modified_ts: Some(1_700_000_000),
            created_ts: None,
            inode: Some(42),
            device_id: Some(1),
        }
    }

    #[test]
    fn migrations_and_root_lifecycle_persist_across_reopen() {
        let dir = std::env::temp_dir().join("findora_storage_test_reopen_v2");
        let _ = std::fs::remove_dir_all(&dir);
        let db_path = dir.join("test.db");

        let root_id = {
            let mut db = Storage::open(&db_path).expect("open db");
            assert_eq!(db.schema_version().expect("version"), 7);

            let root = db
                .add_root("/tmp/project_a", b"/tmp/project_a", "project_a")
                .expect("add root");
            assert!(
                db.add_root("/tmp/project_a", b"/tmp/project_a", "project_a")
                    .is_err()
            );

            let handle = db.begin_scan(root.id).expect("begin scan");
            let entries = vec![sample_entry("src/main.rs", "main.rs", EntryType::File)];
            assert!(
                db.upsert_entries_batch(root.id, handle.scan_gen, &entries)
                    .expect("upsert")
            );
            db.finish_scan(root.id, handle, RootStatus::Completed, 1, 0, 0, None)
                .expect("finish scan");
            root.id
        };

        let mut db2 = Storage::open(&db_path).expect("reopen db");
        let roots = db2.list_roots().expect("list roots");
        assert_eq!(roots.len(), 1);
        assert_eq!(roots[0].file_count, 1);
        assert_eq!(roots[0].status, RootStatus::Completed);
        assert_eq!(db2.count_entries_for_root(root_id).expect("count"), 1);

        let paused = db2.set_root_paused(root_id, true).expect("pause");
        assert!(paused.paused);
        assert!(db2.begin_scan(root_id).is_err());

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn fts5_lifecycle_snippet_and_root_removal_isolation() {
        let mut db = Storage::open_in_memory().expect("open in-memory");
        let r1 = db.add_root("/tmp/r1", b"/tmp/r1", "r1").expect("r1");
        let r2 = db.add_root("/tmp/r2", b"/tmp/r2", "r2").expect("r2");

        let h1 = db.begin_scan(r1.id).expect("h1");
        db.upsert_entries_batch(
            r1.id,
            h1.scan_gen,
            &[sample_entry("notes.md", "notes.md", EntryType::File)],
        )
        .expect("u1");
        db.finish_scan(r1.id, h1, RootStatus::Completed, 1, 0, 0, None)
            .expect("f1");

        let c1 = db
            .entries_needing_extraction(r1.id, 10)
            .expect("candidates");
        assert_eq!(c1.len(), 1);
        db.store_extraction_result(
            c1[0].entry_id,
            r1.id,
            ExtractionStatus::Ok,
            Some("Supabase authentication row level security policies"),
            128,
            Some(1_700_000_000),
            None,
        )
        .expect("store content");

        // Re-querying needing extraction should now be empty (up to date)
        assert!(
            db.entries_needing_extraction(r1.id, 10)
                .expect("none left")
                .is_empty()
        );

        let h2 = db.begin_scan(r2.id).expect("h2");
        db.upsert_entries_batch(
            r2.id,
            h2.scan_gen,
            &[sample_entry("b.txt", "b.txt", EntryType::File)],
        )
        .expect("u2");
        db.finish_scan(r2.id, h2, RootStatus::Completed, 1, 0, 0, None)
            .expect("f2");
        let c2 = db.entries_needing_extraction(r2.id, 10).expect("c2");
        db.store_extraction_result(
            c2[0].entry_id,
            r2.id,
            ExtractionStatus::Ok,
            Some("Supabase database notes in root 2"),
            128,
            Some(1_700_000_000),
            None,
        )
        .expect("store r2");

        let hits = db
            .search_fts(
                "\"supabase\" AND \"authentication\"",
                &SearchFilters::default(),
                10,
            )
            .expect("fts search");
        assert_eq!(hits.len(), 1);
        assert_eq!(hits[0].name, "notes.md");
        assert!(hits[0].snippet.is_some());

        // Removing r1 must also delete its FTS5 row while keeping r2 intact
        db.remove_root(r1.id).expect("remove r1");
        let hits_after = db
            .search_fts("\"supabase\"", &SearchFilters::default(), 10)
            .expect("fts after remove");
        assert_eq!(hits_after.len(), 1);
        assert_eq!(hits_after[0].root_id, r2.id);
    }

    #[test]
    fn failed_scan_does_not_prune_previous_completed_entries() {
        let mut db = Storage::open_in_memory().expect("open in-memory");
        let r1 = db.add_root("/tmp/r1", b"/tmp/r1", "r1").expect("r1");

        let h1 = db.begin_scan(r1.id).expect("h1");
        db.upsert_entries_batch(
            r1.id,
            h1.scan_gen,
            &[sample_entry("keep.txt", "keep.txt", EntryType::File)],
        )
        .expect("u1");
        db.finish_scan(r1.id, h1, RootStatus::Completed, 1, 0, 0, None)
            .expect("f1");

        let h2 = db.begin_scan(r1.id).expect("h2");
        db.finish_scan(r1.id, h2, RootStatus::Failed, 0, 0, 1, Some("interrupted"))
            .expect("f2");

        assert_eq!(db.count_entries_for_root(r1.id).expect("still 1"), 1);
    }

    #[test]
    fn vector_chunks_knn_persistence_and_cascade_cleanup() {
        let dir = std::env::temp_dir().join("findora_storage_vec_v3_test");
        let _ = std::fs::remove_dir_all(&dir);
        let db_path = dir.join("vec.db");

        let mut v1 = vec![0.0f32; DEFAULT_MODEL_DIMS];
        v1[0] = 1.0;
        let mut v2 = vec![0.0f32; DEFAULT_MODEL_DIMS];
        v2[1] = 1.0;

        let (r1_id, r2_id) = {
            let mut db = Storage::open(&db_path).expect("open db");
            let r1 = db.add_root("/tmp/r1", b"/tmp/r1", "r1").expect("r1");
            let r2 = db.add_root("/tmp/r2", b"/tmp/r2", "r2").expect("r2");

            for (r_id, name, vec) in [(r1.id, "alpha.md", &v1), (r2.id, "beta.md", &v2)] {
                let h = db.begin_scan(r_id).expect("scan");
                db.upsert_entries_batch(
                    r_id,
                    h.scan_gen,
                    &[sample_entry(name, name, EntryType::File)],
                )
                .expect("upsert");
                db.finish_scan(r_id, h, RootStatus::Completed, 1, 0, 0, None)
                    .expect("finish");
                let cands = db.entries_needing_extraction(r_id, 5).expect("cands");
                db.store_extraction_result(
                    cands[0].entry_id,
                    r_id,
                    ExtractionStatus::Ok,
                    Some("sample chunk text"),
                    128,
                    Some(1_700_000_000),
                    None,
                )
                .expect("store");
                let emb_cands = db
                    .entries_needing_embedding(Some(r_id), "bge-small", DEFAULT_MODEL_DIMS, 5)
                    .expect("emb cands");
                assert_eq!(emb_cands.len(), 1);
                db.replace_entry_chunks_and_vectors(
                    emb_cands[0].entry_id,
                    r_id,
                    &emb_cands[0].content_hash,
                    "bge-small",
                    DEFAULT_MODEL_DIMS,
                    &[ChunkVectorInput {
                        chunk_index: 0,
                        start_char: 0,
                        end_char: 17,
                        text_hash: "h0".to_string(),
                        content_text: "sample chunk text".to_string(),
                        embedding: vec.clone(),
                    }],
                )
                .expect("insert vec");
            }

            // Dimension mismatch must be rejected
            assert!(
                db.search_vector_knn(&[1.0, 2.0], &SearchFilters::default(), "bge-small", 5)
                    .is_err()
            );

            (r1.id, r2.id)
        };

        // Reopen database and query KNN
        let mut db2 = Storage::open(&db_path).expect("reopen");
        let stats = db2
            .embedding_index_stats("bge-small", DEFAULT_MODEL_DIMS)
            .expect("stats");
        assert_eq!(stats.total_chunks, 2);
        assert_eq!(stats.total_vectors, 2);
        assert_eq!(stats.pending_files, 0);

        let hits = db2
            .search_vector_knn(&v1, &SearchFilters::default(), "bge-small", 5)
            .expect("knn");
        assert_eq!(hits.len(), 2);
        assert_eq!(hits[0].name, "alpha.md");
        assert!(hits[0].cosine_similarity > 0.99);

        // Removing r1 must cascade-delete its chunk and vector while keeping r2
        db2.remove_root(r1_id).expect("remove r1");
        let stats_after = db2
            .embedding_index_stats("bge-small", DEFAULT_MODEL_DIMS)
            .expect("stats after");
        assert_eq!(stats_after.total_chunks, 1);
        assert_eq!(stats_after.total_vectors, 1);
        let hits_after = db2
            .search_vector_knn(&v1, &SearchFilters::default(), "bge-small", 5)
            .expect("knn after");
        assert_eq!(hits_after.len(), 1);
        assert_eq!(hits_after[0].root_id, r2_id);

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn structured_symbols_relationships_sections_and_cascade_cleanup() {
        let mut db = Storage::open_in_memory().expect("open");
        let r1 = db.add_root("/tmp/r1", b"/tmp/r1", "r1").expect("r1");
        let h = db.begin_scan(r1.id).expect("scan");
        db.upsert_entries_batch(
            r1.id,
            h.scan_gen,
            &[sample_entry("auth.rs", "auth.rs", EntryType::File)],
        )
        .expect("upsert");
        db.finish_scan(r1.id, h, RootStatus::Completed, 1, 0, 0, None)
            .expect("finish");

        let parse_cands = db
            .entries_needing_parsing(Some(r1.id), 1, 10)
            .expect("cands");
        assert_eq!(parse_cands.len(), 1);
        let entry_id = parse_cands[0].entry_id;

        db.replace_entry_structure(
            entry_id,
            r1.id,
            1,
            &parse_cands[0].source_hash,
            "ok",
            None,
            &[SymbolInput {
                name: "authenticate".to_string(),
                kind: "function".to_string(),
                language: "rust".to_string(),
                parent_symbol: None,
                signature: Some("pub fn authenticate(token: &str) -> bool".to_string()),
                visibility: Some("pub".to_string()),
                doc_comment: None,
                start_line: 3,
                end_line: 10,
                start_byte: 20,
                end_byte: 120,
            }],
            &[RelationshipInput {
                source_symbol: None,
                relationship_kind: "import".to_string(),
                target_name: "supabase_auth".to_string(),
                alias: None,
                inferred: false,
                start_line: 1,
            }],
            &[DocumentSectionInput {
                heading: Some("Authentication Flow".to_string()),
                heading_level: 1,
                section_kind: "heading".to_string(),
                page_number: None,
                start_line: Some(1),
                end_line: Some(10),
                content_preview: "Token verification".to_string(),
            }],
        )
        .expect("replace");

        // Second query with same hash & parser_version must skip unchanged file
        assert!(
            db.entries_needing_parsing(Some(r1.id), 1, 10)
                .expect("skip")
                .is_empty()
        );

        let sym_hits = db
            .search_structured(&["authenticate".to_string()], &SearchFilters::default(), 10)
            .expect("sym search");
        assert_eq!(sym_hits.len(), 1);
        assert_eq!(sym_hits[0].hit_kind, StructuredHitKind::SymbolExact);

        let imp_hits = db
            .search_structured(&["supabase".to_string()], &SearchFilters::default(), 10)
            .expect("imp search");
        assert_eq!(imp_hits.len(), 1);
        assert_eq!(imp_hits[0].hit_kind, StructuredHitKind::ImportMatch);

        assert_eq!(
            db.count_structured_for_root(r1.id).expect("counts"),
            (1, 1, 1)
        );
        db.remove_root(r1.id).expect("remove r1");
        assert_eq!(
            db.count_structured_for_root(r1.id).expect("cleared"),
            (0, 0, 0)
        );
    }

    #[test]
    fn incremental_upsert_rename_subtree_delete_and_sync_state() {
        let mut db = Storage::open_in_memory().expect("open");
        let r1 = db.add_root("/tmp/r1", b"/tmp/r1", "r1").expect("r1");

        let e1 = sample_entry("src/old.rs", "old.rs", EntryType::File);
        let id1 = db
            .upsert_single_entry(r1.id, &e1)
            .expect("upsert")
            .expect("id");
        let renamed_id = db
            .rename_entry_path(
                r1.id,
                "src/old.rs",
                "src/new.rs",
                b"/tmp/r1/src/new.rs",
                "src",
                "new.rs",
                Some("rs"),
            )
            .expect("rename")
            .expect("renamed id");
        assert_eq!(id1, renamed_id);

        let hits_old = db
            .search_fts("\"old\"", &SearchFilters::default(), 10)
            .expect("old");
        assert!(hits_old.is_empty());
        let hits_new = db
            .search_fts("\"new\"", &SearchFilters::default(), 10)
            .expect("new");
        assert_eq!(hits_new.len(), 1);

        let deleted = db
            .delete_directory_subtree(r1.id, "src")
            .expect("delete subtree");
        assert_eq!(deleted, 1);
        assert_eq!(db.count_entries_for_root(r1.id).expect("count"), 0);

        db.mark_root_sync_issue(r1.id, true, 1, Some("IN_Q_OVERFLOW"))
            .expect("mark");
        let (_, _, needs_rec, overflows, err) = db.get_root_sync_state(r1.id).expect("sync state");
        assert!(needs_rec);
        assert_eq!(overflows, 1);
        assert_eq!(err.as_deref(), Some("IN_Q_OVERFLOW"));

        db.record_root_sync(r1.id, true).expect("record reconcile");
        let (sync_at, rec_at, needs_rec2, _, err2) =
            db.get_root_sync_state(r1.id).expect("sync state 2");
        assert!(sync_at.is_some());
        assert!(rec_at.is_some());
        assert!(!needs_rec2);
        assert!(err2.is_none());
    }

    #[test]
    fn consistency_check_and_repair_detects_and_fixes_orphaned_fts() {
        let mut db = Storage::open_in_memory().expect("open");
        let r1 = db.add_root("/tmp/r1", b"/tmp/r1", "r1").expect("r1");
        let e1 = sample_entry("src/app.rs", "app.rs", EntryType::File);
        let id1 = db
            .upsert_single_entry(r1.id, &e1)
            .expect("upsert")
            .expect("id");

        assert!(db.verify_consistency().expect("clean").is_clean());

        // Simulate stale FTS5 row by inserting an orphan rowid directly
        db.conn
            .execute(
                "INSERT INTO entries_fts(rowid, name, relative_path, content) VALUES (99999, 'ghost.rs', 'ghost.rs', 'ghost')",
                [],
            )
            .expect("inject orphan fts");
        let dirty = db.verify_consistency().expect("dirty");
        assert!(!dirty.is_clean());
        assert_eq!(dirty.orphaned_fts, 1);

        let repaired = db.repair_consistency().expect("repair");
        assert!(repaired.is_clean());

        // Original entry remains searchable
        let hits = db
            .search_fts("app", &SearchFilters::default(), 10)
            .expect("fts");
        assert_eq!(hits.len(), 1);
        assert_eq!(hits[0].entry_id, id1);
    }

    #[test]
    fn migrates_v1_database_safely_to_v5_preserving_data() {
        let dir = std::env::temp_dir().join("findora_v1_upgrade_test");
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).expect("mkdir");
        let db_path = dir.join("legacy.db");

        // Create a V1 schema database manually
        {
            let conn = Connection::open(&db_path).expect("open raw");
            conn.execute_batch(
                "CREATE TABLE schema_migrations (version INTEGER PRIMARY KEY, name TEXT NOT NULL, applied_at INTEGER NOT NULL);
                 INSERT INTO schema_migrations (version, name, applied_at) VALUES (1, 'initial_roots_entries', 1700000000);
                 CREATE TABLE roots (
                    id INTEGER PRIMARY KEY AUTOINCREMENT,
                    path TEXT NOT NULL UNIQUE,
                    path_bytes BLOB NOT NULL,
                    display_name TEXT NOT NULL,
                    status TEXT NOT NULL DEFAULT 'idle',
                    paused INTEGER NOT NULL DEFAULT 0,
                    last_scan_at INTEGER,
                    file_count INTEGER NOT NULL DEFAULT 0,
                    dir_count INTEGER NOT NULL DEFAULT 0,
                    last_error TEXT,
                    created_at INTEGER NOT NULL
                 );
                 CREATE TABLE entries (
                    id INTEGER PRIMARY KEY AUTOINCREMENT,
                    root_id INTEGER NOT NULL REFERENCES roots(id) ON DELETE CASCADE,
                    relative_path TEXT NOT NULL,
                    path_bytes BLOB NOT NULL,
                    parent_rel_path TEXT NOT NULL,
                    name TEXT NOT NULL,
                    extension TEXT,
                    entry_type TEXT NOT NULL,
                    size_bytes INTEGER NOT NULL,
                    modified_ts INTEGER,
                    created_ts INTEGER,
                    inode INTEGER,
                    device_id INTEGER,
                    scan_gen INTEGER NOT NULL,
                    UNIQUE(root_id, relative_path)
                 );
                 CREATE TABLE scan_jobs (
                    id INTEGER PRIMARY KEY AUTOINCREMENT,
                    root_id INTEGER NOT NULL REFERENCES roots(id) ON DELETE CASCADE,
                    started_at INTEGER NOT NULL,
                    finished_at INTEGER,
                    status TEXT NOT NULL,
                    files_discovered INTEGER NOT NULL DEFAULT 0,
                    dirs_discovered INTEGER NOT NULL DEFAULT 0,
                    errors_count INTEGER NOT NULL DEFAULT 0,
                    message TEXT
                 );
                 INSERT INTO roots (path, path_bytes, display_name, status, created_at) VALUES ('/tmp/legacy', X'2f746d702f6c6567616379', 'Legacy', 'completed', 1700000000);",
            )
            .expect("seed v1");
        }

        let upgraded = Storage::open(&db_path).expect("upgrade v1 -> v5");
        assert_eq!(upgraded.schema_version().expect("version"), 7);
        let roots = upgraded.list_roots().expect("roots preserved");
        assert_eq!(roots.len(), 1);
        assert_eq!(roots[0].display_name, "Legacy");
        assert!(upgraded.verify_consistency().expect("clean").is_clean());

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn model_switching_rebuilds_vec_chunks_preserving_metadata_and_fts() {
        let mut db = Storage::open_in_memory().expect("open");
        let root = db.add_root("/tmp/m", b"/tmp/m", "m").expect("root");
        let e = sample_entry("notes.txt", "notes.txt", EntryType::File);
        let eid = db
            .upsert_single_entry(root.id, &e)
            .expect("upsert")
            .expect("id");
        db.store_extraction_result(
            eid,
            root.id,
            ExtractionStatus::Ok,
            Some("findora semantic test"),
            21,
            Some(100),
            None,
        )
        .expect("store text");

        // Switch from default 384d to 768d model
        let reset = db
            .switch_embedding_model("custom/768-model", 768, Some("sha768"))
            .expect("switch to 768");
        assert!(reset);

        let vec_768 = vec![0.1f32; 768];
        let chunk = ChunkVectorInput {
            chunk_index: 0,
            start_char: 0,
            end_char: 21,
            text_hash: "h1".to_string(),
            content_text: "findora semantic test".to_string(),
            embedding: vec_768.clone(),
        };
        db.replace_entry_chunks_and_vectors(eid, root.id, "h1", "custom/768-model", 768, &[chunk])
            .expect("insert 768d vector");

        let knn = db
            .search_vector_knn(&vec_768, &SearchFilters::default(), "custom/768-model", 5)
            .expect("search 768d");
        assert_eq!(knn.len(), 1);

        // Metadata & FTS5 remain completely intact
        let fts = db
            .search_fts("semantic", &SearchFilters::default(), 5)
            .expect("fts");
        assert_eq!(fts.len(), 1);
        assert!(db.verify_consistency().expect("clean").is_clean());
    }

    #[test]
    fn metadata_cache_skips_fts_reindexing_on_unchanged_warm_scan() {
        let mut db = Storage::open_in_memory().expect("open");
        let root = db.add_root("/tmp/mc", b"/tmp/mc", "mc").expect("root");
        let entry = DiscoveredEntry {
            relative_path: "a.txt".to_string(),
            path_bytes: b"/tmp/mc/a.txt".to_vec(),
            parent_rel_path: String::new(),
            name: "a.txt".to_string(),
            extension: Some("txt".to_string()),
            entry_type: EntryType::File,
            size_bytes: 42,
            modified_ts: Some(1000),
            created_ts: Some(1000),
            inode: Some(7),
            device_id: Some(1),
        };

        let h1 = db.begin_scan(root.id).expect("s1");
        db.upsert_entries_batch(root.id, h1.scan_gen, std::slice::from_ref(&entry))
            .expect("u1");
        let st1 = db.cache_stats().expect("cs1");
        assert_eq!(st1.metadata_misses, 1);
        assert_eq!(st1.metadata_hits, 0);

        let h2 = db.begin_scan(root.id).expect("s2");
        db.upsert_entries_batch(root.id, h2.scan_gen, std::slice::from_ref(&entry))
            .expect("u2");
        let st2 = db.cache_stats().expect("cs2");
        assert_eq!(st2.metadata_hits, 1);
        assert_eq!(st2.metadata_misses, 1);
    }

    #[test]
    fn extraction_and_embedding_caches_hit_invalidate_and_evict_lru() {
        let mut db = Storage::open_in_memory().expect("open");
        let root = db.add_root("/tmp/ec", b"/tmp/ec", "ec").expect("root");
        let entry = DiscoveredEntry {
            relative_path: "doc.txt".to_string(),
            path_bytes: b"/tmp/ec/doc.txt".to_vec(),
            parent_rel_path: String::new(),
            name: "doc.txt".to_string(),
            extension: Some("txt".to_string()),
            entry_type: EntryType::File,
            size_bytes: 12,
            modified_ts: Some(100),
            created_ts: Some(100),
            inode: Some(9),
            device_id: Some(1),
        };
        let h = db.begin_scan(root.id).expect("scan");
        db.upsert_entries_batch(root.id, h.scan_gen, &[entry])
            .expect("upsert");
        let eid: i64 = db
            .conn
            .query_row("SELECT id FROM entries LIMIT 1", [], |r| r.get(0))
            .expect("eid");

        db.store_extraction_results_batch(&[ExtractionBatchItem {
            entry_id: eid,
            root_id: root.id,
            status: ExtractionStatus::Ok,
            extracted_text: Some("cached hello world".to_string()),
            source_size: 12,
            source_modified_ts: Some(100),
            error_message: None,
            extractor_version: 1,
            content_sha256: Some("sha_abc".to_string()),
            extension: "txt".to_string(),
            cache_hit: false,
        }])
        .expect("store ext batch");

        // Cache hit on same sha + version
        let hit = db
            .lookup_extraction_cache("sha_abc", 1, "txt")
            .expect("lookup")
            .expect("hit");
        assert_eq!(hit.extracted_text.as_deref(), Some("cached hello world"));
        // Cache miss on bumped extractor version
        assert!(
            db.lookup_extraction_cache("sha_abc", 2, "txt")
                .expect("lookup v2")
                .is_none()
        );

        // Embedding cache reuse & model isolation
        let v = vec![0.25f32; 4];
        db.store_embedding_cache_batch(
            &[("th1", v.as_slice()), ("th2", v.as_slice())],
            "modelA|v1|4",
            4,
        )
        .expect("store emb cache");
        let got = db
            .lookup_embedding_cache_batch(&["th1", "th2"], "modelA|v1|4", 4)
            .expect("lookup emb");
        assert_eq!(got.len(), 2);
        let isolated = db
            .lookup_embedding_cache_batch(&["th1"], "modelB|v1|4", 4)
            .expect("lookup modelB");
        assert!(isolated.is_empty());

        // Bounded LRU eviction
        let (_ext_del, emb_del) = db.prune_caches(10, 1).expect("prune");
        assert_eq!(emb_del, 1);
    }

    #[test]
    fn read_only_connection_reads_concurrently_during_write_tx() {
        let dir = std::env::temp_dir().join("findora_ro_concurrent_test");
        let _ = std::fs::remove_dir_all(&dir);
        let db_path = dir.join("test.db");

        let mut rw = Storage::open(&db_path).expect("rw");
        let root = rw.add_root("/tmp/ro", b"/tmp/ro", "ro").expect("root");
        let ro = Storage::open_read_only(&db_path).expect("ro");

        let tx = rw.conn.transaction().expect("begin write tx");
        tx.execute(
            "UPDATE roots SET file_count = 99 WHERE id = ?1",
            params![root.id],
        )
        .expect("uncommitted write");
        let roots_from_ro = ro.list_roots().expect("concurrent ro read");
        assert_eq!(roots_from_ro.len(), 1);
        assert_eq!(roots_from_ro[0].file_count, 0);
        tx.commit().expect("commit");
        let roots_after = ro.list_roots().expect("ro read after commit");
        assert_eq!(roots_after[0].file_count, 99);
        let _ = std::fs::remove_dir_all(&dir);
    }
}
