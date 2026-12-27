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
use crate::xyz_tile_task::spec::{is_safe_existing_file, XyzExportFormat};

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
pub fn cleanup_offline_xyz_sidecars(format: XyzExportFormat, output_path: &Path) {
    let Ok(_lock) = XyzTargetLockGuard::acquire(output_path) else {
        return;
    };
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
        XyzExportFormat::Zip | XyzExportFormat::Gtiff => {}
    }
}

enum WriterSessionInner {
    PmtilesV2(PmTilesStreamingSessionV2),
    Mbtiles(MbTilesDiskSession),
    RawFolder(RawFolderTileSession),
}

/// Unified writer dispatch across Slice 1 native export formats, holding an
/// exclusive `XyzTargetLockGuard` for the lifetime of the session.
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
            XyzExportFormat::Zip | XyzExportFormat::Gtiff => {
                return Err(format!(
                    "XYZ_FORMAT_NOT_YET_IMPLEMENTED: export_format '{}' is reserved for Slice 3 stitching/packaging",
                    format.as_str()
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
            WriterSessionInner::Mbtiles(_) | WriterSessionInner::RawFolder(_) => 0,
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
