//! Disk-indexed PMTiles v3 streaming writer (`PmTilesStreamingSessionV2`).
//!
//! Uses a WAL SQLite sidecar (`<dest>.pmtiles.index.sqlite`) with
//! `WITHOUT ROWID` Hilbert `tile_id` primary key and content SHA-256
//! deduplication table, plus a raw append-only tile blob file
//! (`<dest>.part.tiles`).
//!
//! - Zero 2 GiB archive cap
//! - Zero 64 MiB JSONL cap
//! - Zero full-directory `Vec` materialization (streams leaf directories directly
//!   from the sorted SQLite B-tree cursor into `<dest>.part.leaves`)
//! - Crash/pause resumable across process restarts via `resume_fingerprint`
//! - Symlink-safe sidecar opens (`preflight_safe_output_file` + `O_NOFOLLOW`)
//! - Cooperative cancellation during `Packaging`

use std::collections::HashMap;
use std::fs::{self, File, OpenOptions};
use std::io::{BufReader, BufWriter, Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};

use flate2::write::GzEncoder;
use flate2::Compression;
use rusqlite::{params, Connection, OptionalExtension};
use serde_json::json;
use sha2::{Digest, Sha256};

use crate::geodata_tools::{
    atomic_replace_verified_file, file_dev_ino, open_file_readonly_nofollow,
    preflight_safe_output_file,
};
use crate::pmtiles_writer::{
    invalidate_local_pmtiles_cache, serialize_directory_checked, tile_id_to_zxy, zxy_to_tile_id,
    PmTilesDirEntry, PmTilesWriteMetadata, PmTilesWriteSummary, PMTILES_HEADER_LEN,
    PMTILES_MAX_ROOT_DIR_BYTES, TILE_TYPE_JPEG, TILE_TYPE_MVT, TILE_TYPE_PNG, TILE_TYPE_UNKNOWN,
    TILE_TYPE_WEBP,
};
use crate::xyz_tile_task::registry::XyzTileControl;
use crate::xyz_tile_task::writers::FinalizeOutcome;

const COMPRESSION_NONE: u8 = 1;
const COMPRESSION_GZIP: u8 = 2;
const BATCH_FLUSH_THRESHOLD: usize = 256;
const DEFAULT_LEAF_CHUNK_ENTRIES: usize = 4096;
const COPY_CHUNK_BYTES: usize = 256 * 1024;
pub const MAX_PMTILES_TILE_BYTES: usize = 8 * 1024 * 1024;
const MAX_PMTILES_UNCOMPRESSED_DIR_BYTES: usize = 2 * 1024 * 1024;

#[derive(Clone, Debug)]
struct PendingTileRow {
    tile_id: u64,
    z: u8,
    sha256: [u8; 32],
    offset: u64,
    length: u32,
    is_new_content: bool,
}

pub struct PmTilesStreamingSessionV2 {
    dest_path: PathBuf,
    data_path: PathBuf,
    index_path: PathBuf,
    leaves_path: PathBuf,
    part_final_path: PathBuf,
    resume_fingerprint: String,
    conn: Option<Connection>,
    data_file: Option<File>,
    data_cursor: u64,
    detected_tile_type: Option<u8>,
    min_zoom: Option<u8>,
    max_zoom: Option<u8>,
    pending_tiles: Vec<PendingTileRow>,
    pending_tile_ids: HashMap<u64, ()>,
    pending_contents: HashMap<[u8; 32], (u64, u32)>,
}

impl PmTilesStreamingSessionV2 {
    pub fn sidecar_paths(dest_path: &Path) -> (PathBuf, PathBuf, PathBuf, PathBuf) {
        let base = dest_path.as_os_str().to_string_lossy();
        (
            PathBuf::from(format!("{base}.part.tiles")),
            PathBuf::from(format!("{base}.pmtiles.index.sqlite")),
            PathBuf::from(format!("{base}.part.leaves")),
            PathBuf::from(format!("{base}.part.final")),
        )
    }

    pub fn remove_sidecars_for_dest(dest_path: &Path) {
        let (data_path, index_path, leaves_path, part_final_path) = Self::sidecar_paths(dest_path);
        remove_sidecar_files(&data_path, &index_path, &leaves_path, &part_final_path);
    }

    pub fn data_cursor(&self) -> u64 {
        self.data_cursor
    }

