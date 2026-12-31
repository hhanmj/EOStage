//! Disk-backed MBTiles 1.3 writer (batched transactions every 256 tiles, lifting
//! the 128 MiB in-memory cap) and resumable streaming `raw_folder` tile writer,
//! unified behind `XyzTileWriterSession` with exclusive target lock guards.

use std::collections::HashSet;
use std::fs::{self, File};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::{Mutex, OnceLock};

use rusqlite::{params, Connection, OptionalExtension};
use serde::{Deserialize, Serialize};

use crate::geodata_tools::{
    atomic_replace_verified_file, check_no_symlink_ancestors_io, file_dev_ino,
    preflight_safe_output_file,
};
use crate::pmtiles_writer::PmTilesWriteMetadata;
use crate::xyz_tile_task::pmtiles_v2::{open_writable_sidecar_nofollow, PmTilesStreamingSessionV2};
use crate::xyz_tile_task::registry::XyzTileControl;
use crate::xyz_tile_task::spec::{
    is_safe_existing_file, PolygonRingsWithHoles, XyzExportFormat, MAX_JPEG_AXIS_PX,
    MAX_SINGLE_PNG_JPG_PIXELS,
};

const MBTILES_BATCH_SIZE: usize = 256;
const RAW_FOLDER_META_FILENAME: &str = ".eostage_raw_tile_meta.json";

/// In-process + OS advisory file lock guard held for the full lifetime of an
/// `XyzTileWriterSession` so concurrent tasks or processes never clobber the
/// same `output_path` or its staging sidecars.
pub struct XyzTargetLockGuard {
    canonical_key: PathBuf,
    lock_path: PathBuf,
    lock_file: Option<File>,
}

impl XyzTargetLockGuard {
    fn in_process_locks() -> &'static Mutex<HashSet<PathBuf>> {
        static LOCKS: OnceLock<Mutex<HashSet<PathBuf>>> = OnceLock::new();
        LOCKS.get_or_init(|| Mutex::new(HashSet::new()))
    }

    pub fn lock_path_for(dest_path: &Path) -> PathBuf {
        let base = dest_path.as_os_str().to_string_lossy();
        PathBuf::from(format!("{base}.lock"))
    }

    pub fn acquire(dest_path: &Path) -> Result<Self, String> {
        if let Some(parent) = dest_path.parent() {
            fs::create_dir_all(parent).map_err(|e| format!("XYZ_TARGET_LOCK_MKDIR_FAILED: {e}"))?;
        }
        let canonical_key = normalize_lock_key(dest_path);
        {
            let mut active = match Self::in_process_locks().lock() {
                Ok(g) => g,
                Err(poisoned) => poisoned.into_inner(),
            };
            if !active.insert(canonical_key.clone()) {
                return Err(format!(
                    "XYZ_TARGET_LOCKED: output target '{}' is already locked by an active XYZ download task",
                    dest_path.display()
                ));
            }
        }

        let lock_path = Self::lock_path_for(dest_path);
        let lock_res = (|| -> Result<File, String> {
            let f = open_writable_sidecar_nofollow(&lock_path, false, false, true)?;
            f.try_lock().map_err(|err| {
                if matches!(err, fs::TryLockError::WouldBlock) {
                    format!(
                        "XYZ_TARGET_LOCKED: output target '{}' is locked by another process",
                        dest_path.display()
                    )
                } else {
                    format!("XYZ_TARGET_LOCK_FAILED: {err}")
                }
            })?;
            Ok(f)
        })();

        match lock_res {
            Ok(lock_file) => Ok(Self {
                canonical_key,
                lock_path,
                lock_file: Some(lock_file),
            }),
            Err(err) => {
                let mut active = match Self::in_process_locks().lock() {
                    Ok(g) => g,
                    Err(poisoned) => poisoned.into_inner(),
                };
                active.remove(&canonical_key);
                Err(err)
            }
        }
    }
}

impl Drop for XyzTargetLockGuard {
    fn drop(&mut self) {
        // Release the OS file handle first (required on Windows before unlink).
        drop(self.lock_file.take());
        let _ = fs::remove_file(&self.lock_path);
        let mut active = match Self::in_process_locks().lock() {
            Ok(g) => g,
            Err(poisoned) => poisoned.into_inner(),
        };
        active.remove(&self.canonical_key);
    }
}

fn normalize_lock_key(dest_path: &Path) -> PathBuf {
    if let Ok(canon) = fs::canonicalize(dest_path) {
        return canon;
    }
    if let (Some(parent), Some(name)) = (dest_path.parent(), dest_path.file_name()) {
        if let Ok(canon_parent) = fs::canonicalize(parent) {
            return canon_parent.join(name);
        }
    }
    dest_path.to_path_buf()
}

#[derive(Clone, Debug)]
pub struct WriterFinalizeSummary {
    pub output_path: PathBuf,
    pub bytes_written: u64,
    pub tile_count: u64,
}

/// Outcome of finalizing an XYZ tile writer session.
#[derive(Clone, Debug)]
pub enum FinalizeOutcome<T> {
    Completed(T),
    Paused,
    Cancelled,
}

#[derive(Clone, Debug)]
struct PendingMbTile {
    z: i64,
    x: i64,
    tms_y: i64,
    payload: Vec<u8>,
}

/// Disk-backed MBTiles 1.3 writer streaming directly into `<dest>.mbtiles.part`
/// with batched transactions every 256 tiles — zero 128 MiB RAM cap.
pub struct MbTilesDiskSession {
    dest_path: PathBuf,
    part_path: PathBuf,
    resume_fingerprint: String,
    conn: Option<Connection>,
    pending: Vec<PendingMbTile>,
    pending_keys: HashSet<(u32, u32, u32)>,
    detected_ext: Option<String>,
    min_zoom: Option<u32>,
    max_zoom: Option<u32>,
}

impl MbTilesDiskSession {
    pub fn part_path_for(dest_path: &Path) -> PathBuf {
        let base = dest_path.as_os_str().to_string_lossy();
        PathBuf::from(format!("{base}.mbtiles.part"))
    }

    pub fn open_or_resume(
        dest_path: &Path,
        resume_fingerprint: &str,
        resume: bool,
    ) -> Result<Self, String> {
        preflight_safe_output_file(dest_path, "MBTILES_DISK_DEST")?;
        if let Some(parent) = dest_path.parent() {
            fs::create_dir_all(parent).map_err(|e| format!("MBTILES_MKDIR_FAILED: {e}"))?;
        }

        let part_path = Self::part_path_for(dest_path);
        preflight_mbtiles_sidecars(&part_path)?;
        if !resume {
            remove_mbtiles_part(&part_path);
        }

        let mut conn = open_mbtiles_sqlite(&part_path)?;
        let stored_fp: Option<String> = conn
            .query_row(
                "SELECT value FROM metadata WHERE name = 'eostage_resume_fingerprint'",
                [],
                |row| row.get(0),
            )
            .optional()
            .map_err(|e| format!("MBTILES_META_READ_FAILED: {e}"))?;

        if !resume || stored_fp.as_deref() != Some(resume_fingerprint) {
            drop(conn);
            remove_mbtiles_part(&part_path);
            preflight_mbtiles_sidecars(&part_path)?;
            conn = open_mbtiles_sqlite(&part_path)?;
            conn.execute(
                "INSERT OR REPLACE INTO metadata (name, value) VALUES ('eostage_resume_fingerprint', ?1)",
                params![resume_fingerprint],
            )
            .map_err(|e| format!("MBTILES_META_WRITE_FAILED: {e}"))?;
        }

        let detected_ext: Option<String> = conn
            .query_row(
                "SELECT value FROM metadata WHERE name = 'format'",
                [],
                |row| row.get(0),
            )
            .optional()
            .map_err(|e| format!("MBTILES_FORMAT_READ_FAILED: {e}"))?;

        Ok(Self {
            dest_path: dest_path.to_path_buf(),
            part_path,
            resume_fingerprint: resume_fingerprint.to_owned(),
            conn: Some(conn),
            pending: Vec::with_capacity(MBTILES_BATCH_SIZE),
            pending_keys: HashSet::with_capacity(MBTILES_BATCH_SIZE),
            detected_ext,
            min_zoom: None,
            max_zoom: None,
        })
    }

    /// Sum staged tile payload bytes currently stored in SQLite plus pending batch buffer.
    pub fn staged_tile_bytes(&self) -> u64 {
        let db_bytes: u64 = self
            .conn
            .as_ref()
            .and_then(|conn| {
                conn.query_row(
                    "SELECT COALESCE(SUM(LENGTH(tile_data)), 0) FROM tiles",
                    [],
                    |r| r.get::<_, i64>(0),
                )
                .ok()
            })
            .and_then(|v| u64::try_from(v).ok())
            .unwrap_or(0);
        let pending_bytes: u64 = self.pending.iter().map(|t| t.payload.len() as u64).sum();
        db_bytes.saturating_add(pending_bytes)
    }

    pub fn contains_tile(&self, z: u32, x: u32, y: u32) -> Result<bool, String> {
        if self.pending_keys.contains(&(z, x, y)) {
            return Ok(true);
        }
        let Some(ref conn) = self.conn else {
            return Err("MBTILES_SESSION_CLOSED".to_owned());
        };
        let tms_y = xyz_y_to_tms(z, y);
        let found: Option<i64> = conn
            .query_row(
                "SELECT 1 FROM tiles WHERE zoom_level = ?1 AND tile_column = ?2 AND tile_row = ?3 LIMIT 1",
                params![i64::from(z), i64::from(x), tms_y],
                |row| row.get(0),
            )
            .optional()
            .map_err(|e| format!("MBTILES_CONTAINS_FAILED: {e}"))?;
        Ok(found.is_some())
    }

    pub fn write_tile(
        &mut self,
        z: u32,
        x: u32,
        y: u32,
        payload: &[u8],
        ext: Option<&str>,
    ) -> Result<(), String> {
        if payload.is_empty() {
            return Err("MBTILES_EMPTY_TILE".to_owned());
        }
        if self.detected_ext.is_none() {
            if let Some(e) = ext.filter(|s| !s.is_empty()) {
                self.detected_ext = Some(e.to_owned());
            }
        }
        self.min_zoom = Some(self.min_zoom.map_or(z, |cur| cur.min(z)));
        self.max_zoom = Some(self.max_zoom.map_or(z, |cur| cur.max(z)));

        let tms_y = xyz_y_to_tms(z, y);
        self.pending_keys.insert((z, x, y));
        self.pending.push(PendingMbTile {
            z: i64::from(z),
            x: i64::from(x),
            tms_y,
            payload: payload.to_vec(),
        });

        if self.pending.len() >= MBTILES_BATCH_SIZE {
            self.flush_batch()?;
        }
        Ok(())
    }

    pub fn flush_batch(&mut self) -> Result<(), String> {
        if self.pending.is_empty() {
            return Ok(());
        }
        let Some(ref mut conn) = self.conn else {
            return Err("MBTILES_SESSION_CLOSED".to_owned());
        };
        let tx = conn
            .transaction()
            .map_err(|e| format!("MBTILES_TX_BEGIN_FAILED: {e}"))?;
        {
            let mut stmt = tx
                .prepare_cached(
                    "INSERT OR REPLACE INTO tiles (zoom_level, tile_column, tile_row, tile_data) VALUES (?1, ?2, ?3, ?4)",
                )
                .map_err(|e| format!("MBTILES_PREPARE_FAILED: {e}"))?;
            for tile in &self.pending {
                stmt.execute(params![tile.z, tile.x, tile.tms_y, &tile.payload])
                    .map_err(|e| format!("MBTILES_INSERT_FAILED: {e}"))?;
            }
        }
        if let Some(ref ext) = self.detected_ext {
            tx.execute(
                "INSERT OR REPLACE INTO metadata (name, value) VALUES ('format', ?1)",
                params![ext],
            )
            .map_err(|e| format!("MBTILES_META_FORMAT_FAILED: {e}"))?;
        }
        tx.commit()
            .map_err(|e| format!("MBTILES_TX_COMMIT_FAILED: {e}"))?;
        self.pending.clear();
        self.pending_keys.clear();
        Ok(())
    }

    pub fn pause_and_flush(&mut self) -> Result<(), String> {
        self.flush_batch()?;
        if let Some(ref conn) = self.conn {
            let _ = conn.execute_batch("PRAGMA wal_checkpoint(PASSIVE);");
        }
        Ok(())
    }

    pub fn abort_and_cleanup(mut self) {
        self.pending.clear();
        self.pending_keys.clear();
        drop(self.conn.take());
        remove_mbtiles_part(&self.part_path);
    }

