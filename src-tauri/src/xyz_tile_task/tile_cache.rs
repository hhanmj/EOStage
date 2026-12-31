//! Per-task WAL-mode SQLite resumable tile cache (`tiles.sqlite`).
//!
//! Stores fetched base (`layer = 0`), overlay (`layer = 1`), and rectified
//! (`layer = 2`) tile payloads in a single WAL-mode SQLite database per task
//! so 100k–500k tile jobs avoid filesystem inode exhaustion and support instant
//! zero-duplicate-HTTP resume and missing-tile repair (`repairing_missing`).
//!
//! Lifecycle contract:
//! - Preserved on `Paused`, `Failed`, and `Cancelled` so resume/repair skips
//!   all cached `status = 1` tiles.
//! - Closed cleanly (dropping all `rusqlite::Connection` handles first for
//!   Windows file-locking safety) and deleted on `Completed` or explicit `Delete`.

use std::collections::HashSet;
use std::fs;
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

use rusqlite::{params, Connection, OptionalExtension};

use crate::geodata_tools::{check_no_symlink_ancestors_io, preflight_safe_output_file};
use crate::xyz_tile_task::writers::XyzTargetLockGuard;

pub const TILE_LAYER_BASE: i64 = 0;
pub const TILE_LAYER_OVERLAY: i64 = 1;
pub const TILE_LAYER_RECTIFIED_BASE: i64 = 2;
pub const TILE_LAYER_RECTIFIED_OVERLAY: i64 = 4;

pub const TILE_STATUS_OK: i64 = 1;
pub const TILE_STATUS_FAILED: i64 = 2;
pub const TILE_STATUS_MISSING_SPARSE: i64 = 3;

const CACHE_BATCH_SIZE: usize = 64;
pub const TILE_CACHE_FILENAME: &str = "tiles.sqlite";

pub type CachedTileBlob = (Vec<u8>, Option<String>);

#[derive(Clone, Debug)]
struct PendingCacheRow {
    z: i64,
    x: i64,
    y: i64,
    layer: i64,
    status: i64,
    bytes: Option<Vec<u8>>,
    ext: Option<String>,
    http_status: Option<i64>,
    updated_at: i64,
}

/// Resumable per-task WAL SQLite tile cache.
pub struct TileCacheDb {
    cache_dir: PathBuf,
    db_path: PathBuf,
    conn: Option<Connection>,
    pending: Vec<PendingCacheRow>,
    // Field order matters: `conn` drops before `_cache_lock` so all SQLite
    // handles close before the exclusive lock file is unlinked (Windows safe).
    _cache_lock: Option<XyzTargetLockGuard>,
}

impl TileCacheDb {
    pub fn db_path_in(cache_dir: &Path) -> PathBuf {
        cache_dir.join(TILE_CACHE_FILENAME)
    }

    /// Open or resume `<cache_dir>/tiles.sqlite`, verifying symlink safety,
    /// acquiring an exclusive per-cache-dir lock before any destructive reset,
    /// and matching `resume_fingerprint`.
    pub fn open_or_resume(
        cache_dir: &Path,
        resume_fingerprint: &str,
        resume: bool,
    ) -> Result<Self, String> {
        check_no_symlink_ancestors_io(&cache_dir.join("probe.tmp"), "XYZ_TILE_CACHE_DIR")?;
        if cache_dir.exists() {
            let meta = fs::symlink_metadata(cache_dir)
                .map_err(|e| format!("XYZ_TILE_CACHE_META_FAILED: {e}"))?;
            if meta.file_type().is_symlink() {
                return Err(
                    "XYZ_TILE_CACHE_SYMLINK: refusing to use symlinked tile cache directory"
                        .to_owned(),
                );
            }
            if !meta.is_dir() {
                return Err("XYZ_TILE_CACHE_NOT_DIR: tile cache path is not a directory".to_owned());
            }
        }

        // Hold an exclusive in-process + OS advisory lock on `cache_dir` before
        // creating directories, removing stale SQLite files, or opening WAL.
        let cache_lock = XyzTargetLockGuard::acquire(cache_dir)?;

        if !cache_dir.exists() {
            fs::create_dir_all(cache_dir)
                .map_err(|e| format!("XYZ_TILE_CACHE_MKDIR_FAILED: {e}"))?;
        }

        let db_path = Self::db_path_in(cache_dir);
        preflight_cache_sidecars(&db_path)?;

        if !resume {
            remove_cache_sqlite_files(&db_path);
        }

        let mut conn = open_cache_sqlite(&db_path)?;
        let stored_fp: Option<String> = conn
            .query_row(
                "SELECT value FROM cache_meta WHERE key = 'resume_fingerprint'",
                [],
                |row| row.get(0),
            )
            .optional()
            .map_err(|e| format!("XYZ_TILE_CACHE_META_READ_FAILED: {e}"))?;

        if !resume || stored_fp.as_deref() != Some(resume_fingerprint) {
            drop(conn);
            remove_cache_sqlite_files(&db_path);
            preflight_cache_sidecars(&db_path)?;
            conn = open_cache_sqlite(&db_path)?;
            conn.execute(
                "INSERT OR REPLACE INTO cache_meta (key, value) VALUES ('resume_fingerprint', ?1)",
                params![resume_fingerprint],
            )
            .map_err(|e| format!("XYZ_TILE_CACHE_META_WRITE_FAILED: {e}"))?;
        }

        Ok(Self {
            cache_dir: cache_dir.to_path_buf(),
            db_path,
            conn: Some(conn),
            pending: Vec::with_capacity(CACHE_BATCH_SIZE),
            _cache_lock: Some(cache_lock),
        })
    }