    pub fn open_or_resume(
        dest_path: &Path,
        resume_fingerprint: &str,
        resume: bool,
    ) -> Result<Self, String> {
        preflight_safe_output_file(dest_path, "PMTILES_V2_DEST")?;
        if let Some(parent) = dest_path.parent() {
            fs::create_dir_all(parent).map_err(|e| format!("PMTILES_V2_MKDIR_FAILED: {e}"))?;
        }

        let (data_path, index_path, leaves_path, part_final_path) = Self::sidecar_paths(dest_path);
        preflight_all_sidecars(&data_path, &index_path, &leaves_path, &part_final_path)?;

        if !resume {
            remove_sidecar_files(&data_path, &index_path, &leaves_path, &part_final_path);
        }

        let mut conn = open_index_sqlite(&index_path)?;

        // Verify resume fingerprint if sidecar already contains metadata.
        let stored_fp: Option<String> = conn
            .query_row(
                "SELECT value FROM meta WHERE key = 'resume_fingerprint'",
                [],
                |row| row.get(0),
            )
            .optional()
            .map_err(|e| format!("PMTILES_V2_META_READ_FAILED: {e}"))?;

        let can_resume =
            resume && stored_fp.as_deref() == Some(resume_fingerprint) && data_path.is_file();

        if !can_resume {
            drop(conn);
            remove_sidecar_files(&data_path, &index_path, &leaves_path, &part_final_path);
            preflight_all_sidecars(&data_path, &index_path, &leaves_path, &part_final_path)?;
            conn = open_index_sqlite(&index_path)?;
            conn.execute(
                "INSERT OR REPLACE INTO meta (key, value) VALUES ('resume_fingerprint', ?1)",
                params![resume_fingerprint],
            )
            .map_err(|e| format!("PMTILES_V2_META_WRITE_FAILED: {e}"))?;
            conn.execute(
                "INSERT OR REPLACE INTO meta (key, value) VALUES ('data_cursor', '0')",
                [],
            )
            .map_err(|e| format!("PMTILES_V2_META_WRITE_FAILED: {e}"))?;
        }

        let committed_cursor: u64 = conn
            .query_row(
                "SELECT value FROM meta WHERE key = 'data_cursor'",
                [],
                |row| row.get::<_, String>(0),
            )
            .optional()
            .map_err(|e| format!("PMTILES_V2_CURSOR_READ_FAILED: {e}"))?
            .and_then(|s| s.parse::<u64>().ok())
            .unwrap_or(0);

        let detected_tile_type: Option<u8> = conn
            .query_row(
                "SELECT value FROM meta WHERE key = 'tile_type'",
                [],
                |row| row.get::<_, String>(0),
            )
            .optional()
            .map_err(|e| format!("PMTILES_V2_TILE_TYPE_READ_FAILED: {e}"))?
            .and_then(|s| s.parse::<u8>().ok());

        let min_zoom: Option<u8> = conn
            .query_row("SELECT value FROM meta WHERE key = 'min_zoom'", [], |row| {
                row.get::<_, String>(0)
            })
            .optional()
            .map_err(|e| format!("PMTILES_V2_MINZ_READ_FAILED: {e}"))?
            .and_then(|s| s.parse::<u8>().ok());

        let max_zoom: Option<u8> = conn
            .query_row("SELECT value FROM meta WHERE key = 'max_zoom'", [], |row| {
                row.get::<_, String>(0)
            })
            .optional()
            .map_err(|e| format!("PMTILES_V2_MAXZ_READ_FAILED: {e}"))?
            .and_then(|s| s.parse::<u8>().ok());

        let mut data_file = open_writable_sidecar_nofollow(&data_path, false, false, true)?;

        let actual_len = data_file
            .metadata()
            .map_err(|e| format!("PMTILES_V2_DATA_META_FAILED: {e}"))?
            .len();

        // Truncate any uncommitted trailing bytes from an interrupted run so
        // `data_cursor` matches SQLite's committed state atomically.
        let safe_cursor = if actual_len >= committed_cursor {
            if actual_len > committed_cursor {
                data_file
                    .set_len(committed_cursor)
                    .map_err(|e| format!("PMTILES_V2_DATA_TRUNCATE_FAILED: {e}"))?;
            }
            committed_cursor
        } else {
            // Blob file is shorter than SQLite cursor; reset cleanly.
            drop(data_file);
            drop(conn);
            remove_sidecar_files(&data_path, &index_path, &leaves_path, &part_final_path);
            return Self::open_or_resume(dest_path, resume_fingerprint, false);
        };

        data_file
            .seek(SeekFrom::Start(safe_cursor))
            .map_err(|e| format!("PMTILES_V2_DATA_SEEK_FAILED: {e}"))?;

        Ok(Self {
            dest_path: dest_path.to_path_buf(),
            data_path,
            index_path,
            leaves_path,
            part_final_path,
            resume_fingerprint: resume_fingerprint.to_owned(),
            conn: Some(conn),
            data_file: Some(data_file),
            data_cursor: safe_cursor,
            detected_tile_type,
            min_zoom,
            max_zoom,
            pending_tiles: Vec::with_capacity(BATCH_FLUSH_THRESHOLD),
            pending_tile_ids: HashMap::with_capacity(BATCH_FLUSH_THRESHOLD),
            pending_contents: HashMap::with_capacity(BATCH_FLUSH_THRESHOLD),
        })
    }

    pub fn contains_tile(&self, z: u8, x: u32, y: u32) -> Result<bool, String> {
        let tile_id = zxy_to_tile_id(z, x, y)?;
        if self.pending_tile_ids.contains_key(&tile_id) {
            return Ok(true);
        }
        let Some(ref conn) = self.conn else {
            return Err("PMTILES_V2_SESSION_CLOSED".to_owned());
        };
        let found: Option<i64> = conn
            .query_row(
                "SELECT 1 FROM tiles WHERE tile_id = ?1 LIMIT 1",
                params![tile_id as i64],
                |row| row.get(0),
            )
            .optional()
            .map_err(|e| format!("PMTILES_V2_CONTAINS_FAILED: {e}"))?;
        Ok(found.is_some())
    }

    pub fn write_tile(&mut self, z: u8, x: u32, y: u32, payload: &[u8]) -> Result<(), String> {
        if payload.is_empty() {
            return Err("PMTILES_V2_EMPTY_TILE".to_owned());
        }
        if payload.len() > MAX_PMTILES_TILE_BYTES {
            return Err(format!(
                "PMTILES_V2_TILE_TOO_LARGE: single tile ({} bytes) exceeds 8 MiB PMTiles limit",
                payload.len()
            ));
        }
        let detected = detect_tile_type_bytes(payload);
        if detected == TILE_TYPE_UNKNOWN || detected == TILE_TYPE_MVT {
            return Err(
                "PMTILES_V2_UNSUPPORTED_TILE_TYPE: PMTiles raster archive requires PNG, JPEG, or WebP tiles"
                    .to_owned(),
            );
        }
        let length = u32::try_from(payload.len())
            .map_err(|_| "PMTILES_V2_TILE_TOO_LARGE: single tile exceeds u32::MAX".to_owned())?;
        let tile_id = zxy_to_tile_id(z, x, y)?;

        if self.detected_tile_type.is_none() {
            self.detected_tile_type = Some(detected);
        }
        self.min_zoom = Some(self.min_zoom.map_or(z, |cur| cur.min(z)));
        self.max_zoom = Some(self.max_zoom.map_or(z, |cur| cur.max(z)));

        let digest = Sha256::digest(payload);
        let mut sha256 = [0u8; 32];
        sha256.copy_from_slice(&digest);

        // Content deduplication: check pending batch first, then SQLite `contents`.
        let existing_loc = if let Some(&loc) = self.pending_contents.get(&sha256) {
            Some(loc)
        } else {
            let Some(ref conn) = self.conn else {
                return Err("PMTILES_V2_SESSION_CLOSED".to_owned());
            };
            conn.query_row(
                "SELECT offset, length FROM contents WHERE sha256 = ?1 LIMIT 1",
                params![&sha256[..]],
                |row| {
                    let off: i64 = row.get(0)?;
                    let len: i64 = row.get(1)?;
                    Ok((off.max(0) as u64, len.max(0) as u32))
                },
            )
            .optional()
            .map_err(|e| format!("PMTILES_V2_DEDUP_LOOKUP_FAILED: {e}"))?
        };

        let (offset, is_new_content) = if let Some((off, _len)) = existing_loc {
            (off, false)
        } else {
            let Some(ref mut data_file) = self.data_file else {
                return Err("PMTILES_V2_DATA_FILE_CLOSED".to_owned());
            };
            let off = self.data_cursor;
            data_file
                .write_all(payload)
                .map_err(|e| format!("PMTILES_V2_DATA_WRITE_FAILED: {e}"))?;
            self.data_cursor = self
                .data_cursor
                .checked_add(u64::from(length))
                .ok_or_else(|| "PMTILES_V2_OFFSET_OVERFLOW".to_owned())?;
            self.pending_contents.insert(sha256, (off, length));
            (off, true)
        };

        self.pending_tile_ids.insert(tile_id, ());
        self.pending_tiles.push(PendingTileRow {
            tile_id,
            z,
            sha256,
            offset,
            length,
            is_new_content,
        });

        if self.pending_tiles.len() >= BATCH_FLUSH_THRESHOLD {
            self.flush_batch()?;
        }
        Ok(())
    }

