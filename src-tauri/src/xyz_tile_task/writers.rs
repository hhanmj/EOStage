//! Disk-backed MBTiles 1.3 writer (batched transactions every 256 tiles, lifting
//! the 128 MiB in-memory cap) and resumable streaming `raw_folder` tile writer,
//! unified behind `XyzTileWriterSession`.

use std::collections::HashSet;
use std::fs::{self, OpenOptions};
use std::io::Write;
use std::path::{Path, PathBuf};

use rusqlite::{params, Connection, OptionalExtension};

use crate::geodata_tools::{
    atomic_replace_verified_file, check_no_symlink_ancestors_io, file_dev_ino,
    preflight_safe_output_file,
};
use crate::pmtiles_writer::PmTilesWriteMetadata;
use crate::xyz_tile_task::pmtiles_v2::PmTilesStreamingSessionV2;
use crate::xyz_tile_task::spec::{is_safe_existing_file, XyzExportFormat};

const MBTILES_BATCH_SIZE: usize = 256;

#[derive(Clone, Debug)]
pub struct WriterFinalizeSummary {
    pub output_path: PathBuf,
    pub bytes_written: u64,
    pub tile_count: u64,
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
    ) -> Result<WriterFinalizeSummary, String> {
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
        Ok(WriterFinalizeSummary {
            output_path: self.dest_path,
            bytes_written,
            tile_count,
        })
    }
}

fn open_mbtiles_sqlite(path: &Path) -> Result<Connection, String> {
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
    let max_y = (1u64 << z).saturating_sub(1);
    max_y.saturating_sub(u64::from(y)) as i64
}

/// Streaming `{z}/{x}/{y}.{ext}` raw folder tile writer with resumable
/// skip-existing and symlink-safe atomic writes.
pub struct RawFolderTileSession {
    root_dir: PathBuf,
    resume: bool,
    tiles_written: u64,
    bytes_written: u64,
}