    pub fn db_path(&self) -> &Path {
        &self.db_path
    }

    #[allow(clippy::too_many_arguments)]
    pub fn put_ok(
        &mut self,
        z: u32,
        x: u32,
        y: u32,
        layer: i64,
        bytes: Vec<u8>,
        ext: Option<&str>,
        http_status: Option<u16>,
    ) -> Result<(), String> {
        self.pending.push(PendingCacheRow {
            z: i64::from(z),
            x: i64::from(x),
            y: i64::from(y),
            layer,
            status: TILE_STATUS_OK,
            bytes: Some(bytes),
            ext: ext.map(ToOwned::to_owned),
            http_status: http_status.map(i64::from),
            updated_at: now_unix_secs(),
        });
        if self.pending.len() >= CACHE_BATCH_SIZE {
            self.flush_batch()?;
        }
        Ok(())
    }

    pub fn put_failed(
        &mut self,
        z: u32,
        x: u32,
        y: u32,
        layer: i64,
        http_status: Option<u16>,
    ) -> Result<(), String> {
        self.pending.push(PendingCacheRow {
            z: i64::from(z),
            x: i64::from(x),
            y: i64::from(y),
            layer,
            status: TILE_STATUS_FAILED,
            bytes: None,
            ext: None,
            http_status: http_status.map(i64::from),
            updated_at: now_unix_secs(),
        });
        if self.pending.len() >= CACHE_BATCH_SIZE {
            self.flush_batch()?;
        }
        Ok(())
    }

    pub fn put_missing_sparse(
        &mut self,
        z: u32,
        x: u32,
        y: u32,
        layer: i64,
        http_status: Option<u16>,
    ) -> Result<(), String> {
        self.pending.push(PendingCacheRow {
            z: i64::from(z),
            x: i64::from(x),
            y: i64::from(y),
            layer,
            status: TILE_STATUS_MISSING_SPARSE,
            bytes: None,
            ext: None,
            http_status: http_status.map(i64::from),
            updated_at: now_unix_secs(),
        });
        if self.pending.len() >= CACHE_BATCH_SIZE {
            self.flush_batch()?;
        }
        Ok(())
    }

    pub fn flush_batch(&mut self) -> Result<(), String> {
        if self.pending.is_empty() {
            return Ok(());
        }
        let Some(ref mut conn) = self.conn else {
            return Err("XYZ_TILE_CACHE_CLOSED".to_owned());
        };
        let tx = conn
            .transaction()
            .map_err(|e| format!("XYZ_TILE_CACHE_TX_BEGIN_FAILED: {e}"))?;
        {
            let mut stmt = tx
                .prepare_cached(
                    "INSERT OR REPLACE INTO tiles (z, x, y, layer, status, bytes, ext, http_status, updated_at) \
                     VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9)",
                )
                .map_err(|e| format!("XYZ_TILE_CACHE_PREPARE_FAILED: {e}"))?;
            for row in &self.pending {
                stmt.execute(params![
                    row.z,
                    row.x,
                    row.y,
                    row.layer,
                    row.status,
                    row.bytes.as_deref(),
                    row.ext.as_deref(),
                    row.http_status,
                    row.updated_at,
                ])
                .map_err(|e| format!("XYZ_TILE_CACHE_WRITE_FAILED: {e}"))?;
            }
        }
        tx.commit()
            .map_err(|e| format!("XYZ_TILE_CACHE_TX_COMMIT_FAILED: {e}"))?;
        self.pending.clear();
        Ok(())
    }