    pub fn flush_batch(&mut self) -> Result<(), String> {
        if self.pending_tiles.is_empty() {
            return Ok(());
        }
        if let Some(ref mut data_file) = self.data_file {
            data_file
                .flush()
                .map_err(|e| format!("PMTILES_V2_DATA_FLUSH_FAILED: {e}"))?;
        }
        let Some(ref mut conn) = self.conn else {
            return Err("PMTILES_V2_SESSION_CLOSED".to_owned());
        };
        let tx = conn
            .transaction()
            .map_err(|e| format!("PMTILES_V2_TX_BEGIN_FAILED: {e}"))?;
        {
            let mut stmt_content = tx
                .prepare_cached(
                    "INSERT OR IGNORE INTO contents (sha256, offset, length) VALUES (?1, ?2, ?3)",
                )
                .map_err(|e| format!("PMTILES_V2_PREPARE_CONTENT_FAILED: {e}"))?;
            let mut stmt_tile = tx
                .prepare_cached(
                    "INSERT OR REPLACE INTO tiles (tile_id, offset, length) VALUES (?1, ?2, ?3)",
                )
                .map_err(|e| format!("PMTILES_V2_PREPARE_TILE_FAILED: {e}"))?;

            for row in &self.pending_tiles {
                if row.is_new_content {
                    stmt_content
                        .execute(params![
                            &row.sha256[..],
                            row.offset as i64,
                            i64::from(row.length)
                        ])
                        .map_err(|e| format!("PMTILES_V2_INSERT_CONTENT_FAILED: {e}"))?;
                }
                stmt_tile
                    .execute(params![
                        row.tile_id as i64,
                        row.offset as i64,
                        i64::from(row.length)
                    ])
                    .map_err(|e| format!("PMTILES_V2_INSERT_TILE_FAILED: {e}"))?;
                let _ = row.z;
            }
        }
        tx.execute(
            "INSERT OR REPLACE INTO meta (key, value) VALUES ('data_cursor', ?1)",
            params![self.data_cursor.to_string()],
        )
        .map_err(|e| format!("PMTILES_V2_META_CURSOR_FAILED: {e}"))?;
        if let Some(tt) = self.detected_tile_type {
            tx.execute(
                "INSERT OR REPLACE INTO meta (key, value) VALUES ('tile_type', ?1)",
                params![tt.to_string()],
            )
            .map_err(|e| format!("PMTILES_V2_META_TYPE_FAILED: {e}"))?;
        }
        if let Some(min_z) = self.min_zoom {
            tx.execute(
                "INSERT OR REPLACE INTO meta (key, value) VALUES ('min_zoom', ?1)",
                params![min_z.to_string()],
            )
            .map_err(|e| format!("PMTILES_V2_META_MINZ_FAILED: {e}"))?;
        }
        if let Some(max_z) = self.max_zoom {
            tx.execute(
                "INSERT OR REPLACE INTO meta (key, value) VALUES ('max_zoom', ?1)",
                params![max_z.to_string()],
            )
            .map_err(|e| format!("PMTILES_V2_META_MAXZ_FAILED: {e}"))?;
        }
        tx.commit()
            .map_err(|e| format!("PMTILES_V2_TX_COMMIT_FAILED: {e}"))?;

        self.pending_tiles.clear();
        self.pending_tile_ids.clear();
        self.pending_contents.clear();
        Ok(())
    }

    /// Flush buffered tiles and checkpoint WAL, keeping all sidecars on disk so
    /// a resumed session continues seamlessly.
    pub fn pause_and_flush(&mut self) -> Result<(), String> {
        self.flush_batch()?;
        if let Some(ref mut data_file) = self.data_file {
            data_file
                .sync_data()
                .map_err(|e| format!("PMTILES_V2_DATA_SYNC_FAILED: {e}"))?;
        }
        if let Some(ref conn) = self.conn {
            let _ = conn.execute_batch("PRAGMA wal_checkpoint(PASSIVE);");
        }
        Ok(())
    }

    /// Abort session and remove all temporary sidecar files cleanly.
    pub fn abort_and_cleanup(mut self) {
        self.pending_tiles.clear();
        self.pending_tile_ids.clear();
        self.pending_contents.clear();
        drop(self.data_file.take());
        drop(self.conn.take());
        remove_sidecar_files(
            &self.data_path,
            &self.index_path,
            &self.leaves_path,
            &self.part_final_path,
        );
    }

    /// Finalize the PMTiles v3 archive by streaming sorted entries from the
    /// SQLite index directly into leaf directories (bounded RAM, zero full-dir
    /// `Vec`) and streaming tile payloads from `<dest>.part.tiles`.
    pub fn finalize(
        self,
        meta: PmTilesWriteMetadata<'_>,
        control: Option<&XyzTileControl>,
    ) -> Result<FinalizeOutcome<PmTilesWriteSummary>, String> {
        self.finalize_with_root_limit(meta, PMTILES_MAX_ROOT_DIR_BYTES, control)
    }

