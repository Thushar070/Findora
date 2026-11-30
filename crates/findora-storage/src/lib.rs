//! SQLite persistence, schema migrations, and root/entry storage for Findora.

use findora_common::{EntryType, FindoraError, RootStatus, RootSummary};
use rusqlite::{Connection, OptionalExtension, params};
use std::path::Path;
use std::time::{SystemTime, UNIX_EPOCH};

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

/// SQLite storage wrapper for roots, discovered entries, and scan jobs.
pub struct Storage {
    conn: Connection,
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
        let conn = Connection::open_in_memory().map_err(map_sqlite_err)?;
        Self::init_conn(conn)
    }

    fn init_conn(conn: Connection) -> Result<Self, FindoraError> {
        conn.execute_batch(
            "PRAGMA foreign_keys = ON;
             PRAGMA journal_mode = WAL;
             PRAGMA synchronous = NORMAL;
             PRAGMA busy_timeout = 5000;",
        )
        .map_err(map_sqlite_err)?;
        let mut storage = Self { conn };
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

    /// Removes a root and all its derived entries and scan jobs via `ON DELETE CASCADE`.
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

    /// Atomically upserts a batch of discovered entries for `root_id`.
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
                        scan_gen = excluded.scan_gen",
                )
                .map_err(map_sqlite_err)?;

            for entry in entries {
                stmt.execute(params![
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
                ])
                .map_err(map_sqlite_err)?;
            }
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
            extension: Some("rs".to_string()),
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
        let dir = std::env::temp_dir().join("findora_storage_test_reopen");
        let _ = std::fs::remove_dir_all(&dir);
        let db_path = dir.join("test.db");

        let root_id = {
            let mut db = Storage::open(&db_path).expect("open db");
            assert_eq!(db.schema_version().expect("version"), 1);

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
    fn removing_one_root_preserves_other_roots_and_cascades_entries() {
        let mut db = Storage::open_in_memory().expect("open in-memory");
        let r1 = db.add_root("/tmp/r1", b"/tmp/r1", "r1").expect("r1");
        let r2 = db.add_root("/tmp/r2", b"/tmp/r2", "r2").expect("r2");

        let h1 = db.begin_scan(r1.id).expect("h1");
        db.upsert_entries_batch(
            r1.id,
            h1.scan_gen,
            &[sample_entry("a.txt", "a.txt", EntryType::File)],
        )
        .expect("u1");
        db.finish_scan(r1.id, h1, RootStatus::Completed, 1, 0, 0, None)
            .expect("f1");

        let h2 = db.begin_scan(r2.id).expect("h2");
        db.upsert_entries_batch(
            r2.id,
            h2.scan_gen,
            &[sample_entry("b.txt", "b.txt", EntryType::File)],
        )
        .expect("u2");
        db.finish_scan(r2.id, h2, RootStatus::Completed, 1, 0, 0, None)
            .expect("f2");

        db.remove_root(r1.id).expect("remove r1");
        assert_eq!(db.count_entries_for_root(r1.id).expect("c1"), 0);
        assert_eq!(db.count_entries_for_root(r2.id).expect("c2"), 1);
        assert_eq!(db.list_roots().expect("roots").len(), 1);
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
}