    pub fn finalize(
        mut self,
        name: &str,
        description: &str,
        bounds_wgs84: [f64; 4],
        center_zoom: u32,
        fallback_ext: &str,
        control: Option<&XyzTileControl>,
    ) -> Result<FinalizeOutcome<WriterFinalizeSummary>, String> {
        if control.is_some_and(XyzTileControl::is_cancelled) {
            self.abort_and_cleanup();
            return Ok(FinalizeOutcome::Cancelled);
        }
        if control.is_some_and(XyzTileControl::is_paused) {
            self.pause_and_flush()?;
            return Ok(FinalizeOutcome::Paused);
        }
        self.flush_batch()?;
        let tile_count: u64 = {
            let conn = self
                .conn
                .as_ref()
                .ok_or_else(|| "MBTILES_SESSION_CLOSED".to_owned())?;
            let count: u64 = conn
                .query_row("SELECT COUNT(*) FROM tiles", [], |row| row.get::<_, i64>(0))
                .map_err(|e| format!("MBTILES_COUNT_FAILED: {e}"))?
                .max(0) as u64;
            if count == 0 {
                return Err("MBTILES_NO_TILES: cannot finalize empty MBTiles archive".to_owned());
            }
            let min_z: i64 = conn
                .query_row("SELECT MIN(zoom_level) FROM tiles", [], |row| row.get(0))
                .map_err(|e| format!("MBTILES_MINZ_FAILED: {e}"))?;
            let max_z: i64 = conn
                .query_row("SELECT MAX(zoom_level) FROM tiles", [], |row| row.get(0))
                .map_err(|e| format!("MBTILES_MAXZ_FAILED: {e}"))?;
            let format_val = self.detected_ext.as_deref().unwrap_or(fallback_ext);
            let center_lon = (bounds_wgs84[0] + bounds_wgs84[2]) * 0.5;
            let center_lat = (bounds_wgs84[1] + bounds_wgs84[3]) * 0.5;
            let clamped_cz = i64::from(center_zoom).clamp(min_z, max_z);

            let meta_rows = [
                ("name", name.to_owned()),
                ("type", "baselayer".to_owned()),
                ("version", "1.3".to_owned()),
                ("description", description.to_owned()),
                ("format", format_val.to_owned()),
                (
                    "bounds",
                    format!(
                        "{:.6},{:.6},{:.6},{:.6}",
                        bounds_wgs84[0], bounds_wgs84[1], bounds_wgs84[2], bounds_wgs84[3]
                    ),
                ),
                (
                    "center",
                    format!("{center_lon:.6},{center_lat:.6},{clamped_cz}"),
                ),
                ("minzoom", min_z.to_string()),
                ("maxzoom", max_z.to_string()),
            ];
            for (k, v) in &meta_rows {
                conn.execute(
                    "INSERT OR REPLACE INTO metadata (name, value) VALUES (?1, ?2)",
                    params![k, v],
                )
                .map_err(|e| format!("MBTILES_FINAL_META_FAILED: {e}"))?;
            }
            if control.is_some_and(XyzTileControl::is_cancelled) {
                drop(self.conn.take());
                self.abort_and_cleanup();
                return Ok(FinalizeOutcome::Cancelled);
            }
            if control.is_some_and(XyzTileControl::is_paused) {
                let _ = conn.execute_batch("PRAGMA wal_checkpoint(PASSIVE);");
                return Ok(FinalizeOutcome::Paused);
            }
            // Remove internal resume key and convert WAL -> DELETE so the final
            // `.mbtiles` is a clean standalone single-file SQLite database.
            let _ = conn.execute(
                "DELETE FROM metadata WHERE name = 'eostage_resume_fingerprint'",
                [],
            );
            conn.execute_batch("PRAGMA wal_checkpoint(TRUNCATE); PRAGMA journal_mode = DELETE;")
                .map_err(|e| format!("MBTILES_WAL_CHECKPOINT_FAILED: {e}"))?;
            count
        };

        drop(self.conn.take());

        if control.is_some_and(XyzTileControl::is_cancelled) {
            self.abort_and_cleanup();
            return Ok(FinalizeOutcome::Cancelled);
        }
        if control.is_some_and(XyzTileControl::is_paused) {
            // Restore the resume fingerprint inside `.mbtiles.part` so Resume
            // recognizes all staged tiles and finishes packaging without re-fetching.
            if let Ok(conn) = Connection::open(&self.part_path) {
                let _ = conn.execute(
                    "INSERT OR REPLACE INTO metadata (name, value) VALUES ('eostage_resume_fingerprint', ?1)",
                    params![&self.resume_fingerprint],
                );
            }
            return Ok(FinalizeOutcome::Paused);
        }

        let expected_dev_ino = fs::File::open(&self.part_path)
            .ok()
            .and_then(|f| file_dev_ino(&f));
        atomic_replace_verified_file(
            &self.part_path,
            &self.dest_path,
            expected_dev_ino,
            "MBTILES_RENAME",
        )?;
        let part_str = self.part_path.as_os_str().to_string_lossy();
        let _ = fs::remove_file(PathBuf::from(format!("{part_str}-wal")));
        let _ = fs::remove_file(PathBuf::from(format!("{part_str}-shm")));

        let bytes_written = fs::metadata(&self.dest_path).map(|m| m.len()).unwrap_or(0);
        Ok(FinalizeOutcome::Completed(WriterFinalizeSummary {
            output_path: self.dest_path,
            bytes_written,
            tile_count,
        }))
    }
}

fn preflight_mbtiles_sidecars(part_path: &Path) -> Result<(), String> {
    preflight_safe_output_file(part_path, "MBTILES_PART")?;
    let s = part_path.as_os_str().to_string_lossy();
    preflight_safe_output_file(&PathBuf::from(format!("{s}-wal")), "MBTILES_PART_WAL")?;
    preflight_safe_output_file(&PathBuf::from(format!("{s}-shm")), "MBTILES_PART_SHM")?;
    Ok(())
}

fn open_mbtiles_sqlite(path: &Path) -> Result<Connection, String> {
    preflight_mbtiles_sidecars(path)?;
    let conn = Connection::open(path).map_err(|e| format!("MBTILES_OPEN_FAILED: {e}"))?;
    conn.execute_batch(
        "PRAGMA journal_mode = WAL;
         PRAGMA synchronous = NORMAL;
         PRAGMA cache_size = -8192;
         PRAGMA temp_store = MEMORY;
         CREATE TABLE IF NOT EXISTS metadata (
             name TEXT PRIMARY KEY,
             value TEXT
         );
         CREATE TABLE IF NOT EXISTS tiles (
             zoom_level INTEGER NOT NULL,
             tile_column INTEGER NOT NULL,
             tile_row INTEGER NOT NULL,
             tile_data BLOB NOT NULL,
             PRIMARY KEY (zoom_level, tile_column, tile_row)
         ) WITHOUT ROWID;",
    )
    .map_err(|e| format!("MBTILES_INIT_FAILED: {e}"))?;
    Ok(conn)
}

fn remove_mbtiles_part(part_path: &Path) {
    let _ = fs::remove_file(part_path);
    let s = part_path.as_os_str().to_string_lossy();
    let _ = fs::remove_file(PathBuf::from(format!("{s}-wal")));
    let _ = fs::remove_file(PathBuf::from(format!("{s}-shm")));
}

#[inline]
pub fn xyz_y_to_tms(z: u32, y: u32) -> i64 {
    let max_y = (1u64 << z.min(26)).saturating_sub(1);
    max_y.saturating_sub(u64::from(y)) as i64
}

#[derive(Clone, Debug, Serialize, Deserialize)]
struct RawFolderMeta {
    resume_fingerprint: String,
    owned_by_eostage: bool,
}

/// Streaming `{z}/{x}/{y}.{ext}` raw folder tile writer with resumable
/// fingerprint validation, accurate resume byte/tile accounting, and
/// symlink-safe atomic writes.
pub struct RawFolderTileSession {
    root_dir: PathBuf,
    resume: bool,
    owned_by_eostage: bool,
    tiles_written: u64,
    bytes_written: u64,
}