    pub(crate) fn finalize_with_root_limit(
        mut self,
        meta: PmTilesWriteMetadata<'_>,
        max_root_bytes: usize,
        control: Option<&XyzTileControl>,
    ) -> Result<FinalizeOutcome<PmTilesWriteSummary>, String> {
        let result = self.finalize_inner(&meta, max_root_bytes, control);
        match result {
            Ok(summary) => Ok(FinalizeOutcome::Completed(summary)),
            Err(PmTilesFinalizeStepErr::Cancelled) => {
                self.abort_and_cleanup();
                Ok(FinalizeOutcome::Cancelled)
            }
            Err(PmTilesFinalizeStepErr::Paused) => {
                // Abort only transient packaging artifacts (`.part.leaves`,
                // `.part.final`) and preserve `.part.tiles` + `.pmtiles.index.sqlite`
                // so Resume finishes packaging without re-downloading tiles.
                let _ = fs::remove_file(&self.leaves_path);
                let _ = fs::remove_file(&self.part_final_path);
                let _ = self.pause_and_flush();
                Ok(FinalizeOutcome::Paused)
            }
            Err(PmTilesFinalizeStepErr::Failed(err)) => {
                let _ = fs::remove_file(&self.leaves_path);
                let _ = fs::remove_file(&self.part_final_path);
                if control.is_some_and(XyzTileControl::is_cancelled) {
                    self.abort_and_cleanup();
                    return Ok(FinalizeOutcome::Cancelled);
                }
                if control.is_some_and(XyzTileControl::is_paused) {
                    let _ = self.pause_and_flush();
                    return Ok(FinalizeOutcome::Paused);
                }
                Err(err)
            }
        }
    }