impl RawFolderTileSession {
    const PROBE_EXTS: [&'static str; 5] = ["png", "jpg", "jpeg", "webp", "pbf"];

    pub fn open_or_resume(root_dir: &Path, resume: bool) -> Result<Self, String> {
        check_no_symlink_ancestors_io(&root_dir.join("probe.tmp"), "RAW_FOLDER_ROOT")?;
        if root_dir.exists() {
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
        Ok(Self {
            root_dir: root_dir.to_path_buf(),
            resume,
            tiles_written: 0,
            bytes_written: 0,
        })
    }

    pub fn contains_tile(&self, z: u32, x: u32, y: u32) -> Result<bool, String> {
        if !self.resume {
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
        let _ = fs::remove_file(&tmp);
        {
            let mut f = OpenOptions::new()
                .create_new(true)
                .write(true)
                .open(&tmp)
                .map_err(|e| format!("RAW_FOLDER_TMP_CREATE_FAILED: {e}"))?;
            f.write_all(payload)
                .map_err(|e| format!("RAW_FOLDER_TMP_WRITE_FAILED: {e}"))?;
            f.flush()
                .map_err(|e| format!("RAW_FOLDER_TMP_FLUSH_FAILED: {e}"))?;
        }
        let expected_dev_ino = fs::File::open(&tmp).ok().and_then(|f| file_dev_ino(&f));
        atomic_replace_verified_file(&tmp, &dest, expected_dev_ino, "RAW_FOLDER_RENAME")?;
        self.tiles_written = self.tiles_written.saturating_add(1);
        self.bytes_written = self.bytes_written.saturating_add(payload.len() as u64);
        Ok(())
    }

    pub fn finalize(self) -> Result<WriterFinalizeSummary, String> {
        Ok(WriterFinalizeSummary {
            output_path: self.root_dir,
            bytes_written: self.bytes_written,
            tile_count: self.tiles_written,
        })
    }

    pub fn abort_and_cleanup(self) {
        // Leave already-written tiles intact for potential future resume, or
        // clean up only if empty.
        let _ = fs::remove_dir(&self.root_dir);
    }
}

/// Unified writer dispatch across Slice 1 native export formats.
pub enum XyzTileWriterSession {
    PmtilesV2(PmTilesStreamingSessionV2),
    Mbtiles(MbTilesDiskSession),
    RawFolder(RawFolderTileSession),
}

impl XyzTileWriterSession {
    pub fn open(
        format: XyzExportFormat,
        output_path: &Path,
        resume_fingerprint: &str,
        resume: bool,
    ) -> Result<Self, String> {
        match format {
            XyzExportFormat::Pmtiles => Ok(Self::PmtilesV2(
                PmTilesStreamingSessionV2::open_or_resume(output_path, resume_fingerprint, resume)?,
            )),
            XyzExportFormat::Mbtiles => Ok(Self::Mbtiles(MbTilesDiskSession::open_or_resume(
                output_path,
                resume_fingerprint,
                resume,
            )?)),
            XyzExportFormat::RawFolder => Ok(Self::RawFolder(
                RawFolderTileSession::open_or_resume(output_path, resume)?,
            )),
            XyzExportFormat::Zip | XyzExportFormat::Gtiff => Err(format!(
                "XYZ_FORMAT_NOT_YET_IMPLEMENTED: export_format '{}' is reserved for Slice 3 stitching/packaging",
                format.as_str()
            )),
        }
    }

    pub fn contains_tile(&self, z: u32, x: u32, y: u32) -> Result<bool, String> {
        match self {
            Self::PmtilesV2(s) => {
                let z_u8 = u8::try_from(z).map_err(|_| "XYZ_ZOOM_U8_OVERFLOW".to_owned())?;
                s.contains_tile(z_u8, x, y)
            }
            Self::Mbtiles(s) => s.contains_tile(z, x, y),
            Self::RawFolder(s) => s.contains_tile(z, x, y),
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
        match self {
            Self::PmtilesV2(s) => {
                let z_u8 = u8::try_from(z).map_err(|_| "XYZ_ZOOM_U8_OVERFLOW".to_owned())?;
                s.write_tile(z_u8, x, y, payload)
            }
            Self::Mbtiles(s) => s.write_tile(z, x, y, payload, ext),
            Self::RawFolder(s) => s.write_tile(z, x, y, payload, ext.unwrap_or("png")),
        }
    }

    pub fn pause_and_flush(&mut self) -> Result<(), String> {
        match self {
            Self::PmtilesV2(s) => s.pause_and_flush(),
            Self::Mbtiles(s) => s.pause_and_flush(),
            Self::RawFolder(_) => Ok(()),
        }
    }

    pub fn finalize(
        self,
        name: &str,
        description: &str,
        bounds_wgs84: [f64; 4],
        center_zoom: u32,
        fallback_ext: &str,
    ) -> Result<WriterFinalizeSummary, String> {
        match self {
            Self::PmtilesV2(s) => {
                let summary = s.finalize(PmTilesWriteMetadata {
                    name,
                    description,
                    bounds_wgs84,
                    center_zoom: u8::try_from(center_zoom).unwrap_or(10),
                    fallback_ext,
                })?;
                Ok(WriterFinalizeSummary {
                    output_path: PathBuf::from(summary.output_path),
                    bytes_written: summary.bytes,
                    tile_count: summary.addressed_tiles_count,
                })
            }
            Self::Mbtiles(s) => {
                s.finalize(name, description, bounds_wgs84, center_zoom, fallback_ext)
            }
            Self::RawFolder(s) => s.finalize(),
        }
    }

    pub fn abort_and_cleanup(self) {
        match self {
            Self::PmtilesV2(s) => s.abort_and_cleanup(),
            Self::Mbtiles(s) => s.abort_and_cleanup(),
            Self::RawFolder(s) => s.abort_and_cleanup(),
        }
    }
}