impl RawFolderTileSession {
    const PROBE_EXTS: [&'static str; 5] = ["png", "jpg", "jpeg", "webp", "pbf"];

    pub fn open_or_resume(
        root_dir: &Path,
        resume_fingerprint: &str,
        resume: bool,
    ) -> Result<Self, String> {
        check_no_symlink_ancestors_io(&root_dir.join("probe.tmp"), "RAW_FOLDER_ROOT")?;
        let existed_before = root_dir.exists();
        if existed_before {
            let meta = fs::symlink_metadata(root_dir)
                .map_err(|e| format!("RAW_FOLDER_META_FAILED: {e}"))?;
            if meta.file_type().is_symlink() {
                return Err("RAW_FOLDER_SYMLINK_REJECTED".to_owned());
            }
            if !meta.is_dir() {
                return Err("RAW_FOLDER_NOT_DIR".to_owned());
            }
        } else {
            fs::create_dir_all(root_dir).map_err(|e| format!("RAW_FOLDER_MKDIR_FAILED: {e}"))?;
        }

        let meta_path = root_dir.join(RAW_FOLDER_META_FILENAME);
        preflight_safe_output_file(&meta_path, "RAW_FOLDER_META")?;

        let existing_meta: Option<RawFolderMeta> = if meta_path.is_file() {
            fs::read(&meta_path)
                .ok()
                .and_then(|bytes| serde_json::from_slice::<RawFolderMeta>(&bytes).ok())
        } else {
            None
        };

        let (effective_resume, owned_by_eostage) = match existing_meta {
            Some(meta) if resume && meta.resume_fingerprint == resume_fingerprint => {
                (true, meta.owned_by_eostage)
            }
            Some(meta) if meta.owned_by_eostage => {
                // Fingerprint mismatch or fresh non-resume run on an owned
                // staging folder: reset staged zoom subdirs cleanly.
                cleanup_owned_raw_folder_contents(root_dir);
                (false, true)
            }
            Some(_) => (false, false),
            None => {
                let is_empty_dir = fs::read_dir(root_dir)
                    .ok()
                    .and_then(|mut it| it.next())
                    .is_none();
                if is_empty_dir {
                    (false, true)
                } else {
                    // Existing non-empty directory without EOStage metadata:
                    // never destructively delete foreign files on cancel.
                    (resume, false)
                }
            }
        };

        if owned_by_eostage {
            let new_meta = RawFolderMeta {
                resume_fingerprint: resume_fingerprint.to_owned(),
                owned_by_eostage: true,
            };
            let serialized = serde_json::to_vec(&new_meta)
                .map_err(|e| format!("RAW_FOLDER_META_SERIALIZE_FAILED: {e}"))?;
            let mut f = open_writable_sidecar_nofollow(&meta_path, false, true, false)?;
            f.write_all(&serialized)
                .map_err(|e| format!("RAW_FOLDER_META_WRITE_FAILED: {e}"))?;
            f.flush()
                .map_err(|e| format!("RAW_FOLDER_META_FLUSH_FAILED: {e}"))?;
        }

        let (initial_tiles, initial_bytes) = if effective_resume && owned_by_eostage {
            count_owned_raw_folder_tiles(root_dir)
        } else {
            (0, 0)
        };

        Ok(Self {
            root_dir: root_dir.to_path_buf(),
            resume: effective_resume,
            owned_by_eostage,
            tiles_written: initial_tiles,
            bytes_written: initial_bytes,
        })
    }

    pub fn contains_tile(&self, z: u32, x: u32, y: u32) -> Result<bool, String> {
        if !self.resume && !self.owned_by_eostage {
            return Ok(false);
        }
        let dir = self.root_dir.join(z.to_string()).join(x.to_string());
        if !dir.is_dir() {
            return Ok(false);
        }
        for ext in Self::PROBE_EXTS {
            let candidate = dir.join(format!("{y}.{ext}"));
            if is_safe_existing_file(&candidate)? {
                let len = fs::metadata(&candidate).map(|m| m.len()).unwrap_or(0);
                if len > 0 {
                    return Ok(true);
                }
            }
        }
        Ok(false)
    }

    pub fn write_tile(
        &mut self,
        z: u32,
        x: u32,
        y: u32,
        payload: &[u8],
        ext: &str,
    ) -> Result<(), String> {
        if payload.is_empty() {
            return Err("RAW_FOLDER_EMPTY_TILE".to_owned());
        }
        let clean_ext = match ext
            .trim()
            .trim_start_matches('.')
            .to_ascii_lowercase()
            .as_str()
        {
            "png" => "png",
            "jpg" | "jpeg" => "jpg",
            "webp" => "webp",
            "pbf" | "mvt" => "pbf",
            _ => "png",
        };
        let dir = self.root_dir.join(z.to_string()).join(x.to_string());
        fs::create_dir_all(&dir).map_err(|e| format!("RAW_FOLDER_SUBDIR_FAILED: {e}"))?;
        let dest = dir.join(format!("{y}.{clean_ext}"));
        let tmp = dir.join(format!(".{y}.{clean_ext}.tmp"));
        preflight_safe_output_file(&dest, "RAW_FOLDER_DEST")?;
        let _ = fs::remove_file(&tmp);
        {
            let mut f = open_writable_sidecar_nofollow(&tmp, true, false, false)?;
            f.write_all(payload)
                .map_err(|e| format!("RAW_FOLDER_TMP_WRITE_FAILED: {e}"))?;
            f.flush()
                .map_err(|e| format!("RAW_FOLDER_TMP_FLUSH_FAILED: {e}"))?;
        }
        let prev_len = fs::symlink_metadata(&dest)
            .ok()
            .filter(|m| m.is_file() && !m.file_type().is_symlink())
            .map(|m| m.len());
        let expected_dev_ino = fs::File::open(&tmp).ok().and_then(|f| file_dev_ino(&f));
        atomic_replace_verified_file(&tmp, &dest, expected_dev_ino, "RAW_FOLDER_RENAME")?;
        if prev_len.is_none() {
            self.tiles_written = self.tiles_written.saturating_add(1);
        }
        self.bytes_written = self
            .bytes_written
            .saturating_sub(prev_len.unwrap_or(0))
            .saturating_add(payload.len() as u64);
        Ok(())
    }

    pub fn pause_and_flush(&mut self) -> Result<(), String> {
        Ok(())
    }

    pub fn finalize(
        self,
        control: Option<&XyzTileControl>,
    ) -> Result<FinalizeOutcome<WriterFinalizeSummary>, String> {
        if control.is_some_and(XyzTileControl::is_cancelled) {
            self.abort_and_cleanup();
            return Ok(FinalizeOutcome::Cancelled);
        }
        if control.is_some_and(XyzTileControl::is_paused) {
            return Ok(FinalizeOutcome::Paused);
        }
        // Keep `.eostage_raw_tile_meta.json` on disk until after
        // `finalize_pending_external_download_task` accepts the completed result
        // so late Cancel/Pause races can distinguish EOStage-owned folders from
        // existing user directories containing foreign files.
        Ok(FinalizeOutcome::Completed(WriterFinalizeSummary {
            output_path: self.root_dir,
            bytes_written: self.bytes_written,
            tile_count: self.tiles_written,
        }))
    }

    pub fn abort_and_cleanup(self) {
        if self.owned_by_eostage {
            cleanup_owned_raw_folder_contents(&self.root_dir);
            let _ = fs::remove_file(self.root_dir.join(RAW_FOLDER_META_FILENAME));
        }
        let _ = fs::remove_dir(&self.root_dir);
    }
}

fn count_owned_raw_folder_tiles(root_dir: &Path) -> (u64, u64) {
    let mut tile_count = 0u64;
    let mut byte_count = 0u64;
    let Ok(z_entries) = fs::read_dir(root_dir) else {
        return (0, 0);
    };
    for z_entry in z_entries.flatten() {
        let z_name = z_entry.file_name();
        let z_str = z_name.to_string_lossy();
        if !(z_str.chars().all(|c| c.is_ascii_digit())
            && z_str.parse::<u32>().is_ok_and(|z| z <= 26))
        {
            continue;
        }
        let z_path = z_entry.path();
        if !fs::symlink_metadata(&z_path)
            .map(|m| m.is_dir() && !m.file_type().is_symlink())
            .unwrap_or(false)
        {
            continue;
        }
        let Ok(x_entries) = fs::read_dir(&z_path) else {
            continue;
        };
        for x_entry in x_entries.flatten() {
            let x_path = x_entry.path();
            if !fs::symlink_metadata(&x_path)
                .map(|m| m.is_dir() && !m.file_type().is_symlink())
                .unwrap_or(false)
            {
                continue;
            }
            let Ok(y_entries) = fs::read_dir(&x_path) else {
                continue;
            };
            for y_entry in y_entries.flatten() {
                let y_path = y_entry.path();
                if let Ok(meta) = fs::symlink_metadata(&y_path) {
                    if meta.is_file() && !meta.file_type().is_symlink() && meta.len() > 0 {
                        let is_tile_ext =
                            y_path
                                .extension()
                                .and_then(|e| e.to_str())
                                .is_some_and(|ext| {
                                    RawFolderTileSession::PROBE_EXTS
                                        .iter()
                                        .any(|allowed| ext.eq_ignore_ascii_case(allowed))
                                });
                        if is_tile_ext {
                            tile_count = tile_count.saturating_add(1);
                            byte_count = byte_count.saturating_add(meta.len());
                        }
                    }
                }
            }
        }
    }
    (tile_count, byte_count)
}

fn cleanup_owned_raw_folder_contents(root_dir: &Path) {
    let Ok(entries) = fs::read_dir(root_dir) else {
        return;
    };
    for entry in entries.flatten() {
        let name = entry.file_name();
        let name_str = name.to_string_lossy();
        // Only remove numeric zoom subdirectories (0..=26) staged by EOStage.
        if name_str.chars().all(|c| c.is_ascii_digit())
            && name_str.parse::<u32>().is_ok_and(|z| z <= 26)
        {
            let path = entry.path();
            if fs::symlink_metadata(&path)
                .map(|m| m.is_dir() && !m.file_type().is_symlink())
                .unwrap_or(false)
            {
                let _ = fs::remove_dir_all(&path);
            }
        }
    }
}

/// Offline Cancel/Delete cleanup helper for paused or failed tasks that have no
/// active worker thread in `XyzTileTaskRegistry`. Acquires `XyzTargetLockGuard`
/// first so it never races with a live worker, and never deletes a finalized
/// archive file.
pub fn cleanup_offline_xyz_sidecars(
    format: XyzExportFormat,
    output_path: &Path,
    tile_cache_dir: Option<&Path>,
) {
    let Ok(_lock) = XyzTargetLockGuard::acquire(output_path) else {
        return;
    };
    if let Some(cache_dir) = tile_cache_dir {
        crate::xyz_tile_task::tile_cache::cleanup_tile_cache_dir(cache_dir);
    }
    match format {
        XyzExportFormat::Pmtiles => {
            PmTilesStreamingSessionV2::remove_sidecars_for_dest(output_path);
        }
        XyzExportFormat::Mbtiles => {
            remove_mbtiles_part(&MbTilesDiskSession::part_path_for(output_path));
        }
        XyzExportFormat::RawFolder => {
            let meta_path = output_path.join(RAW_FOLDER_META_FILENAME);
            let owned = fs::read(&meta_path)
                .ok()
                .and_then(|bytes| serde_json::from_slice::<RawFolderMeta>(&bytes).ok())
                .is_some_and(|meta| meta.owned_by_eostage);
            if owned {
                cleanup_owned_raw_folder_contents(output_path);
                let _ = fs::remove_file(&meta_path);
                let _ = fs::remove_dir(output_path);
            }
        }
        XyzExportFormat::Zip
        | XyzExportFormat::Gtiff
        | XyzExportFormat::Cog
        | XyzExportFormat::Png
        | XyzExportFormat::Jpg
        | XyzExportFormat::Envi
        | XyzExportFormat::Vrt => {
            let base = output_path.as_os_str().to_string_lossy();
            let _ = fs::remove_file(PathBuf::from(format!("{base}.part")));
            let _ = fs::remove_dir_all(PathBuf::from(format!("{base}.stage")));
        }
    }
}

enum WriterSessionInner {
    PmtilesV2(PmTilesStreamingSessionV2),
    Mbtiles(MbTilesDiskSession),
    RawFolder(RawFolderTileSession),
}

/// Unified streaming writer dispatch across direct tile container formats
/// (`pmtiles`, `mbtiles`, `raw_folder`), holding an exclusive
/// `XyzTargetLockGuard` for the lifetime of the session.
pub struct XyzTileWriterSession {
    // Field order matters: `inner` drops before `_lock_guard` so all open file
    // and SQLite handles close before the lock file is unlinked (Windows safe).
    inner: WriterSessionInner,
    _lock_guard: XyzTargetLockGuard,
}

impl XyzTileWriterSession {
    pub fn open(
        format: XyzExportFormat,
        output_path: &Path,
        resume_fingerprint: &str,
        resume: bool,
    ) -> Result<Self, String> {
        let lock_guard = XyzTargetLockGuard::acquire(output_path)?;
        let inner = match format {
            XyzExportFormat::Pmtiles => WriterSessionInner::PmtilesV2(
                PmTilesStreamingSessionV2::open_or_resume(output_path, resume_fingerprint, resume)?,
            ),
            XyzExportFormat::Mbtiles => WriterSessionInner::Mbtiles(
                MbTilesDiskSession::open_or_resume(output_path, resume_fingerprint, resume)?,
            ),
            XyzExportFormat::RawFolder => WriterSessionInner::RawFolder(
                RawFolderTileSession::open_or_resume(output_path, resume_fingerprint, resume)?,
            ),
            other => {
                return Err(format!(
                    "XYZ_WRITER_MISROUTED: format '{}' must use the SQLite-backed mosaic/archive export path",
                    other.as_str()
                ));
            }
        };
        Ok(Self {
            inner,
            _lock_guard: lock_guard,
        })
    }

    pub fn staging_bytes_written(&self) -> u64 {
        match &self.inner {
            WriterSessionInner::PmtilesV2(s) => s.data_cursor(),
            WriterSessionInner::Mbtiles(s) => s.staged_tile_bytes(),
            WriterSessionInner::RawFolder(s) => s.bytes_written,
        }
    }

    pub fn contains_tile(&mut self, z: u32, x: u32, y: u32) -> Result<bool, String> {
        match &mut self.inner {
            WriterSessionInner::PmtilesV2(s) => {
                let z_u8 = u8::try_from(z).map_err(|_| "XYZ_ZOOM_U8_OVERFLOW".to_owned())?;
                s.contains_tile(z_u8, x, y)
            }
            WriterSessionInner::Mbtiles(s) => s.contains_tile(z, x, y),
            WriterSessionInner::RawFolder(s) => s.contains_tile(z, x, y),
        }
    }

    pub fn write_tile(
        &mut self,
        z: u32,
        x: u32,
        y: u32,
        payload: &[u8],
        ext: Option<&str>,
    ) -> Result<(), String> {
        match &mut self.inner {
            WriterSessionInner::PmtilesV2(s) => {
                let z_u8 = u8::try_from(z).map_err(|_| "XYZ_ZOOM_U8_OVERFLOW".to_owned())?;
                s.write_tile(z_u8, x, y, payload)
            }
            WriterSessionInner::Mbtiles(s) => s.write_tile(z, x, y, payload, ext),
            WriterSessionInner::RawFolder(s) => {
                s.write_tile(z, x, y, payload, ext.unwrap_or("png"))
            }
        }
    }

    pub fn pause_and_flush(&mut self) -> Result<(), String> {
        match &mut self.inner {
            WriterSessionInner::PmtilesV2(s) => s.pause_and_flush(),
            WriterSessionInner::Mbtiles(s) => s.pause_and_flush(),
            WriterSessionInner::RawFolder(_) => Ok(()),
        }
    }

    pub fn finalize(
        self,
        name: &str,
        description: &str,
        bounds_wgs84: [f64; 4],
        center_zoom: u32,
        fallback_ext: &str,
        control: Option<&XyzTileControl>,
    ) -> Result<FinalizeOutcome<WriterFinalizeSummary>, String> {
        let Self { inner, _lock_guard } = self;
        match inner {
            WriterSessionInner::PmtilesV2(s) => {
                match s.finalize(
                    PmTilesWriteMetadata {
                        name,
                        description,
                        bounds_wgs84,
                        center_zoom: u8::try_from(center_zoom).unwrap_or(10),
                        fallback_ext,
                    },
                    control,
                )? {
                    FinalizeOutcome::Completed(summary) => {
                        Ok(FinalizeOutcome::Completed(WriterFinalizeSummary {
                            output_path: PathBuf::from(summary.output_path),
                            bytes_written: summary.bytes,
                            tile_count: summary.addressed_tiles_count,
                        }))
                    }
                    FinalizeOutcome::Paused => Ok(FinalizeOutcome::Paused),
                    FinalizeOutcome::Cancelled => Ok(FinalizeOutcome::Cancelled),
                }
            }
            WriterSessionInner::Mbtiles(s) => s.finalize(
                name,
                description,
                bounds_wgs84,
                center_zoom,
                fallback_ext,
                control,
            ),
            WriterSessionInner::RawFolder(s) => s.finalize(control),
        }
    }