    fn finalize_inner(
        &mut self,
        meta: &PmTilesWriteMetadata<'_>,
        max_root_bytes: usize,
        control: Option<&XyzTileControl>,
    ) -> Result<PmTilesWriteSummary, PmTilesFinalizeStepErr> {
        check_pmtiles_control(control)?;
        self.flush_batch().map_err(PmTilesFinalizeStepErr::Failed)?;
        if let Some(ref mut data_file) = self.data_file {
            data_file.sync_all().map_err(|e| {
                PmTilesFinalizeStepErr::Failed(format!("PMTILES_V2_DATA_SYNC_FAILED: {e}"))
            })?;
        }
        check_pmtiles_control(control)?;
        drop(self.data_file.take());

        let conn = self.conn.as_ref().ok_or_else(|| {
            PmTilesFinalizeStepErr::Failed("PMTILES_V2_SESSION_CLOSED".to_owned())
        })?;

        let addressed_tiles_count: u64 = conn
            .query_row("SELECT COUNT(*) FROM tiles", [], |row| row.get::<_, i64>(0))
            .map_err(|e| {
                PmTilesFinalizeStepErr::Failed(format!("PMTILES_V2_COUNT_TILES_FAILED: {e}"))
            })?
            .max(0) as u64;
        if addressed_tiles_count == 0 {
            return Err(PmTilesFinalizeStepErr::Failed(
                "PMTILES_V2_NO_TILES: cannot finalize empty PMTiles archive".to_owned(),
            ));
        }

        let tile_contents_count: u64 = conn
            .query_row("SELECT COUNT(*) FROM contents", [], |row| {
                row.get::<_, i64>(0)
            })
            .map_err(|e| {
                PmTilesFinalizeStepErr::Failed(format!("PMTILES_V2_COUNT_CONTENTS_FAILED: {e}"))
            })?
            .max(0) as u64;

        let (min_zoom, max_zoom) = match (self.min_zoom, self.max_zoom) {
            (Some(mn), Some(mx)) => (mn, mx),
            _ => {
                let min_id: i64 = conn
                    .query_row("SELECT MIN(tile_id) FROM tiles", [], |row| row.get(0))
                    .map_err(|e| {
                        PmTilesFinalizeStepErr::Failed(format!("PMTILES_V2_MIN_ID_FAILED: {e}"))
                    })?;
                let max_id: i64 = conn
                    .query_row("SELECT MAX(tile_id) FROM tiles", [], |row| row.get(0))
                    .map_err(|e| {
                        PmTilesFinalizeStepErr::Failed(format!("PMTILES_V2_MAX_ID_FAILED: {e}"))
                    })?;
                let (mn, _, _) =
                    tile_id_to_zxy(min_id.max(0) as u64).map_err(PmTilesFinalizeStepErr::Failed)?;
                let (mx, _, _) =
                    tile_id_to_zxy(max_id.max(0) as u64).map_err(PmTilesFinalizeStepErr::Failed)?;
                (mn, mx)
            }
        };

        // Stream sorted tiles from SQLite into root/leaf directories with
        // bounded RAM (never materializes the full tile directory in memory).
        let (root_bytes, leaf_dirs_len, tile_entries_count) =
            stream_build_directories(conn, &self.leaves_path, max_root_bytes, control)?;

        check_pmtiles_control(control)?;

        // Checkpoint WAL before closing SQLite so staged `.pmtiles.index.sqlite`
        // remains cleanly resumable if Pause hits during the copy loop below.
        let _ = conn.execute_batch("PRAGMA wal_checkpoint(PASSIVE);");
        // Close SQLite connection before final rename & sidecar cleanup so
        // Windows never holds open file locks.
        drop(self.conn.take());

        let tile_type = self
            .detected_tile_type
            .unwrap_or_else(|| detect_tile_type_ext(meta.fallback_ext));
        let bounds = meta.bounds_wgs84;
        let center_lon = (bounds[0] + bounds[2]) * 0.5;
        let center_lat = (bounds[1] + bounds[3]) * 0.5;
        let center_zoom = meta.center_zoom.clamp(min_zoom, max_zoom);
        let metadata_bytes = build_metadata_gzip(meta, tile_type, min_zoom, max_zoom)
            .map_err(PmTilesFinalizeStepErr::Failed)?;

        let tile_data_len = self.data_cursor;
        let root_dir_offset = PMTILES_HEADER_LEN as u64;
        let root_dir_len = root_bytes.len() as u64;
        let metadata_offset = root_dir_offset + root_dir_len;
        let metadata_len = metadata_bytes.len() as u64;
        let leaf_dirs_offset = metadata_offset + metadata_len;
        let tile_data_offset = leaf_dirs_offset + leaf_dirs_len;

        let mut header = [0u8; PMTILES_HEADER_LEN];
        header[0..7].copy_from_slice(b"PMTiles");
        header[7] = 3;
        header[8..16].copy_from_slice(&root_dir_offset.to_le_bytes());
        header[16..24].copy_from_slice(&root_dir_len.to_le_bytes());
        header[24..32].copy_from_slice(&metadata_offset.to_le_bytes());
        header[32..40].copy_from_slice(&metadata_len.to_le_bytes());
        header[40..48].copy_from_slice(&leaf_dirs_offset.to_le_bytes());
        header[48..56].copy_from_slice(&leaf_dirs_len.to_le_bytes());
        header[56..64].copy_from_slice(&tile_data_offset.to_le_bytes());
        header[64..72].copy_from_slice(&tile_data_len.to_le_bytes());
        header[72..80].copy_from_slice(&addressed_tiles_count.to_le_bytes());
        header[80..88].copy_from_slice(&tile_entries_count.to_le_bytes());
        header[88..96].copy_from_slice(&tile_contents_count.to_le_bytes());
        header[96] = 0; // clustered = false (tiles written concurrently out of Hilbert order)
        header[97] = COMPRESSION_GZIP;
        header[98] = COMPRESSION_NONE;
        header[99] = tile_type;
        header[100] = min_zoom;
        header[101] = max_zoom;
        header[102..106].copy_from_slice(&coord_to_e7(bounds[0]).to_le_bytes());
        header[106..110].copy_from_slice(&coord_to_e7(bounds[1]).to_le_bytes());
        header[110..114].copy_from_slice(&coord_to_e7(bounds[2]).to_le_bytes());
        header[114..118].copy_from_slice(&coord_to_e7(bounds[3]).to_le_bytes());
        header[118] = center_zoom;
        header[119..123].copy_from_slice(&coord_to_e7(center_lon).to_le_bytes());
        header[123..127].copy_from_slice(&coord_to_e7(center_lat).to_le_bytes());

        let _ = fs::remove_file(&self.part_final_path);
        let (part_handle, expected_dev_ino) = {
            let out_file =
                open_writable_sidecar_nofollow(&self.part_final_path, true, false, false)
                    .map_err(PmTilesFinalizeStepErr::Failed)?;
            let mut out = BufWriter::with_capacity(COPY_CHUNK_BYTES, out_file);
            out.write_all(&header)
                .and_then(|_| out.write_all(&root_bytes))
                .and_then(|_| out.write_all(&metadata_bytes))
                .map_err(|e| {
                    PmTilesFinalizeStepErr::Failed(format!("PMTILES_V2_HEADER_WRITE_FAILED: {e}"))
                })?;

            if leaf_dirs_len > 0 {
                let leaf_file =
                    open_file_readonly_nofollow(&self.leaves_path, "PMTILES_V2_LEAVES_OPEN_FAILED")
                        .map_err(PmTilesFinalizeStepErr::Failed)?;
                let mut leaf_reader =
                    BufReader::with_capacity(64 * 1024, leaf_file.take(leaf_dirs_len));
                let copied = copy_interruptible(
                    &mut leaf_reader,
                    &mut out,
                    control,
                    "PMTILES_V2_LEAVES_COPY_FAILED",
                )?;
                if copied != leaf_dirs_len {
                    return Err(PmTilesFinalizeStepErr::Failed(format!(
                        "PMTILES_V2_LEAVES_TRUNCATED: expected {leaf_dirs_len}, copied {copied}"
                    )));
                }
            }

            if tile_data_len > 0 {
                let blob_file =
                    open_file_readonly_nofollow(&self.data_path, "PMTILES_V2_DATA_OPEN_FAILED")
                        .map_err(PmTilesFinalizeStepErr::Failed)?;
                let mut blob_reader =
                    BufReader::with_capacity(COPY_CHUNK_BYTES, blob_file.take(tile_data_len));
                let copied = copy_interruptible(
                    &mut blob_reader,
                    &mut out,
                    control,
                    "PMTILES_V2_DATA_COPY_FAILED",
                )?;
                if copied != tile_data_len {
                    return Err(PmTilesFinalizeStepErr::Failed(format!(
                        "PMTILES_V2_DATA_TRUNCATED: expected {tile_data_len}, copied {copied}"
                    )));
                }
            }

            check_pmtiles_control(control)?;

            out.flush().map_err(|e| {
                PmTilesFinalizeStepErr::Failed(format!("PMTILES_V2_FINAL_FLUSH_FAILED: {e}"))
            })?;
            let inner = out.into_inner().map_err(|e| {
                PmTilesFinalizeStepErr::Failed(format!("PMTILES_V2_FINAL_INTO_INNER_FAILED: {e}"))
            })?;
            inner.sync_all().map_err(|e| {
                PmTilesFinalizeStepErr::Failed(format!("PMTILES_V2_FINAL_SYNC_FAILED: {e}"))
            })?;
            let dev_ino = file_dev_ino(&inner);
            (inner, dev_ino)
        };

        if let Err(step_err) = check_pmtiles_control(control) {
            drop(part_handle);
            return Err(step_err);
        }

        invalidate_local_pmtiles_cache(&self.dest_path);
        #[cfg(not(unix))]
        drop(part_handle);
        atomic_replace_verified_file(
            &self.part_final_path,
            &self.dest_path,
            expected_dev_ino,
            "PMTILES_V2_RENAME",
        )
        .map_err(PmTilesFinalizeStepErr::Failed)?;
        #[cfg(unix)]
        drop(part_handle);

        remove_sidecar_files(
            &self.data_path,
            &self.index_path,
            &self.leaves_path,
            &self.part_final_path,
        );

        let final_bytes = fs::metadata(&self.dest_path).map(|m| m.len()).unwrap_or(0);
        let _ = &self.resume_fingerprint;

        Ok(PmTilesWriteSummary {
            output_path: self.dest_path.to_string_lossy().into_owned(),
            bytes: final_bytes,
            addressed_tiles_count,
            tile_entries_count,
            tile_contents_count,
            tile_type,
            min_zoom,
            max_zoom,
            root_dir_len,
            leaf_dirs_len,
        })
    }
}