    pub fn pause_and_flush(&mut self) -> Result<(), String> {
        self.flush_batch()?;
        if let Some(ref conn) = self.conn {
            let _ = conn.execute_batch("PRAGMA wal_checkpoint(PASSIVE);");
        }
        Ok(())
    }

    /// Load all cached `status = 1` coordinates for `layer` into a compact set.
    pub fn load_ok_coords(&mut self, layer: i64) -> Result<HashSet<(u32, u32, u32)>, String> {
        self.flush_batch()?;
        let Some(ref conn) = self.conn else {
            return Err("XYZ_TILE_CACHE_CLOSED".to_owned());
        };
        let mut stmt = conn
            .prepare("SELECT z, x, y FROM tiles WHERE layer = ?1 AND status = 1")
            .map_err(|e| format!("XYZ_TILE_CACHE_QUERY_FAILED: {e}"))?;
        let rows = stmt
            .query_map(params![layer], |row| {
                let z: i64 = row.get(0)?;
                let x: i64 = row.get(1)?;
                let y: i64 = row.get(2)?;
                Ok((z as u32, x as u32, y as u32))
            })
            .map_err(|e| format!("XYZ_TILE_CACHE_QUERY_MAP_FAILED: {e}"))?;
        let mut out = HashSet::new();
        for item in rows {
            out.insert(item.map_err(|e| format!("XYZ_TILE_CACHE_ROW_FAILED: {e}"))?);
        }
        Ok(out)
    }

    /// Load all cached `status = 3` (sparse 404/204) coordinates for `layer`.
    pub fn load_sparse_missing_coords(
        &mut self,
        layer: i64,
    ) -> Result<HashSet<(u32, u32, u32)>, String> {
        self.flush_batch()?;
        let Some(ref conn) = self.conn else {
            return Err("XYZ_TILE_CACHE_CLOSED".to_owned());
        };
        let mut stmt = conn
            .prepare("SELECT z, x, y FROM tiles WHERE layer = ?1 AND status = 3")
            .map_err(|e| format!("XYZ_TILE_CACHE_QUERY_FAILED: {e}"))?;
        let rows = stmt
            .query_map(params![layer], |row| {
                let z: i64 = row.get(0)?;
                let x: i64 = row.get(1)?;
                let y: i64 = row.get(2)?;
                Ok((z as u32, x as u32, y as u32))
            })
            .map_err(|e| format!("XYZ_TILE_CACHE_QUERY_MAP_FAILED: {e}"))?;
        let mut out = HashSet::new();
        for item in rows {
            out.insert(item.map_err(|e| format!("XYZ_TILE_CACHE_ROW_FAILED: {e}"))?);
        }
        Ok(out)
    }

    /// Load all failed (`status = 2`) coordinates for `layer` in deterministic order.
    pub fn load_failed_coords(&mut self, layer: i64) -> Result<Vec<(u32, u32, u32)>, String> {
        self.flush_batch()?;
        let Some(ref conn) = self.conn else {
            return Err("XYZ_TILE_CACHE_CLOSED".to_owned());
        };
        let mut stmt = conn
            .prepare("SELECT z, x, y FROM tiles WHERE layer = ?1 AND status = 2 ORDER BY z, y, x")
            .map_err(|e| format!("XYZ_TILE_CACHE_QUERY_FAILED: {e}"))?;
        let rows = stmt
            .query_map(params![layer], |row| {
                let z: i64 = row.get(0)?;
                let x: i64 = row.get(1)?;
                let y: i64 = row.get(2)?;
                Ok((z as u32, x as u32, y as u32))
            })
            .map_err(|e| format!("XYZ_TILE_CACHE_QUERY_MAP_FAILED: {e}"))?;
        let mut out = Vec::new();
        for item in rows {
            out.push(item.map_err(|e| format!("XYZ_TILE_CACHE_ROW_FAILED: {e}"))?);
        }
        Ok(out)
    }