    pub fn abort_and_cleanup(self) {
        let Self { inner, _lock_guard } = self;
        match inner {
            WriterSessionInner::PmtilesV2(s) => s.abort_and_cleanup(),
            WriterSessionInner::Mbtiles(s) => s.abort_and_cleanup(),
            WriterSessionInner::RawFolder(s) => s.abort_and_cleanup(),
        }
    }
}

// ============================================================================
// Unified SQLite-Cache-Backed Format Exporters (All 10 Formats)
// ============================================================================

const EPSG3857_WKT: &str = "PROJCS[\"WGS 84 / Pseudo-Mercator\",GEOGCS[\"WGS 84\",DATUM[\"WGS_1984\",SPHEROID[\"WGS 84\",6378137,298.257223563,AUTHORITY[\"EPSG\",\"7030\"]],AUTHORITY[\"EPSG\",\"6326\"]],PRIMEM[\"Greenwich\",0,AUTHORITY[\"EPSG\",\"8901\"]],UNIT[\"degree\",0.0174532925199433,AUTHORITY[\"EPSG\",\"9122\"]],AUTHORITY[\"EPSG\",\"4326\"]],PROJECTION[\"Mercator_1SP\"],PARAMETER[\"central_meridian\",0],PARAMETER[\"scale_factor\",1],PARAMETER[\"false_easting\",0],PARAMETER[\"false_northing\",0],UNIT[\"metre\",1,AUTHORITY[\"EPSG\",\"9001\"]],AXIS[\"Easting\",EAST],AXIS[\"Northing\",NORTH],EXTENSION[\"PROJ4\",\"+proj=merc +a=6378137 +b=6378137 +lat_ts=0 +lon_0=0 +x_0=0 +y_0=0 +k=1 +units=m +nadgrids=@null +wktext +no_defs\"],AUTHORITY[\"EPSG\",\"3857\"]]";

/// Export the target format from a populated `TileCacheDb`.
///
/// - Pure-Rust zero-GDAL path: `gtiff` (`EPSG:3857`), `png` (`EPSG:3857`),
///   `jpg` (`EPSG:3857`), `vrt` (`EPSG:3857`), `zip`, `raw_folder`, `pmtiles`, `mbtiles`.
/// - On-disk GDAL path: `cog`, `envi`, or any raster format with `output_crs != EPSG:3857`.
pub fn export_from_tile_cache(
    spec: &crate::xyz_tile_task::spec::ResolvedXyzTileSpec,
    cache: &mut crate::xyz_tile_task::tile_cache::TileCacheDb,
    base_layer: i64,
    overlay_layer_opt: Option<i64>,
    control: &XyzTileControl,
    tracker: &crate::xyz_tile_task::telemetry::TileProgressTracker,
) -> Result<FinalizeOutcome<WriterFinalizeSummary>, String> {
    if control.is_cancelled() {
        return Ok(FinalizeOutcome::Cancelled);
    }
    if control.is_paused() {
        return Ok(FinalizeOutcome::Paused);
    }

    let is_non_3857 = !spec.output_crs.eq_ignore_ascii_case("EPSG:3857");
    match spec.export_format {
        XyzExportFormat::Gtiff if !is_non_3857 => export_pure_rust_bigtiff_or_grid_vrt(
            spec,
            cache,
            base_layer,
            overlay_layer_opt,
            false,
            control,
            tracker,
        ),
        XyzExportFormat::Vrt if !is_non_3857 => export_pure_rust_bigtiff_or_grid_vrt(
            spec,
            cache,
            base_layer,
            overlay_layer_opt,
            true,
            control,
            tracker,
        ),
        XyzExportFormat::Png if !is_non_3857 => export_pure_rust_png_or_jpg(
            spec,
            cache,
            base_layer,
            overlay_layer_opt,
            false,
            control,
            tracker,
        ),
        XyzExportFormat::Jpg if !is_non_3857 => export_pure_rust_png_or_jpg(
            spec,
            cache,
            base_layer,
            overlay_layer_opt,
            true,
            control,
            tracker,
        ),
        XyzExportFormat::Zip => {
            export_pure_rust_zip(spec, cache, base_layer, overlay_layer_opt, control, tracker)
        }
        XyzExportFormat::Pmtiles | XyzExportFormat::Mbtiles | XyzExportFormat::RawFolder => {
            export_container_from_cache(
                spec,
                cache,
                base_layer,
                overlay_layer_opt,
                control,
                tracker,
            )
        }
        XyzExportFormat::Cog
        | XyzExportFormat::Envi
        | XyzExportFormat::Gtiff
        | XyzExportFormat::Png
        | XyzExportFormat::Jpg
        | XyzExportFormat::Vrt => export_gdal_ondisk_from_cache(
            spec,
            cache,
            base_layer,
            overlay_layer_opt,
            control,
            tracker,
        ),
    }
}

fn fetch_overlay_bytes_for_tile(
    spec: &crate::xyz_tile_task::spec::ResolvedXyzTileSpec,
    cache: &mut crate::xyz_tile_task::tile_cache::TileCacheDb,
    overlay_layer_opt: Option<i64>,
    z: u32,
    x: u32,
    y: u32,
) -> Result<Option<(Vec<u8>, crate::xyz_tile_task::overlay::OverlayTileMapping)>, String> {
    let (Some(ov_layer), Some(ov_key)) = (overlay_layer_opt, spec.overlay_source.as_ref()) else {
        return Ok(None);
    };
    if ov_layer == crate::xyz_tile_task::tile_cache::TILE_LAYER_RECTIFIED_OVERLAY {
        if let Some((ov_bytes, _)) = cache.get_ok_tile(z, x, y, ov_layer)? {
            let identity = crate::xyz_tile_task::overlay::OverlayTileMapping {
                ov_z: z,
                ov_x: x,
                ov_y: y,
                sub_x: 0,
                sub_y: 0,
                zoom_diff: 0,
            };
            return Ok(Some((ov_bytes, identity)));
        }
        return Ok(None);
    }
    let mapping = crate::xyz_tile_task::overlay::map_base_tile_to_overlay(ov_key, z, x, y);
    if let Some((ov_bytes, _)) =
        cache.get_ok_tile(mapping.ov_z, mapping.ov_x, mapping.ov_y, ov_layer)?
    {
        return Ok(Some((ov_bytes, mapping)));
    }
    Ok(None)
}

fn output_bbox_for_spec(spec: &crate::xyz_tile_task::spec::ResolvedXyzTileSpec) -> [f64; 4] {
    if spec.is_gcj02 && !spec.rectify_gcj02 {
        spec.bbox
    } else {
        spec.wgs84_bbox
    }
}

fn output_rings_for_spec(
    spec: &crate::xyz_tile_task::spec::ResolvedXyzTileSpec,
) -> Option<Vec<Vec<[f64; 2]>>> {
    if spec.is_gcj02 && !spec.rectify_gcj02 {
        spec.polygon_rings.clone()
    } else {
        spec.wgs84_polygon_rings.clone()
    }
}

fn output_polygons_for_spec(
    spec: &crate::xyz_tile_task::spec::ResolvedXyzTileSpec,
) -> Option<Vec<PolygonRingsWithHoles>> {
    if spec.is_gcj02 && !spec.rectify_gcj02 {
        spec.aoi_polygons.clone()
    } else {
        spec.wgs84_aoi_polygons.clone()
    }
}

fn zoom_output_path(base_output: &Path, zoom: u32, multi_zoom: bool) -> PathBuf {
    if !multi_zoom {
        return base_output.to_path_buf();
    }
    let stem = base_output
        .file_stem()
        .and_then(|s| s.to_str())
        .unwrap_or("xyz_export");
    let ext = base_output
        .extension()
        .and_then(|e| e.to_str())
        .unwrap_or("tif");
    base_output
        .parent()
        .unwrap_or_else(|| Path::new("."))
        .join(format!("{stem}_z{zoom}.{ext}"))
}

fn export_pure_rust_bigtiff_or_grid_vrt(
    spec: &crate::xyz_tile_task::spec::ResolvedXyzTileSpec,
    cache: &mut crate::xyz_tile_task::tile_cache::TileCacheDb,
    base_layer: i64,
    overlay_layer_opt: Option<i64>,
    force_vrt: bool,
    control: &XyzTileControl,
    tracker: &crate::xyz_tile_task::telemetry::TileProgressTracker,
) -> Result<FinalizeOutcome<WriterFinalizeSummary>, String> {
    use crate::xyz_tile_task::cursor::zoom_tile_range;
    use crate::xyz_tile_task::spec::{
        XYZ_AUTO_GRID_SPLIT_DEFAULT_MAX_PX, XYZ_GRID_SPLIT_MAX_TILES, XYZ_SINGLE_BIGTIFF_MAX_TILES,
    };
    use crate::xyz_tile_task::telemetry::TileDownloadPhase;

    let clip_mask = spec.build_aoi_clip_mask()?;
    let out_bbox = output_bbox_for_spec(spec);
    let multi_zoom = spec.zoom_levels.len() > 1;
    let mut final_primary_path = spec.output_path.clone();
    let mut total_bytes_written = 0u64;
    let mut total_tiles_written = 0u64;

    for &z in &spec.zoom_levels {
        if control.is_cancelled() {
            return Ok(FinalizeOutcome::Cancelled);
        }
        if control.is_paused() {
            return Ok(FinalizeOutcome::Paused);
        }
        let (x_min, x_max, y_min, y_max) = zoom_tile_range(out_bbox, z);
        let tiles_x = u64::from(x_max - x_min) + 1;
        let tiles_y = u64::from(y_max - y_min) + 1;
        let grid_tiles = tiles_x
            .checked_mul(tiles_y)
            .ok_or_else(|| "XYZ_GRID_OVERFLOW: tile grid dimensions overflow".to_owned())?;

        if grid_tiles > XYZ_GRID_SPLIT_MAX_TILES {
            return Err(format!(
                "XYZ_TILES_LIMIT_EXCEEDED: requested {grid_tiles} tiles exceeds grid-split ceiling {XYZ_GRID_SPLIT_MAX_TILES}"
            ));
        }

        let use_grid_split = force_vrt
            || grid_tiles > XYZ_SINGLE_BIGTIFF_MAX_TILES
            || spec.grid_split_max_px.is_some();

        if use_grid_split {
            let max_part_px = spec.grid_split_max_px.unwrap_or(if force_vrt {
                16_384
            } else {
                XYZ_AUTO_GRID_SPLIT_DEFAULT_MAX_PX
            });
            let parts = insar_gis::plan_grid_split(x_min, x_max, y_min, y_max, max_part_px)
                .map_err(|e| format!("XYZ_GRID_SPLIT_PLAN_FAILED: {e}"))?;

            let vrt_target = if force_vrt {
                zoom_output_path(&spec.output_path, z, multi_zoom)
            } else {
                zoom_output_path(&spec.output_path, z, multi_zoom).with_extension("vrt")
            };
            preflight_safe_output_file(&vrt_target, "XYZ_VRT_DEST")?;
            let vrt_stem = vrt_target
                .file_stem()
                .and_then(|s| s.to_str())
                .unwrap_or("xyz_mosaic")
                .to_owned();
            let out_parent = vrt_target
                .parent()
                .filter(|p| !p.as_os_str().is_empty())
                .unwrap_or_else(|| Path::new("."));
            fs::create_dir_all(out_parent).map_err(|e| format!("XYZ_VRT_MKDIR_FAILED: {e}"))?;

            let mut vrt_sources: Vec<insar_gis::VrtMosaicSource> = Vec::with_capacity(parts.len());
            let mut stitched_done = 0u64;
            tracker.set_stage_progress(TileDownloadPhase::Stitching, 0, grid_tiles, None);

            let mut created_part_paths: Vec<PathBuf> = Vec::new();
            let mut any_has_mask = false;

            for part in &parts {
                if control.is_cancelled() {
                    for p in &created_part_paths {
                        let _ = fs::remove_file(p);
                    }
                    return Ok(FinalizeOutcome::Cancelled);
                }
                if control.is_paused() {
                    for p in &created_part_paths {
                        let _ = fs::remove_file(p);
                    }
                    return Ok(FinalizeOutcome::Paused);
                }

                let part_filename = part.file_name(&vrt_stem);
                let part_dest = out_parent.join(&part_filename);
                preflight_safe_output_file(&part_dest, "XYZ_BIGTIFF_PART_DEST")?;
                let part_stage = out_parent.join(format!(".{part_filename}.part"));
                let _ = fs::remove_file(&part_stage);

                let bt_spec = insar_gis::BigTiffSpec::from_xyz_grid(
                    z,
                    part.min_x,
                    part.max_x,
                    part.min_y,
                    part.max_y,
                    spec.compression,
                    spec.build_pyramids,
                )
                .map_err(|e| format!("XYZ_BIGTIFF_SPEC_FAILED: {e}"))?
                .with_clip_mask(clip_mask.clone())
                .with_source_label(Some(spec.effective_source_key.clone()));

                let mut writer = insar_gis::BigTiffWriter::create(&part_stage, bt_spec)
                    .map_err(|e| format!("XYZ_BIGTIFF_CREATE_FAILED: {e}"))?;

                let mut part_written = 0u64;
                for ty in part.min_y..=part.max_y {
                    for tx in part.min_x..=part.max_x {
                        if control.is_cancelled() {
                            drop(writer);
                            let _ = fs::remove_file(&part_stage);
                            for p in &created_part_paths {
                                let _ = fs::remove_file(p);
                            }
                            return Ok(FinalizeOutcome::Cancelled);
                        }
                        let col = tx - part.min_x;
                        let row = ty - part.min_y;
                        if let Some((base_bytes, _)) = cache.get_ok_tile(z, tx, ty, base_layer)? {
                            let ov_owned = fetch_overlay_bytes_for_tile(
                                spec,
                                cache,
                                overlay_layer_opt,
                                z,
                                tx,
                                ty,
                            )?;
                            let ov_ref = ov_owned
                                .as_ref()
                                .map(|(b, m)| (b.as_slice(), m.sub_x, m.sub_y, m.zoom_diff));
                            match writer
                                .write_tile_encoded(col, row, &base_bytes, ov_ref)
                                .map_err(|e| format!("XYZ_BIGTIFF_TILE_WRITE_FAILED: {e}"))?
                            {
                                insar_gis::TileWriteOutcome::Written { .. } => {
                                    part_written = part_written.saturating_add(1);
                                }
                                insar_gis::TileWriteOutcome::SkippedSparse => {}
                            }
                        } else {
                            writer
                                .mark_tile_sparse(col, row)
                                .map_err(|e| format!("XYZ_BIGTIFF_SPARSE_FAILED: {e}"))?;
                        }
                        stitched_done = stitched_done.saturating_add(1);
                        tracker.set_stage_progress(
                            TileDownloadPhase::Stitching,
                            stitched_done,
                            grid_tiles,
                            None,
                        );
                    }
                }

                let report = match writer.finalize_with_progress(|ov_prog| {
                    if control.is_cancelled() {
                        return Err(insar_gis::BigTiffError::Cancelled);
                    }
                    tracker.set_stage_progress(
                        TileDownloadPhase::BuildingOverviews,
                        ov_prog.tiles_done,
                        ov_prog.tiles_total,
                        None,
                    );
                    Ok(())
                }) {
                    Ok(rep) => rep,
                    Err(insar_gis::BigTiffError::Cancelled) => {
                        let _ = fs::remove_file(&part_stage);
                        for p in &created_part_paths {
                            let _ = fs::remove_file(p);
                        }
                        return Ok(FinalizeOutcome::Cancelled);
                    }
                    Err(e) => {
                        let _ = fs::remove_file(&part_stage);
                        return Err(format!("XYZ_BIGTIFF_FINALIZE_FAILED: {e}"));
                    }
                };

                let exp_dev_ino = fs::File::open(&part_stage)
                    .ok()
                    .and_then(|f| file_dev_ino(&f));
                atomic_replace_verified_file(
                    &part_stage,
                    &part_dest,
                    exp_dev_ino,
                    "XYZ_BIGTIFF_PART_PUBLISH",
                )?;
                created_part_paths.push(part_dest);
                total_bytes_written = total_bytes_written.saturating_add(report.total_bytes);
                total_tiles_written = total_tiles_written.saturating_add(part_written);
                any_has_mask |= report.has_transparency_mask;

                vrt_sources.push(insar_gis::VrtMosaicSource {
                    relative_filename: part_filename,
                    src_width: part.width,
                    src_height: part.height,
                    dst_x_off: part.dst_pixel_x,
                    dst_y_off: part.dst_pixel_y,
                });
            }

            tracker.set_stage_progress(TileDownloadPhase::Finalizing, 0, 1, None);
            let res = insar_gis::epsg3857_resolution(z);
            let tile_span = (insar_gis::BIGTIFF_TILE_SIZE as f64) * res;
            let origin_x = -insar_gis::EPSG3857_ORIGIN_SHIFT + f64::from(x_min) * tile_span;
            let origin_y = insar_gis::EPSG3857_ORIGIN_SHIFT - f64::from(y_min) * tile_span;
            let gt = [origin_x, res, 0.0, origin_y, 0.0, -res];
            let total_w = tiles_x * (insar_gis::BIGTIFF_TILE_SIZE as u64);
            let total_h = tiles_y * (insar_gis::BIGTIFF_TILE_SIZE as u64);
            let band_count = u32::from(spec.compression.samples_per_pixel());

            let vrt_stage = out_parent.join(format!(".{vrt_stem}.vrt.part"));
            let _ = fs::remove_file(&vrt_stage);
            insar_gis::write_vrt_mosaic_index(
                &vrt_stage,
                total_w,
                total_h,
                gt,
                band_count,
                any_has_mask,
                &vrt_sources,
            )
            .map_err(|e| format!("XYZ_VRT_WRITE_FAILED: {e}"))?;
            let exp_dev_ino = fs::File::open(&vrt_stage)
                .ok()
                .and_then(|f| file_dev_ino(&f));
            atomic_replace_verified_file(&vrt_stage, &vrt_target, exp_dev_ino, "XYZ_VRT_PUBLISH")?;
            let vrt_len = fs::metadata(&vrt_target).map(|m| m.len()).unwrap_or(0);
            total_bytes_written = total_bytes_written.saturating_add(vrt_len);
            final_primary_path = vrt_target;
            tracker.set_stage_progress(TileDownloadPhase::Finalizing, 1, 1, None);
        } else {
            let dest_tif = zoom_output_path(&spec.output_path, z, multi_zoom);
            preflight_safe_output_file(&dest_tif, "XYZ_BIGTIFF_DEST")?;
            if let Some(parent) = dest_tif.parent() {
                fs::create_dir_all(parent).map_err(|e| format!("XYZ_BIGTIFF_MKDIR_FAILED: {e}"))?;
            }
            let stage_tif =
                PathBuf::from(format!("{}.part", dest_tif.as_os_str().to_string_lossy()));
            let _ = fs::remove_file(&stage_tif);

            let bt_spec = insar_gis::BigTiffSpec::from_xyz_grid(
                z,
                x_min,
                x_max,
                y_min,
                y_max,
                spec.compression,
                spec.build_pyramids,
            )
            .map_err(|e| format!("XYZ_BIGTIFF_SPEC_FAILED: {e}"))?
            .with_clip_mask(clip_mask.clone())
            .with_source_label(Some(spec.effective_source_key.clone()));

            let mut writer = insar_gis::BigTiffWriter::create(&stage_tif, bt_spec)
                .map_err(|e| format!("XYZ_BIGTIFF_CREATE_FAILED: {e}"))?;

            let mut stitched_done = 0u64;
            tracker.set_stage_progress(TileDownloadPhase::Stitching, 0, grid_tiles, None);

            for ty in y_min..=y_max {
                for tx in x_min..=x_max {
                    if control.is_cancelled() {
                        drop(writer);
                        let _ = fs::remove_file(&stage_tif);
                        return Ok(FinalizeOutcome::Cancelled);
                    }
                    if control.is_paused() {
                        drop(writer);
                        let _ = fs::remove_file(&stage_tif);
                        return Ok(FinalizeOutcome::Paused);
                    }
                    let col = tx - x_min;
                    let row = ty - y_min;
                    if let Some((base_bytes, _)) = cache.get_ok_tile(z, tx, ty, base_layer)? {
                        let ov_owned = fetch_overlay_bytes_for_tile(
                            spec,
                            cache,
                            overlay_layer_opt,
                            z,
                            tx,
                            ty,
                        )?;
                        let ov_ref = ov_owned
                            .as_ref()
                            .map(|(b, m)| (b.as_slice(), m.sub_x, m.sub_y, m.zoom_diff));
                        match writer
                            .write_tile_encoded(col, row, &base_bytes, ov_ref)
                            .map_err(|e| format!("XYZ_BIGTIFF_TILE_WRITE_FAILED: {e}"))?
                        {
                            insar_gis::TileWriteOutcome::Written { .. } => {
                                total_tiles_written = total_tiles_written.saturating_add(1);
                            }
                            insar_gis::TileWriteOutcome::SkippedSparse => {}
                        }
                    } else {
                        writer
                            .mark_tile_sparse(col, row)
                            .map_err(|e| format!("XYZ_BIGTIFF_SPARSE_FAILED: {e}"))?;
                    }
                    stitched_done = stitched_done.saturating_add(1);
                    tracker.set_stage_progress(
                        TileDownloadPhase::Stitching,
                        stitched_done,
                        grid_tiles,
                        None,
                    );
                }
            }

            let report = match writer.finalize_with_progress(|ov_prog| {
                if control.is_cancelled() {
                    return Err(insar_gis::BigTiffError::Cancelled);
                }
                tracker.set_stage_progress(
                    TileDownloadPhase::BuildingOverviews,
                    ov_prog.tiles_done,
                    ov_prog.tiles_total,
                    None,
                );
                Ok(())
            }) {
                Ok(rep) => rep,
                Err(insar_gis::BigTiffError::Cancelled) => {
                    let _ = fs::remove_file(&stage_tif);
                    return Ok(FinalizeOutcome::Cancelled);
                }
                Err(e) => {
                    let _ = fs::remove_file(&stage_tif);
                    return Err(format!("XYZ_BIGTIFF_FINALIZE_FAILED: {e}"));
                }
            };

            tracker.set_stage_progress(TileDownloadPhase::Finalizing, 0, 1, None);
            let exp_dev_ino = fs::File::open(&stage_tif)
                .ok()
                .and_then(|f| file_dev_ino(&f));
            atomic_replace_verified_file(
                &stage_tif,
                &dest_tif,
                exp_dev_ino,
                "XYZ_BIGTIFF_PUBLISH",
            )?;
            total_bytes_written = total_bytes_written.saturating_add(report.total_bytes);
            final_primary_path = dest_tif;
            tracker.set_stage_progress(TileDownloadPhase::Finalizing, 1, 1, None);
        }
    }

    Ok(FinalizeOutcome::Completed(WriterFinalizeSummary {
        output_path: final_primary_path,
        bytes_written: total_bytes_written,
        tile_count: total_tiles_written,
    }))
}

fn export_pure_rust_png_or_jpg(
    spec: &crate::xyz_tile_task::spec::ResolvedXyzTileSpec,
    cache: &mut crate::xyz_tile_task::tile_cache::TileCacheDb,
    base_layer: i64,
    overlay_layer_opt: Option<i64>,
    is_jpg: bool,
    control: &XyzTileControl,
    tracker: &crate::xyz_tile_task::telemetry::TileProgressTracker,
) -> Result<FinalizeOutcome<WriterFinalizeSummary>, String> {
    use crate::xyz_tile_task::cursor::zoom_tile_range;
    use crate::xyz_tile_task::spec::XYZ_SINGLE_IMAGE_MAX_TILES;
    use crate::xyz_tile_task::telemetry::TileDownloadPhase;

    let clip_mask = spec.build_aoi_clip_mask()?;
    let out_bbox = output_bbox_for_spec(spec);
    let multi_zoom = spec.zoom_levels.len() > 1;
    let mut final_primary_path = spec.output_path.clone();
    let mut total_bytes_written = 0u64;
    let mut total_tiles_written = 0u64;

    for &z in &spec.zoom_levels {
        if control.is_cancelled() {
            return Ok(FinalizeOutcome::Cancelled);
        }
        if control.is_paused() {
            return Ok(FinalizeOutcome::Paused);
        }
        let (x_min, x_max, y_min, y_max) = zoom_tile_range(out_bbox, z);
        let tiles_x = u64::from(x_max - x_min) + 1;
        let tiles_y = u64::from(y_max - y_min) + 1;
        let grid_tiles = tiles_x
            .checked_mul(tiles_y)
            .ok_or_else(|| "XYZ_IMAGE_GRID_OVERFLOW".to_owned())?;
        if grid_tiles > XYZ_SINGLE_IMAGE_MAX_TILES {
            return Err(format!(
                "XYZ_PNG_JPG_TILE_LIMIT_EXCEEDED: PNG/JPG export supports at most {XYZ_SINGLE_IMAGE_MAX_TILES} tiles (got {grid_tiles}); use GeoTIFF (BigTIFF) for larger areas"
            ));
        }

        let width_u64 = tiles_x * (insar_gis::BIGTIFF_TILE_SIZE as u64);
        let height_u64 = tiles_y * (insar_gis::BIGTIFF_TILE_SIZE as u64);
        if is_jpg && (width_u64 > MAX_JPEG_AXIS_PX || height_u64 > MAX_JPEG_AXIS_PX) {
            return Err(format!(
                "XYZ_IMAGE_CANVAS_TOO_LARGE: JPEG export dimensions {width_u64}x{height_u64} exceed JPEG single-axis limit ({MAX_JPEG_AXIS_PX} px); use GeoTIFF (BigTIFF) for streaming export"
            ));
        }
        let total_px = width_u64.saturating_mul(height_u64);
        if total_px == 0 || total_px > MAX_SINGLE_PNG_JPG_PIXELS {
            return Err(format!(
                "XYZ_IMAGE_CANVAS_TOO_LARGE: stitched {}x{} ({total_px} px) exceeds safe single PNG/JPG canvas budget ({MAX_SINGLE_PNG_JPG_PIXELS} px); use GeoTIFF (BigTIFF) for streaming export",
                width_u64, height_u64
            ));
        }
        let width = width_u64 as usize;
        let height = height_u64 as usize;

        let dest_img = zoom_output_path(&spec.output_path, z, multi_zoom);
        let world_ext = if is_jpg { "jgw" } else { "pgw" };
        let dest_world = dest_img.with_extension(world_ext);
        let dest_prj = dest_img.with_extension("prj");
        preflight_safe_output_file(&dest_img, "XYZ_IMAGE_DEST")?;
        preflight_safe_output_file(&dest_world, "XYZ_WORLD_DEST")?;
        preflight_safe_output_file(&dest_prj, "XYZ_PRJ_DEST")?;
        if let Some(parent) = dest_img.parent() {
            fs::create_dir_all(parent).map_err(|e| format!("XYZ_IMAGE_MKDIR_FAILED: {e}"))?;
        }

        let pixel_res = insar_gis::epsg3857_resolution(z);
        let tile_span = (insar_gis::BIGTIFF_TILE_SIZE as f64) * pixel_res;
        let origin_x = -insar_gis::EPSG3857_ORIGIN_SHIFT + f64::from(x_min) * tile_span;
        let origin_y = insar_gis::EPSG3857_ORIGIN_SHIFT - f64::from(y_min) * tile_span;

        let mut canvas_rgba = vec![0u8; width * height * 4];
        let mut tile_mask = vec![255u8; insar_gis::BIGTIFF_TILE_PIXELS];
        let mut stitched_done = 0u64;
        tracker.set_stage_progress(TileDownloadPhase::Stitching, 0, grid_tiles, None);

        for ty in y_min..=y_max {
            for tx in x_min..=x_max {
                if control.is_cancelled() {
                    return Ok(FinalizeOutcome::Cancelled);
                }
                if control.is_paused() {
                    return Ok(FinalizeOutcome::Paused);
                }
                let col = (tx - x_min) as usize;
                let row = (ty - y_min) as usize;
                if let Some((base_bytes, _)) = cache.get_ok_tile(z, tx, ty, base_layer)? {
                    let ov_owned =
                        fetch_overlay_bytes_for_tile(spec, cache, overlay_layer_opt, z, tx, ty)?;
                    let ov_ref = ov_owned.as_ref().map(|(b, m)| (b.as_slice(), *m));
                    let mut tile_rgba =
                        crate::xyz_tile_task::overlay::decode_and_composite_256_rgba(
                            &base_bytes,
                            ov_ref,
                        )?;

                    let mut keep_tile = true;
                    if let Some(ref clip) = clip_mask {
                        let left_x = origin_x + (col as f64) * tile_span;
                        let top_y = origin_y - (row as f64) * tile_span;
                        match clip.classify_tile_bbox([
                            left_x,
                            top_y - tile_span,
                            left_x + tile_span,
                            top_y,
                        ]) {
                            insar_gis::TileClipClassification::Outside => {
                                keep_tile = false;
                            }
                            insar_gis::TileClipClassification::InsideOpaque => {}
                            insar_gis::TileClipClassification::Boundary => {
                                let inside = clip.rasterize_tile_256(
                                    left_x,
                                    top_y,
                                    pixel_res,
                                    &mut tile_mask,
                                );
                                if inside == 0 {
                                    keep_tile = false;
                                } else if inside < insar_gis::BIGTIFF_TILE_PIXELS {
                                    insar_gis::apply_mask_to_rgba(&mut tile_rgba, &tile_mask);
                                }
                            }
                        }
                    }

                    if keep_tile {
                        let dst_x0 = col * insar_gis::BIGTIFF_TILE_SIZE;
                        let dst_y0 = row * insar_gis::BIGTIFF_TILE_SIZE;
                        for r in 0..insar_gis::BIGTIFF_TILE_SIZE {
                            let src_off = r * insar_gis::BIGTIFF_TILE_SIZE * 4;
                            let dst_off = ((dst_y0 + r) * width + dst_x0) * 4;
                            canvas_rgba[dst_off..dst_off + insar_gis::BIGTIFF_TILE_SIZE * 4]
                                .copy_from_slice(
                                    &tile_rgba[src_off..src_off + insar_gis::BIGTIFF_TILE_SIZE * 4],
                                );
                        }
                        total_tiles_written = total_tiles_written.saturating_add(1);
                    }
                }
                stitched_done = stitched_done.saturating_add(1);
                tracker.set_stage_progress(
                    TileDownloadPhase::Stitching,
                    stitched_done,
                    grid_tiles,
                    None,
                );
            }
        }

        tracker.set_stage_progress(TileDownloadPhase::Packaging, 0, 1, None);
        let encoded_bytes = if is_jpg {
            let mut rgb = vec![0u8; width * height * 3];
            let mut mask = vec![0u8; width * height];
            let mut any_transparent = false;
            for i in 0..(width * height) {
                let a = canvas_rgba[i * 4 + 3];
                if a == 0 {
                    any_transparent = true;
                    mask[i] = 0;
                    rgb[i * 3] = 255;
                    rgb[i * 3 + 1] = 255;
                    rgb[i * 3 + 2] = 255;
                } else {
                    mask[i] = 255;
                    rgb[i * 3] = canvas_rgba[i * 4];
                    rgb[i * 3 + 1] = canvas_rgba[i * 4 + 1];
                    rgb[i * 3 + 2] = canvas_rgba[i * 4 + 2];
                }
            }
            if any_transparent {
                insar_gis::bleed_rgb_into_masked_pixels(&mut rgb, &mask, width, height);
            }
            insar_gis::encode_jpeg_ycbcr420_rgb(&rgb, width, height, 75)
                .map_err(|e| format!("XYZ_JPG_ENCODE_FAILED: {e}"))?
        } else {
            insar_gis::encode_rgba_png_bytes(width as u32, height as u32, &canvas_rgba, true)
                .map_err(|e| format!("XYZ_PNG_ENCODE_FAILED: {e}"))?
        };
        tracker.set_stage_progress(TileDownloadPhase::Packaging, 1, 1, None);

        tracker.set_stage_progress(TileDownloadPhase::Finalizing, 0, 1, None);
        let world_text = format!(
            "{:.12}\n0.0\n0.0\n{:.12}\n{:.12}\n{:.12}\n",
            pixel_res,
            -pixel_res,
            origin_x + 0.5 * pixel_res,
            origin_y - 0.5 * pixel_res
        );
        write_file_atomically(&dest_img, &encoded_bytes, "XYZ_IMAGE_PUBLISH")?;
        write_file_atomically(&dest_world, world_text.as_bytes(), "XYZ_WORLD_PUBLISH")?;
        write_file_atomically(&dest_prj, EPSG3857_WKT.as_bytes(), "XYZ_PRJ_PUBLISH")?;

        total_bytes_written = total_bytes_written
            .saturating_add(encoded_bytes.len() as u64)
            .saturating_add(world_text.len() as u64)
            .saturating_add(EPSG3857_WKT.len() as u64);
        final_primary_path = dest_img;
        tracker.set_stage_progress(TileDownloadPhase::Finalizing, 1, 1, None);
    }

    Ok(FinalizeOutcome::Completed(WriterFinalizeSummary {
        output_path: final_primary_path,
        bytes_written: total_bytes_written,
        tile_count: total_tiles_written,
    }))
}

fn export_pure_rust_zip(
    spec: &crate::xyz_tile_task::spec::ResolvedXyzTileSpec,
    cache: &mut crate::xyz_tile_task::tile_cache::TileCacheDb,
    base_layer: i64,
    overlay_layer_opt: Option<i64>,
    control: &XyzTileControl,
    tracker: &crate::xyz_tile_task::telemetry::TileProgressTracker,
) -> Result<FinalizeOutcome<WriterFinalizeSummary>, String> {
    use crate::xyz_tile_task::cursor::XyzTileCursor;
    use crate::xyz_tile_task::telemetry::TileDownloadPhase;

    preflight_safe_output_file(&spec.output_path, "XYZ_ZIP_DEST")?;
    if let Some(parent) = spec.output_path.parent() {
        fs::create_dir_all(parent).map_err(|e| format!("XYZ_ZIP_MKDIR_FAILED: {e}"))?;
    }
    let stage_path = PathBuf::from(format!(
        "{}.part",
        spec.output_path.as_os_str().to_string_lossy()
    ));
    let _ = fs::remove_file(&stage_path);

    let out_bbox = output_bbox_for_spec(spec);
    let out_polygons = output_polygons_for_spec(spec);
    let cursor = XyzTileCursor::new_with_polygons(out_bbox, out_polygons, spec.zoom_levels.clone());
    let total_tiles = cursor.count_total_tiles();
    tracker.set_stage_progress(TileDownloadPhase::Packaging, 0, total_tiles, None);

    let mut written_tiles = 0u64;
    let mut processed = 0u64;
    {
        let file = open_writable_sidecar_nofollow(&stage_path, true, false, false)?;
        let mut zw = zip::ZipWriter::new(file);
        let stored_opts = zip::write::SimpleFileOptions::default()
            .compression_method(zip::CompressionMethod::Stored);
        let deflated_opts = zip::write::SimpleFileOptions::default()
            .compression_method(zip::CompressionMethod::Deflated);

        for (z, x, y) in cursor {
            if control.is_cancelled() {
                drop(zw);
                let _ = fs::remove_file(&stage_path);
                return Ok(FinalizeOutcome::Cancelled);
            }
            if control.is_paused() {
                drop(zw);
                let _ = fs::remove_file(&stage_path);
                return Ok(FinalizeOutcome::Paused);
            }
            if let Some((base_bytes, ext_opt)) = cache.get_ok_tile(z, x, y, base_layer)? {
                let (payload, ext) = if overlay_layer_opt.is_some() {
                    let ov_owned =
                        fetch_overlay_bytes_for_tile(spec, cache, overlay_layer_opt, z, x, y)?;
                    if let Some((ov_bytes, mapping)) = ov_owned {
                        let composited =
                            crate::xyz_tile_task::overlay::composite_tile_to_png_bytes(
                                &base_bytes,
                                Some((&ov_bytes, mapping)),
                            )?;
                        (composited, "png".to_owned())
                    } else {
                        (base_bytes, ext_opt.unwrap_or_else(|| "png".to_owned()))
                    }
                } else {
                    (base_bytes, ext_opt.unwrap_or_else(|| "png".to_owned()))
                };
                let entry_name = format!("{z}/{x}/{y}.{ext}");
                zw.start_file(&entry_name, stored_opts)
                    .map_err(|e| format!("XYZ_ZIP_START_ENTRY_FAILED: {e}"))?;
                zw.write_all(&payload)
                    .map_err(|e| format!("XYZ_ZIP_WRITE_ENTRY_FAILED: {e}"))?;
                written_tiles = written_tiles.saturating_add(1);
            }
            processed = processed.saturating_add(1);
            tracker.set_stage_progress(TileDownloadPhase::Packaging, processed, total_tiles, None);
        }

        let manifest = serde_json::json!({
            "source_key": spec.effective_source_key,
            "zoom_levels": spec.zoom_levels,
            "bbox_wgs84": spec.wgs84_bbox,
            "crs": spec.output_crs,
            "tile_count": written_tiles,
        });
        let manifest_bytes = serde_json::to_vec_pretty(&manifest)
            .map_err(|e| format!("XYZ_ZIP_MANIFEST_SERIALIZE_FAILED: {e}"))?;
        zw.start_file("metadata.json", deflated_opts)
            .map_err(|e| format!("XYZ_ZIP_MANIFEST_START_FAILED: {e}"))?;
        zw.write_all(&manifest_bytes)
            .map_err(|e| format!("XYZ_ZIP_MANIFEST_WRITE_FAILED: {e}"))?;

        let mut finished_file = zw
            .finish()
            .map_err(|e| format!("XYZ_ZIP_FINISH_FAILED: {e}"))?;
        finished_file
            .flush()
            .map_err(|e| format!("XYZ_ZIP_FLUSH_FAILED: {e}"))?;
        finished_file
            .sync_all()
            .map_err(|e| format!("XYZ_ZIP_SYNC_FAILED: {e}"))?;
        // File handle drops here before atomic rename (Windows-safe).
    }

    tracker.set_stage_progress(TileDownloadPhase::Finalizing, 0, 1, None);
    let exp_dev_ino = fs::File::open(&stage_path)
        .ok()
        .and_then(|f| file_dev_ino(&f));
    atomic_replace_verified_file(
        &stage_path,
        &spec.output_path,
        exp_dev_ino,
        "XYZ_ZIP_PUBLISH",
    )?;
    let bytes_written = fs::metadata(&spec.output_path)
        .map(|m| m.len())
        .unwrap_or(0);
    tracker.set_stage_progress(TileDownloadPhase::Finalizing, 1, 1, None);

    Ok(FinalizeOutcome::Completed(WriterFinalizeSummary {
        output_path: spec.output_path.clone(),
        bytes_written,
        tile_count: written_tiles,
    }))
}

fn export_container_from_cache(
    spec: &crate::xyz_tile_task::spec::ResolvedXyzTileSpec,
    cache: &mut crate::xyz_tile_task::tile_cache::TileCacheDb,
    base_layer: i64,
    overlay_layer_opt: Option<i64>,
    control: &XyzTileControl,
    tracker: &crate::xyz_tile_task::telemetry::TileProgressTracker,
) -> Result<FinalizeOutcome<WriterFinalizeSummary>, String> {
    use crate::xyz_tile_task::cursor::XyzTileCursor;
    use crate::xyz_tile_task::telemetry::TileDownloadPhase;

    let out_bbox = output_bbox_for_spec(spec);
    let out_polygons = output_polygons_for_spec(spec);
    let cursor = XyzTileCursor::new_with_polygons(out_bbox, out_polygons, spec.zoom_levels.clone());
    let total_tiles = cursor.count_total_tiles();

    // Open the target container writer directly without acquiring a duplicate
    // target lock (the caller already holds `XyzTargetLockGuard` on `spec.output_path`).
    let mut inner = match spec.export_format {
        XyzExportFormat::Pmtiles => {
            WriterSessionInner::PmtilesV2(PmTilesStreamingSessionV2::open_or_resume(
                &spec.output_path,
                &spec.resume_fingerprint,
                false,
            )?)
        }
        XyzExportFormat::Mbtiles => WriterSessionInner::Mbtiles(
            MbTilesDiskSession::open_or_resume(&spec.output_path, &spec.resume_fingerprint, false)?,
        ),
        XyzExportFormat::RawFolder => {
            WriterSessionInner::RawFolder(RawFolderTileSession::open_or_resume(
                &spec.output_path,
                &spec.resume_fingerprint,
                false,
            )?)
        }
        other => {
            return Err(format!("XYZ_CONTAINER_INVALID_FORMAT: {}", other.as_str()));
        }
    };

    tracker.set_stage_progress(TileDownloadPhase::Packaging, 0, total_tiles, None);
    let mut processed = 0u64;
    for (z, x, y) in cursor {
        if control.is_cancelled() {
            match inner {
                WriterSessionInner::PmtilesV2(s) => s.abort_and_cleanup(),
                WriterSessionInner::Mbtiles(s) => s.abort_and_cleanup(),
                WriterSessionInner::RawFolder(s) => s.abort_and_cleanup(),
            }
            return Ok(FinalizeOutcome::Cancelled);
        }
        if control.is_paused() {
            match inner {
                WriterSessionInner::PmtilesV2(mut s) => {
                    let _ = s.pause_and_flush();
                }
                WriterSessionInner::Mbtiles(mut s) => {
                    let _ = s.pause_and_flush();
                }
                WriterSessionInner::RawFolder(_) => {}
            }
            return Ok(FinalizeOutcome::Paused);
        }
        if let Some((base_bytes, ext_opt)) = cache.get_ok_tile(z, x, y, base_layer)? {
            let (payload, ext_str) = if overlay_layer_opt.is_some() {
                let ov_owned =
                    fetch_overlay_bytes_for_tile(spec, cache, overlay_layer_opt, z, x, y)?;
                if let Some((ov_bytes, mapping)) = ov_owned {
                    let composited = crate::xyz_tile_task::overlay::composite_tile_to_png_bytes(
                        &base_bytes,
                        Some((&ov_bytes, mapping)),
                    )?;
                    (composited, Some("png".to_owned()))
                } else {
                    (base_bytes, ext_opt)
                }
            } else {
                (base_bytes, ext_opt)
            };
            match &mut inner {
                WriterSessionInner::PmtilesV2(s) => {
                    let z_u8 = u8::try_from(z).map_err(|_| "XYZ_ZOOM_U8_OVERFLOW".to_owned())?;
                    s.write_tile(z_u8, x, y, &payload)?;
                }
                WriterSessionInner::Mbtiles(s) => {
                    s.write_tile(z, x, y, &payload, ext_str.as_deref())?;
                }
                WriterSessionInner::RawFolder(s) => {
                    s.write_tile(z, x, y, &payload, ext_str.as_deref().unwrap_or("png"))?;
                }
            }
        }
        processed = processed.saturating_add(1);
        tracker.set_stage_progress(TileDownloadPhase::Packaging, processed, total_tiles, None);
    }

    tracker.set_stage_progress(TileDownloadPhase::Finalizing, 0, 1, None);
    let center_zoom = spec
        .zoom_levels
        .get(spec.zoom_levels.len() / 2)
        .copied()
        .unwrap_or(10);
    let description = format!(
        "EOStage XYZ tile archive (source={}, zooms={:?})",
        spec.effective_source_key, spec.zoom_levels
    );
    let res = match inner {
        WriterSessionInner::PmtilesV2(s) => {
            match s.finalize(
                PmTilesWriteMetadata {
                    name: &spec.display_name,
                    description: &description,
                    bounds_wgs84: out_bbox,
                    center_zoom: u8::try_from(center_zoom).unwrap_or(10),
                    fallback_ext: "png",
                },
                Some(control),
            )? {
                FinalizeOutcome::Completed(summary) => {
                    FinalizeOutcome::Completed(WriterFinalizeSummary {
                        output_path: PathBuf::from(summary.output_path),
                        bytes_written: summary.bytes,
                        tile_count: summary.addressed_tiles_count,
                    })
                }
                FinalizeOutcome::Paused => FinalizeOutcome::Paused,
                FinalizeOutcome::Cancelled => FinalizeOutcome::Cancelled,
            }
        }
        WriterSessionInner::Mbtiles(s) => s.finalize(
            &spec.display_name,
            &description,
            out_bbox,
            center_zoom,
            "png",
            Some(control),
        )?,
        WriterSessionInner::RawFolder(s) => s.finalize(Some(control))?,
    };
    tracker.set_stage_progress(TileDownloadPhase::Finalizing, 1, 1, None);
    Ok(res)
}

fn export_gdal_ondisk_from_cache(
    spec: &crate::xyz_tile_task::spec::ResolvedXyzTileSpec,
    cache: &mut crate::xyz_tile_task::tile_cache::TileCacheDb,
    base_layer: i64,
    overlay_layer_opt: Option<i64>,
    control: &XyzTileControl,
    tracker: &crate::xyz_tile_task::telemetry::TileProgressTracker,
) -> Result<FinalizeOutcome<WriterFinalizeSummary>, String> {
    use crate::xyz_tile_task::cursor::zoom_tile_range;
    use crate::xyz_tile_task::telemetry::TileDownloadPhase;

    let engine = crate::geodata_tools::discover_native_gis_engine();
    if !engine.is_discovered() {
        let code = if spec.is_gcj02 && spec.rectify_gcj02 {
            "GCJ02_RECTIFICATION_UNAVAILABLE"
        } else {
            "XYZ_STITCH_UNAVAILABLE"
        };
        return Err(format!(
            "{code}: Native GIS runtime is required for format '{}' with CRS '{}' (install Native GIS runtime in Settings)",
            spec.export_format.as_str(),
            spec.output_crs
        ));
    }

    let out_bbox = output_bbox_for_spec(spec);
    let clip_rings_vec = output_rings_for_spec(spec);
    let multi_zoom = spec.zoom_levels.len() > 1;
    let mut final_primary_path = spec.output_path.clone();
    let mut total_bytes_written = 0u64;
    let mut total_tiles_written = 0u64;

    let comp_str = match spec.compression {
        insar_gis::BigTiffCompression::Deflate => "DEFLATE",
        insar_gis::BigTiffCompression::Lzw => "LZW",
        insar_gis::BigTiffCompression::Jpeg75 => "JPEG",
    };
    let stitch_fmt = match spec.export_format {
        XyzExportFormat::Cog => "cog",
        XyzExportFormat::Envi => "envi",
        XyzExportFormat::Png => "png",
        XyzExportFormat::Jpg => "jpg",
        _ => "gtiff",
    };
    let target_crs_opt = if spec.output_crs.eq_ignore_ascii_case("EPSG:3857") {
        None
    } else {
        Some(spec.output_crs.as_str())
    };

    for &z in &spec.zoom_levels {
        if control.is_cancelled() {
            return Ok(FinalizeOutcome::Cancelled);
        }
        if control.is_paused() {
            return Ok(FinalizeOutcome::Paused);
        }

        let (x_min, x_max, y_min, y_max) = zoom_tile_range(out_bbox, z);
        let grid_tiles =
            (u64::from(x_max - x_min) + 1).saturating_mul(u64::from(y_max - y_min) + 1);
        let dest_path = zoom_output_path(&spec.output_path, z, multi_zoom);
        if let Some(parent) = dest_path.parent() {
            fs::create_dir_all(parent).map_err(|e| format!("XYZ_GDAL_MKDIR_FAILED: {e}"))?;
        }

        let stage_dir = PathBuf::from(format!("{}.stage", dest_path.as_os_str().to_string_lossy()));
        let _ = fs::remove_dir_all(&stage_dir);
        fs::create_dir_all(&stage_dir).map_err(|e| format!("XYZ_GDAL_STAGE_MKDIR_FAILED: {e}"))?;

        let mut tile_files: Vec<(u32, u32, PathBuf)> = Vec::new();
        let mut staged_done = 0u64;
        tracker.set_stage_progress(TileDownloadPhase::Stitching, 0, grid_tiles, None);

        for ty in y_min..=y_max {
            for tx in x_min..=x_max {
                if control.is_cancelled() {
                    let _ = fs::remove_dir_all(&stage_dir);
                    return Ok(FinalizeOutcome::Cancelled);
                }
                if let Some((base_bytes, ext_opt)) = cache.get_ok_tile(z, tx, ty, base_layer)? {
                    let (payload, ext) = if overlay_layer_opt.is_some() {
                        let ov_owned = fetch_overlay_bytes_for_tile(
                            spec,
                            cache,
                            overlay_layer_opt,
                            z,
                            tx,
                            ty,
                        )?;
                        if let Some((ov_bytes, mapping)) = ov_owned {
                            let composited =
                                crate::xyz_tile_task::overlay::composite_tile_to_png_bytes(
                                    &base_bytes,
                                    Some((&ov_bytes, mapping)),
                                )?;
                            (composited, "png".to_owned())
                        } else {
                            (base_bytes, ext_opt.unwrap_or_else(|| "png".to_owned()))
                        }
                    } else {
                        (base_bytes, ext_opt.unwrap_or_else(|| "png".to_owned()))
                    };
                    let tpath = stage_dir.join(format!("t_{tx}_{ty}.{ext}"));
                    fs::write(&tpath, &payload)
                        .map_err(|e| format!("XYZ_GDAL_STAGE_TILE_WRITE_FAILED: {e}"))?;
                    tile_files.push((tx, ty, tpath));
                    total_tiles_written = total_tiles_written.saturating_add(1);
                }
                staged_done = staged_done.saturating_add(1);
                tracker.set_stage_progress(
                    TileDownloadPhase::Stitching,
                    staged_done,
                    grid_tiles,
                    None,
                );
            }
        }

        if tile_files.is_empty() {
            let _ = fs::remove_dir_all(&stage_dir);
            return Err(
                "XYZ_ALL_TILES_FAILED: no cached tiles available for GDAL stitching".to_owned(),
            );
        }

        let res = insar_gis::epsg3857_resolution(z);
        let tile_span = (insar_gis::BIGTIFF_TILE_SIZE as f64) * res;
        let origin_x = -insar_gis::EPSG3857_ORIGIN_SHIFT + f64::from(x_min) * tile_span;
        let origin_y = insar_gis::EPSG3857_ORIGIN_SHIFT - f64::from(y_min) * tile_span;
        let geotransform = [origin_x, res, 0.0, origin_y, 0.0, -res];

        // Keep all intermediate GDAL outputs strictly inside `stage_dir` so
        // pre-existing sibling files in `output_dir` (e.g., `<stem>.tif` when
        // exporting ENVI/PNG/JPG) are never overwritten or deleted.
        let stem = dest_path
            .file_stem()
            .and_then(|s| s.to_str())
            .filter(|s| !s.is_empty())
            .unwrap_or("xyz_export");
        let gdal_primary_tif = if spec.export_format == XyzExportFormat::Vrt {
            stage_dir.join(format!("{stem}_warped.tif"))
        } else {
            stage_dir.join(format!("{stem}.tif"))
        };

        tracker.set_stage_progress(TileDownloadPhase::Packaging, 0, 1, None);
        let stitch_res = engine.stitch_xyz_tiles_to_geotiff_anchored_with_quota_and_clip_crs(
            &tile_files,
            x_min,
            x_max,
            y_min,
            y_max,
            geotransform,
            EPSG3857_WKT,
            &gdal_primary_tif,
            comp_str,
            spec.build_pyramids,
            stitch_fmt,
            None,
            None,
            clip_rings_vec.as_deref(),
            None,
            target_crs_opt,
        );

        let stitch_meta = match stitch_res {
            Ok(meta) => meta,
            Err(err) => {
                let _ = fs::remove_dir_all(&stage_dir);
                let code = if err.code() == insar_gis::NativeGisErrorCode::GisEngineUnavailable {
                    if spec.is_gcj02 && spec.rectify_gcj02 {
                        "GCJ02_RECTIFICATION_UNAVAILABLE"
                    } else {
                        "XYZ_STITCH_UNAVAILABLE"
                    }
                } else {
                    "XYZ_GDAL_EXPORT_FAILED"
                };
                return Err(format!("{code}: {err}"));
            }
        };
        if control.is_cancelled() {
            let _ = fs::remove_dir_all(&stage_dir);
            return Ok(FinalizeOutcome::Cancelled);
        }
        if control.is_paused() {
            let _ = fs::remove_dir_all(&stage_dir);
            return Ok(FinalizeOutcome::Paused);
        }

        tracker.set_stage_progress(TileDownloadPhase::Packaging, 1, 1, None);
        tracker.set_stage_progress(TileDownloadPhase::Finalizing, 0, 1, None);

        let (actual_path, bytes) = match publish_staged_gdal_deliverables_if_active(
            control,
            spec.export_format,
            &stage_dir,
            &dest_path,
            Some(&stitch_meta),
            &spec.output_crs,
        )? {
            FinalizeOutcome::Completed(pair) => pair,
            FinalizeOutcome::Paused => return Ok(FinalizeOutcome::Paused),
            FinalizeOutcome::Cancelled => return Ok(FinalizeOutcome::Cancelled),
        };

        total_bytes_written = total_bytes_written.saturating_add(bytes);
        final_primary_path = actual_path;
        tracker.set_stage_progress(TileDownloadPhase::Finalizing, 1, 1, None);
    }

    Ok(FinalizeOutcome::Completed(WriterFinalizeSummary {
        output_path: final_primary_path,
        bytes_written: total_bytes_written,
        tile_count: total_tiles_written,
    }))
}

/// Recheck `control` immediately before publishing staged GDAL deliverables so
/// a Pause or Cancel signal that arrived during the blocking GDAL stitch cleans
/// up `stage_dir`, skips writing any deliverables into `output_dir`, and
/// returns the matching `Paused` / `Cancelled` outcome.
pub(crate) fn publish_staged_gdal_deliverables_if_active(
    control: &XyzTileControl,
    export_format: XyzExportFormat,
    stage_dir: &Path,
    dest_path: &Path,
    stitch_meta: Option<&serde_json::Value>,
    fallback_crs: &str,
) -> Result<FinalizeOutcome<(PathBuf, u64)>, String> {
    if control.is_cancelled() {
        let _ = fs::remove_dir_all(stage_dir);
        return Ok(FinalizeOutcome::Cancelled);
    }
    if control.is_paused() {
        let _ = fs::remove_dir_all(stage_dir);
        return Ok(FinalizeOutcome::Paused);
    }
    let res = promote_staged_gdal_deliverables(
        export_format,
        stage_dir,
        dest_path,
        stitch_meta,
        fallback_crs,
    );
    let _ = fs::remove_dir_all(stage_dir);
    res.map(FinalizeOutcome::Completed)
}

fn xml_escape_attr_or_text(raw: &str) -> String {
    let mut out = String::with_capacity(raw.len());
    for ch in raw.chars() {
        match ch {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            '\'' => out.push_str("&apos;"),
            _ => out.push(ch),
        }
    }
    out
}

/// Write a GDAL VRT XML file referencing a relative warped GeoTIFF companion
/// (`relativeToVRT="1"`) with the warped dataset's exact SRS, dimensions,
/// GeoTransform, and bands.
pub(crate) fn write_warped_companion_vrt(
    vrt_path: &Path,
    companion_filename: &str,
    stitch_meta: Option<&serde_json::Value>,
    fallback_crs: &str,
) -> Result<(), String> {
    let meta = stitch_meta
        .ok_or_else(|| "XYZ_VRT_MISSING_METADATA: missing warped dataset metadata".to_owned())?;
    let width = meta
        .get("width")
        .and_then(|v| v.as_u64())
        .filter(|&v| v > 0)
        .ok_or_else(|| "XYZ_VRT_INVALID_METADATA: missing positive raster width".to_owned())?;
    let height = meta
        .get("height")
        .and_then(|v| v.as_u64())
        .filter(|&v| v > 0)
        .ok_or_else(|| "XYZ_VRT_INVALID_METADATA: missing positive raster height".to_owned())?;
    let bands = meta
        .get("bands")
        .and_then(|v| v.as_u64())
        .filter(|&v| v > 0)
        .unwrap_or(3);
    let has_alpha = meta
        .get("has_alpha")
        .and_then(|v| v.as_bool())
        .unwrap_or(bands >= 4);
    let crs = meta
        .get("crs")
        .and_then(|v| v.as_str())
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or(fallback_crs);
    let gt_arr = meta
        .get("geotransform")
        .and_then(|v| v.as_array())
        .filter(|a| a.len() == 6)
        .ok_or_else(|| {
            "XYZ_VRT_INVALID_METADATA: missing 6-element warped geotransform".to_owned()
        })?;
    let mut gt = [0.0f64; 6];
    for (idx, val) in gt_arr.iter().enumerate() {
        let num = val
            .as_f64()
            .filter(|n| n.is_finite())
            .ok_or_else(|| "XYZ_VRT_INVALID_METADATA: non-finite geotransform value".to_owned())?;
        gt[idx] = num;
    }

    let axis_mapping =
        if crs.eq_ignore_ascii_case("EPSG:4326") || crs.eq_ignore_ascii_case("EPSG:4490") {
            "2,1"
        } else {
            "1,2"
        };
    let escaped_crs = xml_escape_attr_or_text(crs);
    let escaped_file = xml_escape_attr_or_text(companion_filename);

    let mut xml = String::with_capacity(1024);
    xml.push_str(&format!(
        "<VRTDataset rasterXSize=\"{width}\" rasterYSize=\"{height}\">\n"
    ));
    xml.push_str(&format!(
        "  <SRS dataAxisToSRSAxisMapping=\"{axis_mapping}\">{escaped_crs}</SRS>\n"
    ));
    xml.push_str(&format!(
        "  <GeoTransform>{:.15}, {:.15}, {:.15}, {:.15}, {:.15}, {:.15}</GeoTransform>\n",
        gt[0], gt[1], gt[2], gt[3], gt[4], gt[5]
    ));

    for band in 1..=bands {
        let color_interp = match band {
            1 => "Red",
            2 => "Green",
            3 => "Blue",
            4 if has_alpha => "Alpha",
            _ => "Undefined",
        };
        xml.push_str(&format!(
            "  <VRTRasterBand dataType=\"Byte\" band=\"{band}\">\n"
        ));
        xml.push_str(&format!("    <ColorInterp>{color_interp}</ColorInterp>\n"));
        xml.push_str("    <SimpleSource>\n");
        xml.push_str(&format!(
            "      <SourceFilename relativeToVRT=\"1\">{escaped_file}</SourceFilename>\n"
        ));
        xml.push_str(&format!("      <SourceBand>{band}</SourceBand>\n"));
        xml.push_str(&format!(
            "      <SrcRect xOff=\"0\" yOff=\"0\" xSize=\"{width}\" ySize=\"{height}\" />\n"
        ));
        xml.push_str(&format!(
            "      <DstRect xOff=\"0\" yOff=\"0\" xSize=\"{width}\" ySize=\"{height}\" />\n"
        ));
        xml.push_str("    </SimpleSource>\n");
        xml.push_str("  </VRTRasterBand>\n");
    }

    if bands == 3 && has_alpha {
        xml.push_str("  <MaskBand>\n");
        xml.push_str("    <VRTRasterBand dataType=\"Byte\">\n");
        xml.push_str("      <SimpleSource>\n");
        xml.push_str(&format!(
            "        <SourceFilename relativeToVRT=\"1\">{escaped_file}</SourceFilename>\n"
        ));
        xml.push_str("        <SourceBand>mask,1</SourceBand>\n");
        xml.push_str(&format!(
            "        <SrcRect xOff=\"0\" yOff=\"0\" xSize=\"{width}\" ySize=\"{height}\" />\n"
        ));
        xml.push_str(&format!(
            "        <DstRect xOff=\"0\" yOff=\"0\" xSize=\"{width}\" ySize=\"{height}\" />\n"
        ));
        xml.push_str("      </SimpleSource>\n");
        xml.push_str("    </VRTRasterBand>\n");
        xml.push_str("  </MaskBand>\n");
    }

    xml.push_str("</VRTDataset>\n");

    let mut f = open_writable_sidecar_nofollow(vrt_path, true, false, false)?;
    f.write_all(xml.as_bytes())
        .map_err(|e| format!("XYZ_VRT_STAGE_WRITE_FAILED: {e}"))?;
    f.flush()
        .map_err(|e| format!("XYZ_VRT_STAGE_FLUSH_FAILED: {e}"))?;
    f.sync_all()
        .map_err(|e| format!("XYZ_VRT_STAGE_SYNC_FAILED: {e}"))?;
    Ok(())
}

/// Preflight every destination deliverable path and atomically promote ONLY the
/// requested format deliverables from `stage_dir` into `dest_path`'s parent
/// directory (never overwriting or deleting any pre-existing `<stem>.tif` when
/// exporting `Envi`, `Png`, `Jpg`, or non-`EPSG:3857` `Vrt`).
pub(crate) fn promote_staged_gdal_deliverables(
    export_format: XyzExportFormat,
    stage_dir: &Path,
    dest_path: &Path,
    stitch_meta: Option<&serde_json::Value>,
    fallback_crs: &str,
) -> Result<(PathBuf, u64), String> {
    let out_parent = dest_path
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or_else(|| Path::new("."));
    let stem = dest_path
        .file_stem()
        .and_then(|s| s.to_str())
        .filter(|s| !s.is_empty())
        .unwrap_or("xyz_export");

    let mut plan: Vec<(PathBuf, PathBuf, &'static str)> = Vec::new();
    match export_format {
        XyzExportFormat::Gtiff | XyzExportFormat::Cog => {
            let src_tif = stage_dir.join(format!("{stem}.tif"));
            if !src_tif.is_file() {
                return Err(format!(
                    "XYZ_GDAL_MISSING_STAGED_OUTPUT: expected staged GeoTIFF '{}'",
                    src_tif.display()
                ));
            }
            plan.push((src_tif, dest_path.to_path_buf(), "XYZ_GDAL_TIF_PUBLISH"));
        }
        XyzExportFormat::Envi => {
            let src_bin = stage_dir.join(format!("{stem}.bin"));
            let src_hdr = stage_dir.join(format!("{stem}.hdr"));
            if !src_bin.is_file() || !src_hdr.is_file() {
                return Err(format!(
                    "XYZ_GDAL_MISSING_STAGED_OUTPUT: expected staged ENVI .bin and .hdr in '{}'",
                    stage_dir.display()
                ));
            }
            plan.push((
                src_bin,
                dest_path.to_path_buf(),
                "XYZ_GDAL_ENVI_BIN_PUBLISH",
            ));
            plan.push((
                src_hdr,
                dest_path.with_extension("hdr"),
                "XYZ_GDAL_ENVI_HDR_PUBLISH",
            ));
        }
        XyzExportFormat::Png => {
            let src_png = stage_dir.join(format!("{stem}.png"));
            if !src_png.is_file() {
                return Err(format!(
                    "XYZ_GDAL_MISSING_STAGED_OUTPUT: expected staged PNG '{}'",
                    src_png.display()
                ));
            }
            plan.push((src_png, dest_path.to_path_buf(), "XYZ_GDAL_PNG_PUBLISH"));
            for (ext, tag) in [
                ("pgw", "XYZ_GDAL_PGW_PUBLISH"),
                ("prj", "XYZ_GDAL_PRJ_PUBLISH"),
            ] {
                let src = stage_dir.join(format!("{stem}.{ext}"));
                if src.is_file() {
                    plan.push((src, dest_path.with_extension(ext), tag));
                }
            }
            let src_aux = stage_dir.join(format!("{stem}.png.aux.xml"));
            if src_aux.is_file() {
                let dst_aux = PathBuf::from(format!(
                    "{}.aux.xml",
                    dest_path.as_os_str().to_string_lossy()
                ));
                plan.push((src_aux, dst_aux, "XYZ_GDAL_AUX_XML_PUBLISH"));
            }
        }
        XyzExportFormat::Jpg => {
            let src_jpg = stage_dir.join(format!("{stem}.jpg"));
            if !src_jpg.is_file() {
                return Err(format!(
                    "XYZ_GDAL_MISSING_STAGED_OUTPUT: expected staged JPG '{}'",
                    src_jpg.display()
                ));
            }
            plan.push((src_jpg, dest_path.to_path_buf(), "XYZ_GDAL_JPG_PUBLISH"));
            for (ext, tag) in [
                ("jgw", "XYZ_GDAL_JGW_PUBLISH"),
                ("prj", "XYZ_GDAL_PRJ_PUBLISH"),
            ] {
                let src = stage_dir.join(format!("{stem}.{ext}"));
                if src.is_file() {
                    plan.push((src, dest_path.with_extension(ext), tag));
                }
            }
            let src_aux = stage_dir.join(format!("{stem}.jpg.aux.xml"));
            if src_aux.is_file() {
                let dst_aux = PathBuf::from(format!(
                    "{}.aux.xml",
                    dest_path.as_os_str().to_string_lossy()
                ));
                plan.push((src_aux, dst_aux, "XYZ_GDAL_AUX_XML_PUBLISH"));
            }
        }
        XyzExportFormat::Vrt => {
            let companion_name = format!("{stem}_warped.tif");
            let src_companion = stage_dir.join(&companion_name);
            if !src_companion.is_file() {
                return Err(format!(
                    "XYZ_GDAL_MISSING_STAGED_OUTPUT: expected staged warped GeoTIFF '{}'",
                    src_companion.display()
                ));
            }
            let src_vrt = stage_dir.join(format!("{stem}.vrt"));
            write_warped_companion_vrt(&src_vrt, &companion_name, stitch_meta, fallback_crs)?;
            plan.push((
                src_companion,
                out_parent.join(&companion_name),
                "XYZ_GDAL_VRT_COMPANION_PUBLISH",
            ));
            plan.push((src_vrt, dest_path.to_path_buf(), "XYZ_GDAL_VRT_PUBLISH"));
        }
        other => {
            return Err(format!(
                "XYZ_GDAL_UNSUPPORTED_FORMAT: '{}' is not handled by GDAL staging promotion",
                other.as_str()
            ));
        }
    }

    for (_, dst, tag) in &plan {
        preflight_safe_output_file(dst, tag)?;
    }

    let mut total_bytes = 0u64;
    for (src, dst, tag) in &plan {
        let exp_dev_ino = fs::File::open(src).ok().and_then(|f| file_dev_ino(&f));
        atomic_replace_verified_file(src, dst, exp_dev_ino, tag)?;
        total_bytes = total_bytes.saturating_add(fs::metadata(dst).map(|m| m.len()).unwrap_or(0));
    }

    Ok((dest_path.to_path_buf(), total_bytes))
}

fn write_file_atomically(dest: &Path, bytes: &[u8], context_tag: &str) -> Result<(), String> {
    let tmp = PathBuf::from(format!("{}.part", dest.as_os_str().to_string_lossy()));
    let _ = fs::remove_file(&tmp);
    {
        let mut f = open_writable_sidecar_nofollow(&tmp, true, false, false)?;
        f.write_all(bytes)
            .map_err(|e| format!("{context_tag}_WRITE_FAILED: {e}"))?;
        f.flush()
            .map_err(|e| format!("{context_tag}_FLUSH_FAILED: {e}"))?;
        f.sync_all()
            .map_err(|e| format!("{context_tag}_SYNC_FAILED: {e}"))?;
    }
    let exp_dev_ino = fs::File::open(&tmp).ok().and_then(|f| file_dev_ino(&f));
    atomic_replace_verified_file(&tmp, dest, exp_dev_ino, context_tag)
}