enum PmTilesFinalizeStepErr {
    Paused,
    Cancelled,
    Failed(String),
}

#[inline]
fn check_pmtiles_control(control: Option<&XyzTileControl>) -> Result<(), PmTilesFinalizeStepErr> {
    if control.is_some_and(XyzTileControl::is_cancelled) {
        return Err(PmTilesFinalizeStepErr::Cancelled);
    }
    if control.is_some_and(XyzTileControl::is_paused) {
        return Err(PmTilesFinalizeStepErr::Paused);
    }
    Ok(())
}

fn copy_interruptible<R: Read, W: Write>(
    reader: &mut R,
    writer: &mut W,
    control: Option<&XyzTileControl>,
    err_code: &str,
) -> Result<u64, PmTilesFinalizeStepErr> {
    let mut buf = vec![0u8; COPY_CHUNK_BYTES];
    let mut total = 0u64;
    loop {
        check_pmtiles_control(control)?;
        let n = reader
            .read(&mut buf)
            .map_err(|e| PmTilesFinalizeStepErr::Failed(format!("{err_code}: {e}")))?;
        if n == 0 {
            break;
        }
        writer
            .write_all(&buf[..n])
            .map_err(|e| PmTilesFinalizeStepErr::Failed(format!("{err_code}: {e}")))?;
        total = total.saturating_add(n as u64);
    }
    Ok(total)
}

pub(crate) fn open_writable_sidecar_nofollow(
    path: &Path,
    create_new: bool,
    truncate: bool,
    read: bool,
) -> Result<File, String> {
    preflight_safe_output_file(path, "XYZ_SIDECAR")?;
    let mut opts = OpenOptions::new();
    if create_new {
        opts.create_new(true);
    } else {
        opts.create(true);
    }
    opts.write(true).truncate(truncate).read(read);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        opts.custom_flags(libc::O_NOFOLLOW);
    }
    #[cfg(windows)]
    {
        if let Ok(meta) = fs::symlink_metadata(path) {
            if meta.file_type().is_symlink() {
                return Err(format!(
                    "XYZ_SIDECAR_SYMLINK_REJECTED: refusing to open symlink '{}'",
                    path.display()
                ));
            }
        }
    }
    opts.open(path)
        .map_err(|e| format!("XYZ_SIDECAR_OPEN_FAILED: {}: {e}", path.display()))
}

fn preflight_all_sidecars(
    data_path: &Path,
    index_path: &Path,
    leaves_path: &Path,
    part_final_path: &Path,
) -> Result<(), String> {
    preflight_safe_output_file(data_path, "PMTILES_V2_DATA")?;
    preflight_safe_output_file(index_path, "PMTILES_V2_INDEX")?;
    preflight_safe_output_file(leaves_path, "PMTILES_V2_LEAVES")?;
    preflight_safe_output_file(part_final_path, "PMTILES_V2_PART_FINAL")?;
    let idx_str = index_path.as_os_str().to_string_lossy();
    preflight_safe_output_file(&PathBuf::from(format!("{idx_str}-wal")), "PMTILES_V2_WAL")?;
    preflight_safe_output_file(&PathBuf::from(format!("{idx_str}-shm")), "PMTILES_V2_SHM")?;
    Ok(())
}

fn open_index_sqlite(index_path: &Path) -> Result<Connection, String> {
    preflight_safe_output_file(index_path, "PMTILES_V2_INDEX")?;
    let idx_str = index_path.as_os_str().to_string_lossy();
    preflight_safe_output_file(&PathBuf::from(format!("{idx_str}-wal")), "PMTILES_V2_WAL")?;
    preflight_safe_output_file(&PathBuf::from(format!("{idx_str}-shm")), "PMTILES_V2_SHM")?;
    let conn =
        Connection::open(index_path).map_err(|e| format!("PMTILES_V2_SQLITE_OPEN_FAILED: {e}"))?;
    conn.execute_batch(
        "PRAGMA journal_mode = WAL;
         PRAGMA synchronous = NORMAL;
         PRAGMA cache_size = -8192;
         PRAGMA temp_store = MEMORY;
         CREATE TABLE IF NOT EXISTS meta (
             key TEXT PRIMARY KEY,
             value TEXT NOT NULL
         ) WITHOUT ROWID;
         CREATE TABLE IF NOT EXISTS contents (
             sha256 BLOB PRIMARY KEY,
             offset INTEGER NOT NULL,
             length INTEGER NOT NULL
         ) WITHOUT ROWID;
         CREATE TABLE IF NOT EXISTS tiles (
             tile_id INTEGER PRIMARY KEY,
             offset INTEGER NOT NULL,
             length INTEGER NOT NULL
         ) WITHOUT ROWID;",
    )
    .map_err(|e| format!("PMTILES_V2_SQLITE_INIT_FAILED: {e}"))?;
    Ok(conn)
}

fn remove_sidecar_files(
    data_path: &Path,
    index_path: &Path,
    leaves_path: &Path,
    part_final_path: &Path,
) {
    let _ = fs::remove_file(data_path);
    let _ = fs::remove_file(index_path);
    let _ = fs::remove_file(leaves_path);
    let _ = fs::remove_file(part_final_path);
    let idx_str = index_path.as_os_str().to_string_lossy();
    let _ = fs::remove_file(PathBuf::from(format!("{idx_str}-wal")));
    let _ = fs::remove_file(PathBuf::from(format!("{idx_str}-shm")));
}