    /// Read one cached `status = 1` tile payload and detected extension.
    pub fn get_ok_tile(
        &mut self,
        z: u32,
        x: u32,
        y: u32,
        layer: i64,
    ) -> Result<Option<CachedTileBlob>, String> {
        if !self.pending.is_empty() {
            self.flush_batch()?;
        }
        let Some(ref conn) = self.conn else {
            return Err("XYZ_TILE_CACHE_CLOSED".to_owned());
        };
        let row: Option<(Option<Vec<u8>>, Option<String>)> = conn
            .query_row(
                "SELECT bytes, ext FROM tiles WHERE z = ?1 AND x = ?2 AND y = ?3 AND layer = ?4 AND status = 1",
                params![i64::from(z), i64::from(x), i64::from(y), layer],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .optional()
            .map_err(|e| format!("XYZ_TILE_CACHE_GET_FAILED: {e}"))?;
        match row {
            Some((Some(bytes), ext)) if !bytes.is_empty() => Ok(Some((bytes, ext))),
            _ => Ok(None),
        }
    }

    /// Sum raw downloaded tile payload bytes (`base` + `overlay` layers only,
    /// excluding synthetic rectified layers) for cumulative resume/repair accounting.
    pub fn cached_raw_bytes(&mut self) -> u64 {
        let _ = self.flush_batch();
        let Some(ref conn) = self.conn else {
            return 0;
        };
        let bytes: i64 = conn
            .query_row(
                "SELECT COALESCE(SUM(LENGTH(bytes)), 0) FROM tiles WHERE status = ?1 AND layer IN (?2, ?3)",
                params![TILE_STATUS_OK, TILE_LAYER_BASE, TILE_LAYER_OVERLAY],
                |r| r.get(0),
            )
            .unwrap_or(0);
        u64::try_from(bytes).unwrap_or(0)
    }

    /// Count `(ok, failed, sparse_missing)` rows for `layer`.
    pub fn count_by_status(&mut self, layer: i64) -> Result<(u64, u64, u64), String> {
        self.flush_batch()?;
        let Some(ref conn) = self.conn else {
            return Err("XYZ_TILE_CACHE_CLOSED".to_owned());
        };
        let mut stmt = conn
            .prepare("SELECT status, COUNT(*) FROM tiles WHERE layer = ?1 GROUP BY status")
            .map_err(|e| format!("XYZ_TILE_CACHE_COUNT_FAILED: {e}"))?;
        let mut ok_cnt = 0u64;
        let mut fail_cnt = 0u64;
        let mut miss_cnt = 0u64;
        let rows = stmt
            .query_map(params![layer], |r| {
                Ok((r.get::<_, i64>(0)?, r.get::<_, i64>(1)?))
            })
            .map_err(|e| format!("XYZ_TILE_CACHE_COUNT_MAP_FAILED: {e}"))?;
        for item in rows {
            let (status, cnt) =
                item.map_err(|e| format!("XYZ_TILE_CACHE_COUNT_ROW_FAILED: {e}"))?;
            let cnt_u64 = cnt.max(0) as u64;
            match status {
                TILE_STATUS_OK => ok_cnt = cnt_u64,
                TILE_STATUS_FAILED => fail_cnt = cnt_u64,
                TILE_STATUS_MISSING_SPARSE => miss_cnt = cnt_u64,
                _ => {}
            }
        }
        Ok((ok_cnt, fail_cnt, miss_cnt))
    }

    /// Total cached byte size of `status = 1` tiles across all layers.
    pub fn total_cached_bytes(&mut self) -> Result<u64, String> {
        self.flush_batch()?;
        let Some(ref conn) = self.conn else {
            return Err("XYZ_TILE_CACHE_CLOSED".to_owned());
        };
        let bytes: i64 = conn
            .query_row(
                "SELECT COALESCE(SUM(LENGTH(bytes)), 0) FROM tiles WHERE status = 1",
                [],
                |r| r.get(0),
            )
            .map_err(|e| format!("XYZ_TILE_CACHE_SUM_FAILED: {e}"))?;
        Ok(bytes.max(0) as u64)
    }

    /// Flush, checkpoint WAL, and close the SQLite handle cleanly while
    /// preserving `tiles.sqlite` on disk for resume or missing-tile repair.
    pub fn close_preserving_files(mut self) {
        let _ = self.pause_and_flush();
        drop(self.conn.take());
    }

    /// Checkpoint WAL, drop the SQLite handle FIRST (required on Windows before
    /// unlinking open files), and remove `tiles.sqlite` (+ `-wal`/`-shm`) and
    /// empty cache directories while holding the exclusive cache lock.
    pub fn close_and_delete(mut self) {
        self.pending.clear();
        if let Some(ref conn) = self.conn {
            let _ = conn.execute_batch("PRAGMA wal_checkpoint(TRUNCATE);");
        }
        drop(self.conn.take());
        remove_cache_sqlite_files(&self.db_path);
        let _ = fs::remove_dir(&self.cache_dir);
        // Release and unlink `<cache_dir>.lock` before pruning the parent dir.
        drop(self._cache_lock.take());
        prune_empty_cache_parent(&self.cache_dir);
    }
}

impl Drop for TileCacheDb {
    fn drop(&mut self) {
        let _ = self.flush_batch();
        drop(self.conn.take());
        drop(self._cache_lock.take());
    }
}

/// Remove `tiles.sqlite` sidecars inside `cache_dir` and prune empty cache directories.
/// Acquires the exclusive per-cache-dir lock first so offline cleanup never races
/// with a live worker holding the same cache directory.
pub fn cleanup_tile_cache_dir(cache_dir: &Path) {
    let Ok(meta) = fs::symlink_metadata(cache_dir) else {
        prune_empty_cache_parent(cache_dir);
        return;
    };
    if meta.file_type().is_symlink() || !meta.is_dir() {
        return;
    }
    let Ok(lock) = XyzTargetLockGuard::acquire(cache_dir) else {
        return;
    };
    let db_path = TileCacheDb::db_path_in(cache_dir);
    remove_cache_sqlite_files(&db_path);
    let _ = fs::remove_dir(cache_dir);
    drop(lock);
    prune_empty_cache_parent(cache_dir);
}

fn prune_empty_cache_parent(cache_dir: &Path) {
    if let Some(parent) = cache_dir.parent() {
        if parent
            .file_name()
            .and_then(|n| n.to_str())
            .is_some_and(|n| n == ".eostage_tile_cache")
        {
            let _ = fs::remove_dir(parent);
        }
    }
}

fn preflight_cache_sidecars(db_path: &Path) -> Result<(), String> {
    preflight_safe_output_file(db_path, "XYZ_TILE_CACHE_DB")?;
    let s = db_path.as_os_str().to_string_lossy();
    preflight_safe_output_file(&PathBuf::from(format!("{s}-wal")), "XYZ_TILE_CACHE_WAL")?;
    preflight_safe_output_file(&PathBuf::from(format!("{s}-shm")), "XYZ_TILE_CACHE_SHM")?;
    Ok(())
}

fn open_cache_sqlite(path: &Path) -> Result<Connection, String> {
    preflight_cache_sidecars(path)?;
    let conn = Connection::open(path).map_err(|e| format!("XYZ_TILE_CACHE_OPEN_FAILED: {e}"))?;
    conn.execute_batch(
        "PRAGMA journal_mode = WAL;
         PRAGMA synchronous = NORMAL;
         PRAGMA cache_size = -8192;
         PRAGMA temp_store = MEMORY;
         CREATE TABLE IF NOT EXISTS cache_meta (
             key TEXT PRIMARY KEY,
             value TEXT NOT NULL
         );
         CREATE TABLE IF NOT EXISTS tiles (
             z INTEGER NOT NULL,
             x INTEGER NOT NULL,
             y INTEGER NOT NULL,
             layer INTEGER NOT NULL DEFAULT 0,
             status INTEGER NOT NULL,
             bytes BLOB,
             ext TEXT,
             http_status INTEGER,
             updated_at INTEGER NOT NULL,
             PRIMARY KEY (z, x, y, layer)
         ) WITHOUT ROWID;",
    )
    .map_err(|e| format!("XYZ_TILE_CACHE_INIT_FAILED: {e}"))?;
    Ok(conn)
}

fn remove_cache_sqlite_files(db_path: &Path) {
    let _ = fs::remove_file(db_path);
    let s = db_path.as_os_str().to_string_lossy();
    let _ = fs::remove_file(PathBuf::from(format!("{s}-wal")));
    let _ = fs::remove_file(PathBuf::from(format!("{s}-shm")));
}

fn now_unix_secs() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0)
}