/// Stream sorted `tiles` rows from SQLite with on-the-fly RLE compression into
/// either a single root directory (if it fits within `max_root_bytes`) or a
/// sequence of gzip-compressed leaf directories written to `leaves_path` and
/// indexed by a compact root directory.
fn stream_build_directories(
    conn: &Connection,
    leaves_path: &Path,
    max_root_bytes: usize,
    control: Option<&XyzTileControl>,
) -> Result<(Vec<u8>, u64, u64), PmTilesFinalizeStepErr> {
    let mut chunk_size = DEFAULT_LEAF_CHUNK_ENTRIES;
    loop {
        check_pmtiles_control(control)?;
        let _ = fs::remove_file(leaves_path);
        let mut leaves_writer: Option<BufWriter<File>> = None;
        let mut leaves_offset: u64 = 0;
        let mut root_entries: Vec<PmTilesDirEntry> = Vec::new();
        let mut chunk: Vec<PmTilesDirEntry> = Vec::with_capacity(chunk_size.min(4096));
        let mut current_run: Option<PmTilesDirEntry> = None;
        let mut total_rle_entries: u64 = 0;
        let mut scanned_rows: u64 = 0;

        let mut stmt = conn
            .prepare("SELECT tile_id, offset, length FROM tiles ORDER BY tile_id ASC")
            .map_err(|e| {
                PmTilesFinalizeStepErr::Failed(format!("PMTILES_V2_STREAM_PREPARE_FAILED: {e}"))
            })?;
        let mut rows = stmt.query([]).map_err(|e| {
            PmTilesFinalizeStepErr::Failed(format!("PMTILES_V2_STREAM_QUERY_FAILED: {e}"))
        })?;

        while let Some(row) = rows.next().map_err(|e| {
            PmTilesFinalizeStepErr::Failed(format!("PMTILES_V2_STREAM_ROW_FAILED: {e}"))
        })? {
            scanned_rows += 1;
            if scanned_rows.is_multiple_of(256) {
                check_pmtiles_control(control)?;
            }
            let tile_id = row
                .get::<_, i64>(0)
                .map_err(|e| {
                    PmTilesFinalizeStepErr::Failed(format!("PMTILES_V2_ROW_TILE_ID_FAILED: {e}"))
                })?
                .max(0) as u64;
            let offset = row
                .get::<_, i64>(1)
                .map_err(|e| {
                    PmTilesFinalizeStepErr::Failed(format!("PMTILES_V2_ROW_OFFSET_FAILED: {e}"))
                })?
                .max(0) as u64;
            let length = row
                .get::<_, i64>(2)
                .map_err(|e| {
                    PmTilesFinalizeStepErr::Failed(format!("PMTILES_V2_ROW_LENGTH_FAILED: {e}"))
                })?
                .max(0) as u32;

            if let Some(ref mut run) = current_run {
                let next_expected = run.tile_id.saturating_add(u64::from(run.run_length));
                if tile_id == next_expected
                    && run.offset == offset
                    && run.length == length
                    && run.run_length < u32::MAX
                {
                    run.run_length += 1;
                    continue;
                }
                let finished = *run;
                chunk.push(finished);
                total_rle_entries = total_rle_entries.saturating_add(1);
                if chunk.len() >= chunk_size {
                    spill_leaf_chunk(
                        &mut chunk,
                        leaves_path,
                        &mut leaves_writer,
                        &mut leaves_offset,
                        &mut root_entries,
                    )
                    .map_err(PmTilesFinalizeStepErr::Failed)?;
                }
            }
            current_run = Some(PmTilesDirEntry {
                tile_id,
                offset,
                length,
                run_length: 1,
            });
        }

        if let Some(last) = current_run.take() {
            chunk.push(last);
            total_rle_entries = total_rle_entries.saturating_add(1);
        }

        // Fast path: everything fit in a single chunk and no leaves were spilled.
        if root_entries.is_empty() {
            let (serialized, uncompressed_len) =
                serialize_directory_checked(&chunk).map_err(PmTilesFinalizeStepErr::Failed)?;
            if serialized.len() <= max_root_bytes
                && uncompressed_len <= MAX_PMTILES_UNCOMPRESSED_DIR_BYTES
            {
                return Ok((serialized, 0, total_rle_entries));
            }
            // Single chunk exceeded `max_root_bytes` or uncompressed limit;
            // split into leaves with progressively larger sub-chunks so we
            // never loop identically on `chunk_size`.
            let target_leaves = (serialized.len() / max_root_bytes.max(1)).saturating_add(2);
            let mut sub_size = (chunk.len() / target_leaves).max(16);
            loop {
                check_pmtiles_control(control)?;
                let _ = fs::remove_file(leaves_path);
                let mut sub_writer: Option<BufWriter<File>> = None;
                let mut sub_offset: u64 = 0;
                let mut sub_roots: Vec<PmTilesDirEntry> = Vec::new();
                for sub in chunk.chunks(sub_size) {
                    check_pmtiles_control(control)?;
                    let mut owned = sub.to_vec();
                    spill_leaf_chunk(
                        &mut owned,
                        leaves_path,
                        &mut sub_writer,
                        &mut sub_offset,
                        &mut sub_roots,
                    )
                    .map_err(PmTilesFinalizeStepErr::Failed)?;
                }
                if let Some(mut w) = sub_writer {
                    w.flush().map_err(|e| {
                        PmTilesFinalizeStepErr::Failed(format!(
                            "PMTILES_V2_LEAVES_FLUSH_FAILED: {e}"
                        ))
                    })?;
                }
                let (root_bytes, root_uncompressed) = serialize_directory_checked(&sub_roots)
                    .map_err(PmTilesFinalizeStepErr::Failed)?;
                if root_bytes.len() <= max_root_bytes
                    && root_uncompressed <= MAX_PMTILES_UNCOMPRESSED_DIR_BYTES
                {
                    return Ok((root_bytes, sub_offset, total_rle_entries));
                }
                if sub_size >= chunk.len() {
                    return Err(PmTilesFinalizeStepErr::Failed(format!(
                        "PMTILES_V2_ROOT_DIR_EXCEEDED: root directory ({} bytes) exceeds limit {max_root_bytes} bytes",
                        root_bytes.len()
                    )));
                }
                sub_size = sub_size.saturating_mul(2).min(chunk.len());
            }
        } else {
            if !chunk.is_empty() {
                spill_leaf_chunk(
                    &mut chunk,
                    leaves_path,
                    &mut leaves_writer,
                    &mut leaves_offset,
                    &mut root_entries,
                )
                .map_err(PmTilesFinalizeStepErr::Failed)?;
            }
            if let Some(mut w) = leaves_writer {
                w.flush().map_err(|e| {
                    PmTilesFinalizeStepErr::Failed(format!("PMTILES_V2_LEAVES_FLUSH_FAILED: {e}"))
                })?;
            }
            let (root_bytes, root_uncompressed) = serialize_directory_checked(&root_entries)
                .map_err(PmTilesFinalizeStepErr::Failed)?;
            if root_bytes.len() <= max_root_bytes
                && root_uncompressed <= MAX_PMTILES_UNCOMPRESSED_DIR_BYTES
            {
                return Ok((root_bytes, leaves_offset, total_rle_entries));
            }
        }

        // Root directory exceeded `max_root_bytes` — double chunk size to reduce
        // root entry count and retry cleanly.
        if chunk_size >= 65_536 {
            return Err(PmTilesFinalizeStepErr::Failed(format!(
                "PMTILES_V2_ROOT_DIR_EXCEEDED: root directory still exceeds {max_root_bytes} bytes at leaf chunk {chunk_size}"
            )));
        }
        chunk_size = chunk_size.saturating_mul(2);
    }
}

fn spill_leaf_chunk(
    chunk: &mut Vec<PmTilesDirEntry>,
    leaves_path: &Path,
    leaves_writer: &mut Option<BufWriter<File>>,
    leaves_offset: &mut u64,
    root_entries: &mut Vec<PmTilesDirEntry>,
) -> Result<(), String> {
    if chunk.is_empty() {
        return Ok(());
    }
    let first_tile_id = chunk[0].tile_id;
    let (leaf_bytes, uncompressed_len) = serialize_directory_checked(chunk)?;
    if uncompressed_len > MAX_PMTILES_UNCOMPRESSED_DIR_BYTES {
        return Err(format!(
            "PMTILES_V2_LEAF_UNCOMPRESSED_EXCEEDED: leaf directory uncompressed size ({uncompressed_len} bytes) exceeds 2 MiB limit"
        ));
    }
    let leaf_len =
        u32::try_from(leaf_bytes.len()).map_err(|_| "PMTILES_V2_LEAF_TOO_LARGE".to_owned())?;

    if leaves_writer.is_none() {
        let f = open_writable_sidecar_nofollow(leaves_path, false, true, false)?;
        *leaves_writer = Some(BufWriter::with_capacity(64 * 1024, f));
    }
    if let Some(ref mut writer) = leaves_writer {
        writer
            .write_all(&leaf_bytes)
            .map_err(|e| format!("PMTILES_V2_LEAVES_WRITE_FAILED: {e}"))?;
    }

    root_entries.push(PmTilesDirEntry {
        tile_id: first_tile_id,
        offset: *leaves_offset,
        length: leaf_len,
        run_length: 0, // 0 indicates leaf directory pointer in PMTiles v3 spec
    });
    *leaves_offset = leaves_offset
        .checked_add(u64::from(leaf_len))
        .ok_or_else(|| "PMTILES_V2_LEAVES_OFFSET_OVERFLOW".to_owned())?;
    chunk.clear();
    Ok(())
}

fn build_metadata_gzip(
    meta: &PmTilesWriteMetadata<'_>,
    tile_type: u8,
    min_zoom: u8,
    max_zoom: u8,
) -> Result<Vec<u8>, String> {
    let format_str = match tile_type {
        TILE_TYPE_PNG => "png",
        TILE_TYPE_JPEG => "jpg",
        TILE_TYPE_WEBP => "webp",
        TILE_TYPE_MVT => "pbf",
        _ => meta.fallback_ext,
    };
    let doc = json!({
        "name": meta.name,
        "description": meta.description,
        "format": format_str,
        "type": "baselayer",
        "minzoom": min_zoom.to_string(),
        "maxzoom": max_zoom.to_string(),
        "bounds": format!(
            "{:.6},{:.6},{:.6},{:.6}",
            meta.bounds_wgs84[0], meta.bounds_wgs84[1], meta.bounds_wgs84[2], meta.bounds_wgs84[3]
        ),
        "center": format!(
            "{:.6},{:.6},{}",
            (meta.bounds_wgs84[0] + meta.bounds_wgs84[2]) * 0.5,
            (meta.bounds_wgs84[1] + meta.bounds_wgs84[3]) * 0.5,
            meta.center_zoom.clamp(min_zoom, max_zoom),
        ),
        "generator": "EOStage-XYZ-Async-Engine-V2",
    });
    let raw =
        serde_json::to_vec(&doc).map_err(|e| format!("PMTILES_V2_METADATA_JSON_FAILED: {e}"))?;
    let mut encoder = GzEncoder::new(Vec::new(), Compression::default());
    encoder
        .write_all(&raw)
        .map_err(|e| format!("PMTILES_V2_METADATA_GZIP_FAILED: {e}"))?;
    encoder
        .finish()
        .map_err(|e| format!("PMTILES_V2_METADATA_GZIP_FINISH_FAILED: {e}"))
}

fn detect_tile_type_bytes(bytes: &[u8]) -> u8 {
    if bytes.len() >= 8 && bytes.starts_with(b"\x89PNG\r\n\x1a\n") {
        return TILE_TYPE_PNG;
    }
    if bytes.len() >= 3 && bytes[0] == 0xFF && bytes[1] == 0xD8 && bytes[2] == 0xFF {
        return TILE_TYPE_JPEG;
    }
    if bytes.len() >= 12 && &bytes[0..4] == b"RIFF" && &bytes[8..12] == b"WEBP" {
        return TILE_TYPE_WEBP;
    }
    TILE_TYPE_UNKNOWN
}

fn detect_tile_type_ext(ext: &str) -> u8 {
    match ext
        .trim()
        .trim_start_matches('.')
        .to_ascii_lowercase()
        .as_str()
    {
        "png" => TILE_TYPE_PNG,
        "jpg" | "jpeg" => TILE_TYPE_JPEG,
        "webp" => TILE_TYPE_WEBP,
        "pbf" | "mvt" => TILE_TYPE_MVT,
        _ => TILE_TYPE_UNKNOWN,
    }
}

#[inline]
fn coord_to_e7(v: f64) -> i32 {
    (v * 10_000_000.0)
        .round()
        .clamp(f64::from(i32::MIN), f64::from(i32::MAX)) as i32
}
