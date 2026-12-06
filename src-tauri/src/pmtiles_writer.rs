use base64::Engine as _;
use flate2::read::GzDecoder;
use flate2::write::GzEncoder;
use flate2::Compression;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use std::collections::{HashMap, HashSet, VecDeque};
use std::ffi::OsString;
use std::fs;
use std::io::{self, BufRead, BufReader, BufWriter, Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::UNIX_EPOCH;

fn append_path_suffix(path: &Path, suffix: &str) -> PathBuf {
    let mut os: OsString = path.as_os_str().to_os_string();
    os.push(suffix);
    PathBuf::from(os)
}

struct TempFileGuard {
    path: Option<PathBuf>,
    #[cfg(unix)]
    anchored: Option<(Arc<std::os::unix::io::OwnedFd>, OsString)>,
}

impl TempFileGuard {
    fn from_path(path: PathBuf) -> Self {
        #[cfg(unix)]
        {
            let anchored = path.parent().and_then(|parent| {
                let p = if parent.as_os_str().is_empty() {
                    Path::new(".")
                } else {
                    parent
                };
                let fname = path.file_name()?.to_os_string();
                let fd =
                    crate::geodata_tools::open_dir_anchored_nofollow_pub(p, false, "PMTILES_TMP")
                        .ok()?;
                Some((Arc::new(fd), fname))
            });
            Self {
                path: Some(path),
                anchored,
            }
        }
        #[cfg(not(unix))]
        {
            Self { path: Some(path) }
        }
    }

    #[cfg(unix)]
    fn from_anchored(
        dir_fd: Arc<std::os::unix::io::OwnedFd>,
        file_name: OsString,
        path: PathBuf,
    ) -> Self {
        Self {
            path: Some(path),
            anchored: Some((dir_fd, file_name)),
        }
    }

    fn disarm(&mut self) {
        self.path = None;
        #[cfg(unix)]
        {
            self.anchored = None;
        }
    }

    fn remove_now(&mut self) {
        #[cfg(unix)]
        {
            if let Some((dir_fd, fname)) = self.anchored.take() {
                use std::os::unix::io::AsRawFd;
                let _ = crate::geodata_tools::unlinkat_anchored_pub(dir_fd.as_raw_fd(), &fname);
                self.path = None;
                return;
            }
            self.path = None;
        }
        #[cfg(not(unix))]
        if let Some(p) = self.path.take() {
            let _ = fs::remove_file(p);
        }
    }
}

impl Drop for TempFileGuard {
    fn drop(&mut self) {
        self.remove_now();
    }
}

fn create_exclusive_writable_file(path: &Path, err_tag: &str) -> Result<fs::File, String> {
    crate::geodata_tools::preflight_safe_output_file(path, err_tag)?;
    let mut opts = fs::OpenOptions::new();
    opts.read(true).write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        opts.custom_flags(libc::O_NOFOLLOW);
    }
    #[cfg(windows)]
    {
        use std::os::windows::fs::OpenOptionsExt;
        use windows_sys::Win32::Storage::FileSystem::{
            FILE_SHARE_DELETE, FILE_SHARE_READ, FILE_SHARE_WRITE,
        };
        opts.share_mode(FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE);
    }
    opts.open(path).map_err(|e| format!("{err_tag}: {e}"))
}

fn open_existing_regular_nofollow(
    path: &Path,
    write: bool,
    append: bool,
    err_tag: &str,
) -> Result<fs::File, String> {
    crate::geodata_tools::check_no_symlink_ancestors_io(path, err_tag)?;
    let sym = fs::symlink_metadata(path).map_err(|e| format!("{err_tag}_STAT_FAILED: {e}"))?;
    if sym.file_type().is_symlink() || !sym.file_type().is_file() {
        return Err(format!(
            "{err_tag}: symlink or non-regular file rejected ({})",
            path.display()
        ));
    }
    let mut opts = fs::OpenOptions::new();
    opts.read(true);
    if write {
        opts.write(true);
    }
    if append {
        opts.append(true);
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        opts.custom_flags(libc::O_NOFOLLOW);
    }
    #[cfg(windows)]
    {
        use std::os::windows::fs::OpenOptionsExt;
        const FILE_SHARE_READ: u32 = 0x0000_0001;
        const FILE_SHARE_WRITE: u32 = 0x0000_0002;
        const FILE_SHARE_DELETE: u32 = 0x0000_0004;
        opts.share_mode(FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE);
    }
    let f = opts
        .open(path)
        .map_err(|e| format!("{err_tag}_OPEN_FAILED: {e}"))?;
    let meta = f
        .metadata()
        .map_err(|e| format!("{err_tag}_META_FAILED: {e}"))?;
    if !meta.file_type().is_file() {
        return Err(format!("{err_tag}: target is not a regular file"));
    }
    Ok(f)
}

struct PmTilesTargetLockGuard {
    in_proc_key: PathBuf,
    #[cfg(not(unix))]
    lock_path: PathBuf,
    #[cfg(unix)]
    anchored_lock: Option<(Arc<std::os::unix::io::OwnedFd>, OsString, (u64, u64))>,
    _lock_file: Option<fs::File>,
}

impl PmTilesTargetLockGuard {
    fn acquire(output_path: &Path) -> Result<Self, String> {
        let canonical_dir = output_path
            .parent()
            .and_then(|p| fs::canonicalize(p).ok())
            .unwrap_or_else(|| {
                output_path
                    .parent()
                    .map(Path::to_path_buf)
                    .unwrap_or_default()
            });
        let file_name = output_path.file_name().unwrap_or_default();
        let in_proc_key = canonical_dir.join(file_name);
        let active = active_pmtiles_target_set();
        {
            let mut set = active
                .lock()
                .map_err(|_| "PMTILES_LOCK_POISONED".to_owned())?;
            if !set.insert(in_proc_key.clone()) {
                return Err("PMTILES_CONCURRENT_WRITE_LOCKED: 同一 PMTiles 归档正在被另一任务写入，已拒绝并发覆盖".to_owned());
            }
        }
        let lock_path = append_path_suffix(output_path, ".pmtiles.lock");
        struct AcquiredLock {
            lock_file: fs::File,
            #[cfg(unix)]
            anchored_lock: Option<(Arc<std::os::unix::io::OwnedFd>, OsString, (u64, u64))>,
        }
        let open_res = (|| -> Result<AcquiredLock, String> {
            #[cfg(unix)]
            {
                use std::os::unix::fs::OpenOptionsExt;
                use std::os::unix::io::AsRawFd;
                let parent = lock_path
                    .parent()
                    .filter(|p| !p.as_os_str().is_empty())
                    .unwrap_or_else(|| Path::new("."));
                let fname = lock_path
                    .file_name()
                    .ok_or_else(|| "PMTILES_LOCK: INVALID_LOCK_FILENAME".to_owned())?
                    .to_os_string();
                let dir_fd = Arc::new(crate::geodata_tools::open_dir_anchored_nofollow_pub(
                    parent,
                    false,
                    "PMTILES_LOCK",
                )?);
                for _attempt in 0..8 {
                    crate::geodata_tools::preflight_safe_output_file(&lock_path, "PMTILES_LOCK")?;
                    let mut opts = fs::OpenOptions::new();
                    opts.create(true).truncate(false).read(true).write(true);
                    opts.custom_flags(libc::O_NOFOLLOW);
                    let f = opts
                        .open(&lock_path)
                        .map_err(|e| format!("PMTILES_LOCK_OPEN_FAILED: {e}"))?;
                    let meta = f
                        .metadata()
                        .map_err(|e| format!("PMTILES_LOCK_STAT_FAILED: {e}"))?;
                    if !meta.file_type().is_file() {
                        return Err("PMTILES_LOCK: lock path is not a regular file".to_owned());
                    }
                    f.try_lock().map_err(|e| {
                        if matches!(e, fs::TryLockError::WouldBlock) {
                            "PMTILES_CONCURRENT_WRITE_LOCKED: 同一 PMTiles 归档已被其他进程锁定，已拒绝并发覆盖".to_owned()
                        } else {
                            format!("PMTILES_LOCK_FAILED: {e}")
                        }
                    })?;
                    let Some(fd_dev_ino) = crate::geodata_tools::file_dev_ino(&f) else {
                        return Err(
                            "PMTILES_LOCK_STAT_FAILED: unable to stat locked file".to_owned()
                        );
                    };
                    let path_dev_ino = crate::geodata_tools::fstatat_dev_ino_nofollow_pub(
                        dir_fd.as_raw_fd(),
                        &fname,
                    )
                    .map_err(|e| format!("PMTILES_LOCK_STAT_FAILED: {e}"))?;
                    if path_dev_ino == Some(fd_dev_ino) {
                        return Ok(AcquiredLock {
                            lock_file: f,
                            anchored_lock: Some((dir_fd, fname, fd_dev_ino)),
                        });
                    }
                    drop(f);
                }
                Err(
                    "PMTILES_CONCURRENT_WRITE_LOCKED: 锁文件在竞争中被替换，已拒绝并发覆盖"
                        .to_owned(),
                )
            }
            #[cfg(not(unix))]
            {
                crate::geodata_tools::preflight_safe_output_file(&lock_path, "PMTILES_LOCK")?;
                let mut opts = fs::OpenOptions::new();
                opts.create(true).truncate(false).read(true).write(true);
                #[cfg(windows)]
                {
                    use std::os::windows::fs::OpenOptionsExt;
                    const FILE_SHARE_READ: u32 = 0x0000_0001;
                    const FILE_SHARE_WRITE: u32 = 0x0000_0002;
                    const FILE_SHARE_DELETE: u32 = 0x0000_0004;
                    opts.share_mode(FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE);
                }
                let f = opts
                    .open(&lock_path)
                    .map_err(|e| format!("PMTILES_LOCK_OPEN_FAILED: {e}"))?;
                let meta = f
                    .metadata()
                    .map_err(|e| format!("PMTILES_LOCK_STAT_FAILED: {e}"))?;
                if !meta.file_type().is_file() {
                    return Err("PMTILES_LOCK: lock path is not a regular file".to_owned());
                }
                f.try_lock().map_err(|e| {
                    if matches!(e, fs::TryLockError::WouldBlock) {
                        "PMTILES_CONCURRENT_WRITE_LOCKED: 同一 PMTiles 归档已被其他进程锁定，已拒绝并发覆盖".to_owned()
                    } else {
                        format!("PMTILES_LOCK_FAILED: {e}")
                    }
                })?;
                Ok(AcquiredLock { lock_file: f })
            }
        })();
        match open_res {
            Ok(acq) => Ok(Self {
                in_proc_key,
                #[cfg(unix)]
                anchored_lock: acq.anchored_lock,
                #[cfg(not(unix))]
                lock_path,
                _lock_file: Some(acq.lock_file),
            }),
            Err(err) => {
                if let Ok(mut set) = active.lock() {
                    set.remove(&in_proc_key);
                }
                Err(err)
            }
        }
    }
}

impl Drop for PmTilesTargetLockGuard {
    fn drop(&mut self) {
        #[cfg(unix)]
        if let Some((ref dir_fd, ref fname, locked_dev_ino)) = self.anchored_lock {
            use std::os::unix::io::AsRawFd;
            if let Ok(Some(cur_dev_ino)) =
                crate::geodata_tools::fstatat_dev_ino_nofollow_pub(dir_fd.as_raw_fd(), fname)
            {
                if cur_dev_ino == locked_dev_ino {
                    let _ = crate::geodata_tools::unlinkat_anchored_pub(dir_fd.as_raw_fd(), fname);
                }
            }
        }
        #[cfg(not(unix))]
        {
            let _ = self._lock_file.take();
            let _ = fs::remove_file(&self.lock_path);
        }
        static_remove_active_pmtiles_target(&self.in_proc_key);
    }
}

static PMTILES_ACTIVE_KEY_REMOVAL: OnceLock<Mutex<()>> = OnceLock::new();
static PMTILES_ACTIVE_TARGET_SET: OnceLock<Mutex<HashSet<PathBuf>>> = OnceLock::new();

fn active_pmtiles_target_set() -> &'static Mutex<HashSet<PathBuf>> {
    PMTILES_ACTIVE_TARGET_SET.get_or_init(|| Mutex::new(HashSet::new()))
}

pub(crate) fn is_active_pmtiles_scratch_file(dir: &Path, file_name: &str) -> bool {
    let base_pmtiles = if let Some(stem) = file_name.strip_suffix(".blobs.tmp") {
        stem
    } else if let Some(stem) = file_name.strip_suffix(".ckpt.jsonl") {
        stem
    } else {
        return false;
    };
    let canonical_dir = fs::canonicalize(dir).unwrap_or_else(|_| dir.to_path_buf());
    let candidate = canonical_dir.join(base_pmtiles);
    active_pmtiles_target_set()
        .lock()
        .ok()
        .is_some_and(|set| set.contains(&candidate))
}

fn static_remove_active_pmtiles_target(key: &Path) {
    let _ = PMTILES_ACTIVE_KEY_REMOVAL.get_or_init(|| Mutex::new(()));
    if let Ok(mut set) = active_pmtiles_target_set().lock() {
        set.remove(key);
    }
}

fn unique_tmp_suffix(tag: &str) -> String {
    static TMP_SEQ: AtomicU64 = AtomicU64::new(1);
    let seq = TMP_SEQ.fetch_add(1, Ordering::Relaxed);
    format!(".{tag}.{}.{seq}", std::process::id())
}

pub const PMTILES_HEADER_LEN: usize = 127;
pub const PMTILES_MAX_ROOT_DIR_BYTES: usize = 16_384 - PMTILES_HEADER_LEN;

const MAX_PMTILES_ROOT_DIR_BYTES: u64 = 1024 * 1024;
const MAX_PMTILES_METADATA_BYTES: u64 = 2 * 1024 * 1024;
const MAX_PMTILES_LEAF_DIR_BYTES: u64 = 4 * 1024 * 1024;
const MAX_PMTILES_TILE_BYTES: u64 = 8 * 1024 * 1024;
const MAX_PMTILES_UNCOMPRESSED_DIR_BYTES: usize = 2 * 1024 * 1024;
const MAX_PMTILES_DIR_ENTRIES: usize = 65_536;
const MAX_PMTILES_UNCOMPRESSED_META_BYTES: usize = 4 * 1024 * 1024;
const MAX_LOCAL_PMTILES_ARCHIVES: usize = 16;
const MAX_LOCAL_PMTILES_LEAF_CACHE: usize = 32;
const MAX_LOCAL_PMTILES_LEAF_CACHE_ENTRIES: usize = 262_144;
const MAX_PMTILES_CKPT_FILE_BYTES: u64 = 64 * 1024 * 1024;
const MAX_PMTILES_CKPT_LINE_BYTES: usize = 4096;
const MAX_PMTILES_CKPT_RECORDS: usize = 2_000_000;

pub const TILE_TYPE_UNKNOWN: u8 = 0;
pub const TILE_TYPE_MVT: u8 = 1;
pub const TILE_TYPE_PNG: u8 = 2;
pub const TILE_TYPE_JPEG: u8 = 3;
pub const TILE_TYPE_WEBP: u8 = 4;

const COMPRESSION_NONE: u8 = 1;
const COMPRESSION_GZIP: u8 = 2;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct PmTilesDirEntry {
    pub tile_id: u64,
    pub offset: u64,
    pub length: u32,
    pub run_length: u32,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PmTilesHeader {
    pub spec_version: u8,
    pub root_dir_offset: u64,
    pub root_dir_len: u64,
    pub metadata_offset: u64,
    pub metadata_len: u64,
    pub leaf_dirs_offset: u64,
    pub leaf_dirs_len: u64,
    pub tile_data_offset: u64,
    pub tile_data_len: u64,
    pub addressed_tiles_count: u64,
    pub tile_entries_count: u64,
    pub tile_contents_count: u64,
    pub clustered: bool,
    pub internal_compression: u8,
    pub tile_compression: u8,
    pub tile_type: u8,
    pub min_zoom: u8,
    pub max_zoom: u8,
    pub min_lon_e7: i32,
    pub min_lat_e7: i32,
    pub max_lon_e7: i32,
    pub max_lat_e7: i32,
    pub center_zoom: u8,
    pub center_lon_e7: i32,
    pub center_lat_e7: i32,
}

pub struct PmTilesWriteMetadata<'a> {
    pub name: &'a str,
    pub description: &'a str,
    pub bounds_wgs84: [f64; 4],
    pub center_zoom: u8,
    pub fallback_ext: &'a str,
}

#[derive(Clone, Debug)]
pub struct PmTilesWriteSummary {
    pub output_path: String,
    pub bytes: u64,
    pub addressed_tiles_count: u64,
    pub tile_entries_count: u64,
    pub tile_contents_count: u64,
    pub tile_type: u8,
    pub min_zoom: u8,
    pub max_zoom: u8,
    pub root_dir_len: u64,
    pub leaf_dirs_len: u64,
}

fn rotate_hilbert(n: u64, x: &mut u64, y: &mut u64, rx: u64, ry: u64) {
    if ry == 0 {
        if rx == 1 {
            *x = n - 1 - *x;
            *y = n - 1 - *y;
        }
        std::mem::swap(x, y);
    }
}

pub fn zxy_to_tile_id(z: u8, x: u32, y: u32) -> Result<u64, String> {
    if z > 26 {
        return Err(format!("PMTILES_ZOOM_OUT_OF_RANGE: z={z} > 26"));
    }
    let limit = 1u32 << z;
    if x >= limit || y >= limit {
        return Err(format!(
            "PMTILES_TILE_COORD_OUT_OF_RANGE: z={z}, x={x}, y={y} >= {limit}"
        ));
    }
    if z == 0 {
        return Ok(0);
    }
    let base_id = ((1u64 << (2 * u32::from(z))) - 1) / 3;
    let n = 1u64 << z;
    let mut rx_x = u64::from(x);
    let mut rx_y = u64::from(y);
    let mut d = 0u64;
    let mut s = n >> 1;
    while s > 0 {
        let rx = u64::from((rx_x & s) > 0);
        let ry = u64::from((rx_y & s) > 0);
        d += s * s * ((3 * rx) ^ ry);
        rotate_hilbert(n, &mut rx_x, &mut rx_y, rx, ry);
        s >>= 1;
    }
    Ok(base_id + d)
}

pub fn tile_id_to_zxy(tile_id: u64) -> Result<(u8, u32, u32), String> {
    if tile_id == 0 {
        return Ok((0, 0, 0));
    }
    let mut z: u8 = 0;
    let mut acc: u64 = 0;
    loop {
        if z > 26 {
            return Err(format!("PMTILES_TILE_ID_OUT_OF_RANGE: {tile_id}"));
        }
        let num_tiles = 1u64 << (2 * u32::from(z));
        if acc + num_tiles > tile_id {
            let pos = tile_id - acc;
            let n = 1u64 << z;
            let mut t = pos;
            let mut x = 0u64;
            let mut y = 0u64;
            let mut s = 1u64;
            while s < n {
                let rx = 1 & (t / 2);
                let ry = 1 & (t ^ rx);
                rotate_hilbert(s, &mut x, &mut y, rx, ry);
                x += s * rx;
                y += s * ry;
                t /= 4;
                s <<= 1;
            }
            return Ok((z, x as u32, y as u32));
        }
        acc += num_tiles;
        z += 1;
    }
}

fn write_varint(buf: &mut Vec<u8>, mut val: u64) {
    loop {
        let byte = (val & 0x7f) as u8;
        val >>= 7;
        if val == 0 {
            buf.push(byte);
            break;
        }
        buf.push(byte | 0x80);
    }
}

fn read_varint(bytes: &[u8], cursor: &mut usize) -> Result<u64, String> {
    let mut result = 0u64;
    let mut shift = 0u32;
    loop {
        if *cursor >= bytes.len() {
            return Err("PMTILES_VARINT_EOF".to_owned());
        }
        let byte = bytes[*cursor];
        *cursor += 1;
        if shift >= 64 || (shift == 63 && byte > 1) {
            return Err("PMTILES_VARINT_OVERFLOW".to_owned());
        }
        result |= u64::from(byte & 0x7f) << shift;
        if (byte & 0x80) == 0 {
            return Ok(result);
        }
        shift += 7;
    }
}

fn gzip_compress(raw: &[u8]) -> Result<Vec<u8>, String> {
    let mut encoder = GzEncoder::new(Vec::new(), Compression::default());
    encoder
        .write_all(raw)
        .map_err(|e| format!("PMTILES_GZIP_WRITE_FAILED: {e}"))?;
    encoder
        .finish()
        .map_err(|e| format!("PMTILES_GZIP_FINISH_FAILED: {e}"))
}

fn gzip_decompress_capped(compressed: &[u8], max_out: usize) -> Result<Vec<u8>, String> {
    let decoder = GzDecoder::new(compressed);
    let mut out = Vec::new();
    decoder
        .take((max_out as u64).saturating_add(1))
        .read_to_end(&mut out)
        .map_err(|e| format!("PMTILES_GUNZIP_FAILED: {e}"))?;
    if out.len() > max_out {
        return Err(format!(
            "PMTILES_DECOMPRESS_LIMIT_EXCEEDED: 解压数据超过安全上限 {max_out} 字节"
        ));
    }
    Ok(out)
}

pub fn serialize_directory_checked(
    entries: &[PmTilesDirEntry],
) -> Result<(Vec<u8>, usize), String> {
    if entries.len() > MAX_PMTILES_DIR_ENTRIES {
        return Err(format!(
            "PMTILES_DIR_ENTRY_COUNT_EXCEEDED: count={} > max={MAX_PMTILES_DIR_ENTRIES}",
            entries.len()
        ));
    }
    let mut raw = Vec::with_capacity(entries.len().min(4096) * 12 + 8);
    write_varint(&mut raw, entries.len() as u64);

    let mut last_id = 0u64;
    for entry in entries {
        let delta = entry
            .tile_id
            .checked_sub(last_id)
            .ok_or_else(|| "PMTILES_DIR_UNSORTED_TILE_ID".to_owned())?;
        write_varint(&mut raw, delta);
        last_id = entry.tile_id;
    }
    for entry in entries {
        write_varint(&mut raw, u64::from(entry.run_length));
    }
    for entry in entries {
        write_varint(&mut raw, u64::from(entry.length));
    }
    for (idx, entry) in entries.iter().enumerate() {
        if idx > 0
            && entry.run_length > 0
            && entries[idx - 1].run_length > 0
            && entry.offset == entries[idx - 1].offset + u64::from(entries[idx - 1].length)
        {
            write_varint(&mut raw, 0);
        } else {
            write_varint(&mut raw, entry.offset + 1);
        }
    }
    if raw.len() > MAX_PMTILES_UNCOMPRESSED_DIR_BYTES {
        return Err(format!(
            "PMTILES_DIR_TOO_LARGE: uncompressed={} > max={MAX_PMTILES_UNCOMPRESSED_DIR_BYTES}",
            raw.len()
        ));
    }
    let compressed = gzip_compress(&raw)?;
    Ok((compressed, raw.len()))
}

pub fn serialize_directory(entries: &[PmTilesDirEntry]) -> Result<Vec<u8>, String> {
    serialize_directory_checked(entries).map(|(b, _)| b)
}

fn build_pmtiles_metadata_bytes(
    meta: &PmTilesWriteMetadata<'_>,
    tile_type: u8,
    min_zoom: u8,
    max_zoom: u8,
) -> Result<Vec<u8>, String> {
    let bounds = meta.bounds_wgs84;
    let center_lon = (bounds[0] + bounds[2]) * 0.5;
    let center_lat = (bounds[1] + bounds[3]) * 0.5;
    let center_zoom = meta.center_zoom.clamp(min_zoom, max_zoom);
    let metadata_json = json!({
        "name": meta.name,
        "description": meta.description,
        "version": "1.3",
        "type": "baselayer",
        "format": tile_format_str(tile_type),
        "minzoom": min_zoom,
        "maxzoom": max_zoom,
        "bounds": [bounds[0], bounds[1], bounds[2], bounds[3]],
        "center": [center_lon, center_lat, center_zoom],
    });
    let raw = metadata_json.to_string();
    if raw.len() > MAX_PMTILES_UNCOMPRESSED_META_BYTES {
        return Err(format!(
            "PMTILES_METADATA_TOO_LARGE: uncompressed={} > max={MAX_PMTILES_UNCOMPRESSED_META_BYTES}",
            raw.len()
        ));
    }
    let compressed = gzip_compress(raw.as_bytes())?;
    if (compressed.len() as u64) > MAX_PMTILES_METADATA_BYTES {
        return Err(format!(
            "PMTILES_METADATA_TOO_LARGE: compressed={} > max={MAX_PMTILES_METADATA_BYTES}",
            compressed.len()
        ));
    }
    Ok(compressed)
}

fn build_pmtiles_root_and_leaf_dirs(
    raw_entries: &[PmTilesDirEntry],
    max_root_bytes: usize,
) -> Result<(Vec<u8>, Vec<u8>), String> {
    if raw_entries.len() <= MAX_PMTILES_DIR_ENTRIES {
        if let Ok((root_bytes, _)) = serialize_directory_checked(raw_entries) {
            if root_bytes.len() <= max_root_bytes
                && (root_bytes.len() as u64) <= MAX_PMTILES_ROOT_DIR_BYTES
            {
                return Ok((root_bytes, Vec::new()));
            }
        }
    }
    if raw_entries.len() <= 1 {
        return Err("PMTILES_DIR_LIMIT_EXCEEDED: 单条目录即超出 root_dir 上限".to_owned());
    }
    let min_leaf_size = raw_entries.len().div_ceil(MAX_PMTILES_DIR_ENTRIES).max(1);
    if min_leaf_size > MAX_PMTILES_DIR_ENTRIES {
        return Err(format!(
            "PMTILES_DIR_LIMIT_EXCEEDED: entries={} 超出二级目录最大容量",
            raw_entries.len()
        ));
    }
    let mut leaf_size = (raw_entries.len() / 16)
        .clamp(8, MAX_PMTILES_DIR_ENTRIES.min(4096))
        .max(min_leaf_size);
    loop {
        let mut leaf_dirs_bytes = Vec::new();
        let mut root_entries = Vec::new();
        let mut leaf_too_big = false;
        for chunk in raw_entries.chunks(leaf_size) {
            let Ok((leaf_bytes, _)) = serialize_directory_checked(chunk) else {
                leaf_too_big = true;
                break;
            };
            if (leaf_bytes.len() as u64) > MAX_PMTILES_LEAF_DIR_BYTES {
                leaf_too_big = true;
                break;
            }
            let leaf_len = u32::try_from(leaf_bytes.len())
                .map_err(|_| "PMTILES_LEAF_DIR_TOO_LARGE".to_owned())?;
            let leaf_off = leaf_dirs_bytes.len() as u64;
            leaf_dirs_bytes.extend_from_slice(&leaf_bytes);
            root_entries.push(PmTilesDirEntry {
                tile_id: chunk[0].tile_id,
                offset: leaf_off,
                length: leaf_len,
                run_length: 0,
            });
        }
        if !leaf_too_big {
            if let Ok((root_bytes, _)) = serialize_directory_checked(&root_entries) {
                if root_bytes.len() <= max_root_bytes
                    && (root_bytes.len() as u64) <= MAX_PMTILES_ROOT_DIR_BYTES
                {
                    return Ok((root_bytes, leaf_dirs_bytes));
                }
            }
        }
        if leaf_size >= MAX_PMTILES_DIR_ENTRIES || leaf_size >= raw_entries.len() {
            break;
        }
        leaf_size = leaf_size
            .saturating_mul(2)
            .min(MAX_PMTILES_DIR_ENTRIES)
            .min(raw_entries.len());
    }
    Err("PMTILES_DIR_LIMIT_EXCEEDED: root/leaf 目录大小或条目数超出 PMTiles 读取上限".to_owned())
}

fn deserialize_directory_with_compression(
    buf: &[u8],
    internal_compression: u8,
) -> Result<Vec<PmTilesDirEntry>, String> {
    let owned;
    let raw: &[u8] = match internal_compression {
        COMPRESSION_GZIP => {
            owned = gzip_decompress_capped(buf, MAX_PMTILES_UNCOMPRESSED_DIR_BYTES)?;
            &owned
        }
        COMPRESSION_NONE => {
            if buf.len() > MAX_PMTILES_UNCOMPRESSED_DIR_BYTES {
                return Err("PMTILES_DIR_TOO_LARGE".to_owned());
            }
            buf
        }
        _ => return Err("PMTILES_UNSUPPORTED_INTERNAL_COMPRESSION".to_owned()),
    };
    let mut cursor = 0usize;
    let count_u64 = read_varint(raw, &mut cursor)?;
    if count_u64 > MAX_PMTILES_DIR_ENTRIES as u64 {
        return Err(format!(
            "PMTILES_DIR_ENTRY_COUNT_EXCEEDED: count={count_u64} > max={MAX_PMTILES_DIR_ENTRIES}"
        ));
    }
    // Each directory entry encodes at least 4 varint bytes (delta_id, run_length, length, offset)
    if count_u64 > (raw.len() / 4) as u64 {
        return Err(format!(
            "PMTILES_DIR_ENTRY_COUNT_INVALID: count={count_u64}, bytes={}",
            raw.len()
        ));
    }
    let count = count_u64 as usize;
    let mut entries = vec![
        PmTilesDirEntry {
            tile_id: 0,
            offset: 0,
            length: 0,
            run_length: 0,
        };
        count
    ];
    let mut last_id = 0u64;
    for entry in &mut entries {
        last_id = last_id
            .checked_add(read_varint(raw, &mut cursor)?)
            .ok_or_else(|| "PMTILES_DIR_TILE_ID_OVERFLOW".to_owned())?;
        entry.tile_id = last_id;
    }
    for entry in &mut entries {
        let rl = read_varint(raw, &mut cursor)?;
        entry.run_length =
            u32::try_from(rl).map_err(|_| "PMTILES_DIR_RUN_LENGTH_OVERFLOW".to_owned())?;
    }
    for entry in &mut entries {
        let len = read_varint(raw, &mut cursor)?;
        entry.length = u32::try_from(len).map_err(|_| "PMTILES_DIR_LENGTH_OVERFLOW".to_owned())?;
    }
    for idx in 0..count {
        let val = read_varint(raw, &mut cursor)?;
        if val == 0 && idx > 0 {
            entries[idx].offset = entries[idx - 1]
                .offset
                .checked_add(u64::from(entries[idx - 1].length))
                .ok_or_else(|| "PMTILES_DIR_OFFSET_OVERFLOW".to_owned())?;
        } else {
            entries[idx].offset = val.saturating_sub(1);
        }
    }
    Ok(entries)
}

pub fn deserialize_directory(compressed: &[u8]) -> Result<Vec<PmTilesDirEntry>, String> {
    deserialize_directory_with_compression(compressed, COMPRESSION_GZIP)
}

fn detect_tile_type(bytes: &[u8], fallback_ext: &str) -> u8 {
    if bytes.starts_with(b"\x89PNG\r\n\x1a\n") {
        return TILE_TYPE_PNG;
    }
    if bytes.starts_with(&[0xFF, 0xD8, 0xFF]) {
        return TILE_TYPE_JPEG;
    }
    if bytes.len() >= 12 && &bytes[0..4] == b"RIFF" && &bytes[8..12] == b"WEBP" {
        return TILE_TYPE_WEBP;
    }
    match fallback_ext.trim().to_ascii_lowercase().as_str() {
        "png" => TILE_TYPE_PNG,
        "webp" => TILE_TYPE_WEBP,
        "jpg" | "jpeg" => TILE_TYPE_JPEG,
        _ => TILE_TYPE_UNKNOWN,
    }
}

fn tile_format_str(tile_type: u8) -> &'static str {
    match tile_type {
        TILE_TYPE_PNG => "png",
        TILE_TYPE_JPEG => "jpg",
        TILE_TYPE_WEBP => "webp",
        _ => "bin",
    }
}

fn coord_to_e7(deg: f64) -> i32 {
    (deg * 10_000_000.0)
        .round()
        .clamp(i32::MIN as f64, i32::MAX as f64) as i32
}

pub fn write_pmtiles_v3<P: AsRef<Path>>(
    tile_files: &[(u32, u32, u32, P)],
    output_path: &Path,
    meta: &PmTilesWriteMetadata<'_>,
) -> Result<PmTilesWriteSummary, String> {
    write_pmtiles_v3_with_root_limit(tile_files, output_path, meta, PMTILES_MAX_ROOT_DIR_BYTES)
}

pub(crate) fn write_pmtiles_v3_with_root_limit<P: AsRef<Path>>(
    tile_files: &[(u32, u32, u32, P)],
    output_path: &Path,
    meta: &PmTilesWriteMetadata<'_>,
    max_root_bytes: usize,
) -> Result<PmTilesWriteSummary, String> {
    if tile_files.is_empty() {
        return Err("PMTILES_EMPTY_TILES: 没有可写入 PMTiles 的瓦片".to_owned());
    }
    crate::geodata_tools::preflight_safe_output_file(output_path, "PMTILES_OUTPUT")?;
    let mut indexed: Vec<(u64, u8, &Path)> = Vec::with_capacity(tile_files.len());
    for (z, x, y, p) in tile_files {
        let z_u8 = u8::try_from(*z).map_err(|_| format!("PMTILES_ZOOM_OUT_OF_RANGE: z={z}"))?;
        let tile_id = zxy_to_tile_id(z_u8, *x, *y)?;
        indexed.push((tile_id, z_u8, p.as_ref()));
    }
    if let Some(parent) = output_path.parent() {
        fs::create_dir_all(parent).map_err(|e| format!("PMTILES_CREATE_DIR_FAILED: {e}"))?;
    }
    let _target_lock = PmTilesTargetLockGuard::acquire(output_path)?;
    indexed.sort_unstable_by_key(|item| item.0);
    indexed.dedup_by_key(|item| item.0);

    let blob_tmp_path = append_path_suffix(output_path, &unique_tmp_suffix("blobs.tmp"));
    let mut blob_guard = TempFileGuard::from_path(blob_tmp_path.clone());
    let part_path = append_path_suffix(output_path, &unique_tmp_suffix("part"));
    let mut part_guard = TempFileGuard::from_path(part_path.clone());

    let mut tile_data_len: u64 = 0;
    let mut addressed_tiles_count: u64 = 0;
    let mut min_zoom = u8::MAX;
    let mut max_zoom = u8::MIN;
    let mut blob_map: HashMap<[u8; 32], (u64, u32)> = HashMap::new();
    let mut raw_entries: Vec<PmTilesDirEntry> = Vec::with_capacity(indexed.len());
    let mut detected_tile_type: Option<u8> = None;

    {
        let blob_file =
            create_exclusive_writable_file(&blob_tmp_path, "PMTILES_SCRATCH_CREATE_FAILED")?;
        let mut blob_writer = BufWriter::with_capacity(256 * 1024, blob_file);

        for (tile_id, z_u8, path) in &indexed {
            let tf = crate::geodata_tools::open_file_readonly_nofollow(
                path,
                "PMTILES_READ_TILE_FAILED",
            )?;
            let mut bytes = Vec::new();
            tf.take(MAX_PMTILES_TILE_BYTES + 1)
                .read_to_end(&mut bytes)
                .map_err(|e| format!("PMTILES_READ_TILE_FAILED ({}): {e}", path.display()))?;
            if bytes.len() as u64 > MAX_PMTILES_TILE_BYTES {
                return Err("PMTILES_TILE_TOO_LARGE".to_owned());
            }
            if bytes.is_empty() {
                continue;
            }
            if detected_tile_type.is_none() {
                detected_tile_type = Some(detect_tile_type(&bytes, meta.fallback_ext));
            }
            addressed_tiles_count += 1;
            min_zoom = min_zoom.min(*z_u8);
            max_zoom = max_zoom.max(*z_u8);

            let len_u32 =
                u32::try_from(bytes.len()).map_err(|_| "PMTILES_TILE_TOO_LARGE".to_owned())?;
            let hash: [u8; 32] = Sha256::digest(&bytes).into();
            let (offset, length) = if let Some(&existing) = blob_map.get(&hash) {
                existing
            } else {
                let off = tile_data_len;
                blob_writer
                    .write_all(&bytes)
                    .map_err(|e| format!("PMTILES_SCRATCH_WRITE_FAILED: {e}"))?;
                tile_data_len = tile_data_len
                    .checked_add(u64::from(len_u32))
                    .ok_or_else(|| "PMTILES_ARCHIVE_TOO_LARGE".to_owned())?;
                blob_map.insert(hash, (off, len_u32));
                (off, len_u32)
            };
            if let Some(prev) = raw_entries.last_mut() {
                if prev.tile_id + u64::from(prev.run_length) == *tile_id
                    && prev.offset == offset
                    && prev.length == length
                {
                    prev.run_length += 1;
                    continue;
                }
            }
            raw_entries.push(PmTilesDirEntry {
                tile_id: *tile_id,
                offset,
                length,
                run_length: 1,
            });
        }
        blob_writer
            .flush()
            .map_err(|e| format!("PMTILES_SCRATCH_FLUSH_FAILED: {e}"))?;
    }

    if raw_entries.is_empty() {
        return Err("PMTILES_NO_NONEMPTY_TILES: 所有瓦片均为空文件".to_owned());
    }

    let tile_type = detected_tile_type.unwrap_or_else(|| detect_tile_type(&[], meta.fallback_ext));
    let tile_entries_count = raw_entries.len() as u64;
    let tile_contents_count = blob_map.len() as u64;

    let bounds = meta.bounds_wgs84;
    let center_lon = (bounds[0] + bounds[2]) * 0.5;
    let center_lat = (bounds[1] + bounds[3]) * 0.5;
    let center_zoom = meta.center_zoom.clamp(min_zoom, max_zoom);
    let metadata_bytes = build_pmtiles_metadata_bytes(meta, tile_type, min_zoom, max_zoom)?;
    let (root_bytes, leaf_dirs_bytes) =
        build_pmtiles_root_and_leaf_dirs(&raw_entries, max_root_bytes)?;

    let root_dir_offset = PMTILES_HEADER_LEN as u64;
    let root_dir_len = root_bytes.len() as u64;
    let metadata_offset = root_dir_offset + root_dir_len;
    let metadata_len = metadata_bytes.len() as u64;
    let leaf_dirs_offset = metadata_offset + metadata_len;
    let leaf_dirs_len = leaf_dirs_bytes.len() as u64;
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
    header[96] = 1; // clustered = true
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

    let part_dev_ino = {
        let mut blob_reader = BufReader::with_capacity(
            256 * 1024,
            crate::geodata_tools::open_file_readonly_nofollow(
                &blob_tmp_path,
                "PMTILES_SCRATCH_OPEN_FAILED",
            )?
            .take(tile_data_len),
        );
        let out_file = create_exclusive_writable_file(&part_path, "PMTILES_CREATE_FAILED")?;
        let mut out = BufWriter::with_capacity(256 * 1024, out_file);
        out.write_all(&header)
            .and_then(|_| out.write_all(&root_bytes))
            .and_then(|_| out.write_all(&metadata_bytes))
            .and_then(|_| out.write_all(&leaf_dirs_bytes))
            .map_err(|e| format!("PMTILES_WRITE_FAILED: {e}"))?;
        let copied = io::copy(&mut blob_reader, &mut out)
            .map_err(|e| format!("PMTILES_WRITE_FAILED: {e}"))?;
        if copied != tile_data_len {
            return Err(format!(
                "PMTILES_SCRATCH_TRUNCATED: expected {tile_data_len} bytes, copied {copied}"
            ));
        }
        out.flush()
            .map_err(|e| format!("PMTILES_WRITE_FAILED: {e}"))?;
        let inner = out
            .into_inner()
            .map_err(|e| format!("PMTILES_FLUSH_FAILED: {e}"))?;
        inner
            .sync_all()
            .map_err(|e| format!("PMTILES_SYNC_FAILED: {e}"))?;
        let dev_ino = crate::geodata_tools::file_dev_ino(&inner);
        (inner, dev_ino)
    };
    blob_guard.remove_now();
    invalidate_local_pmtiles_cache(output_path);
    let (_part_handle, expected_dev_ino) = part_dev_ino;
    #[cfg(not(unix))]
    drop(_part_handle);
    crate::geodata_tools::atomic_replace_verified_file(
        &part_path,
        output_path,
        expected_dev_ino,
        "PMTILES_RENAME",
    )?;
    #[cfg(unix)]
    drop(_part_handle);
    part_guard.disarm();

    let final_bytes = fs::metadata(output_path).map(|m| m.len()).unwrap_or(0);
    Ok(PmTilesWriteSummary {
        output_path: output_path.to_string_lossy().to_string(),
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

pub fn parse_pmtiles_header(buf: &[u8]) -> Result<PmTilesHeader, String> {
    if buf.len() < PMTILES_HEADER_LEN || &buf[0..7] != b"PMTiles" || buf[7] != 3 {
        return Err("PMTILES_INVALID_HEADER".to_owned());
    }
    let read_u64 = |off: usize| -> u64 {
        u64::from_le_bytes(buf[off..off + 8].try_into().expect("8-byte slice"))
    };
    let read_i32 = |off: usize| -> i32 {
        i32::from_le_bytes(buf[off..off + 4].try_into().expect("4-byte slice"))
    };
    Ok(PmTilesHeader {
        spec_version: buf[7],
        root_dir_offset: read_u64(8),
        root_dir_len: read_u64(16),
        metadata_offset: read_u64(24),
        metadata_len: read_u64(32),
        leaf_dirs_offset: read_u64(40),
        leaf_dirs_len: read_u64(48),
        tile_data_offset: read_u64(56),
        tile_data_len: read_u64(64),
        addressed_tiles_count: read_u64(72),
        tile_entries_count: read_u64(80),
        tile_contents_count: read_u64(88),
        clustered: buf[96] == 1,
        internal_compression: buf[97],
        tile_compression: buf[98],
        tile_type: buf[99],
        min_zoom: buf[100],
        max_zoom: buf[101],
        min_lon_e7: read_i32(102),
        min_lat_e7: read_i32(106),
        max_lon_e7: read_i32(110),
        max_lat_e7: read_i32(114),
        center_zoom: buf[118],
        center_lon_e7: read_i32(119),
        center_lat_e7: read_i32(123),
    })
}

fn validate_header_bounds(hdr: &PmTilesHeader, file_len: u64) -> Result<(), String> {
    if file_len < PMTILES_HEADER_LEN as u64 {
        return Err("PMTILES_TRUNCATED_FILE".to_owned());
    }
    let check_span =
        |off: u64, len: u64, max_len: Option<u64>, label: &str| -> Result<(), String> {
            if let Some(cap) = max_len {
                if len > cap {
                    return Err(format!("PMTILES_{label}_TOO_LARGE: {len} > {cap}"));
                }
            }
            if len > 0 && off < PMTILES_HEADER_LEN as u64 {
                return Err(format!(
                    "PMTILES_{label}_OUT_OF_BOUNDS: {off} < {PMTILES_HEADER_LEN}"
                ));
            }
            let end = off
                .checked_add(len)
                .ok_or_else(|| format!("PMTILES_{label}_OFFSET_OVERFLOW"))?;
            if end > file_len {
                return Err(format!("PMTILES_{label}_OUT_OF_BOUNDS: {end} > {file_len}"));
            }
            Ok(())
        };
    check_span(
        hdr.root_dir_offset,
        hdr.root_dir_len,
        Some(MAX_PMTILES_ROOT_DIR_BYTES),
        "ROOT_DIR",
    )?;
    check_span(
        hdr.metadata_offset,
        hdr.metadata_len,
        Some(MAX_PMTILES_METADATA_BYTES),
        "METADATA",
    )?;
    check_span(hdr.leaf_dirs_offset, hdr.leaf_dirs_len, None, "LEAF_DIRS")?;
    check_span(hdr.tile_data_offset, hdr.tile_data_len, None, "TILE_DATA")?;
    if !matches!(
        hdr.internal_compression,
        COMPRESSION_NONE | COMPRESSION_GZIP
    ) {
        return Err("PMTILES_UNSUPPORTED_INTERNAL_COMPRESSION".to_owned());
    }
    if !matches!(hdr.tile_compression, COMPRESSION_NONE | COMPRESSION_GZIP) {
        return Err("PMTILES_UNSUPPORTED_TILE_COMPRESSION".to_owned());
    }
    Ok(())
}

fn read_pmtiles_header_from_file(file: &mut fs::File) -> Result<(PmTilesHeader, u64), String> {
    let file_len = file
        .metadata()
        .map_err(|e| format!("PMTILES_STAT_FAILED: {e}"))?
        .len();
    file.seek(SeekFrom::Start(0))
        .map_err(|e| format!("PMTILES_SEEK_HEADER_FAILED: {e}"))?;
    let mut buf = [0u8; PMTILES_HEADER_LEN];
    file.read_exact(&mut buf)
        .map_err(|e| format!("PMTILES_READ_HEADER_FAILED: {e}"))?;
    let hdr = parse_pmtiles_header(&buf)?;
    validate_header_bounds(&hdr, file_len)?;
    Ok((hdr, file_len))
}

pub fn read_pmtiles_header(path: &Path) -> Result<PmTilesHeader, String> {
    let mut file = crate::geodata_tools::open_file_readonly_nofollow(path, "PMTILES_OPEN_FAILED")?;
    let (hdr, _) = read_pmtiles_header_from_file(&mut file)?;
    Ok(hdr)
}

fn read_pmtiles_metadata_from_file(
    file: &mut fs::File,
    hdr: &PmTilesHeader,
) -> Result<Value, String> {
    if hdr.metadata_len == 0 {
        return Ok(json!({}));
    }
    file.seek(SeekFrom::Start(hdr.metadata_offset))
        .map_err(|e| format!("PMTILES_SEEK_META_FAILED: {e}"))?;
    let mut raw = vec![0u8; hdr.metadata_len as usize];
    file.read_exact(&mut raw)
        .map_err(|e| format!("PMTILES_READ_META_FAILED: {e}"))?;
    let json_bytes = if hdr.internal_compression == COMPRESSION_GZIP {
        gzip_decompress_capped(&raw, MAX_PMTILES_UNCOMPRESSED_META_BYTES)?
    } else {
        if raw.len() > MAX_PMTILES_UNCOMPRESSED_META_BYTES {
            return Err("PMTILES_METADATA_TOO_LARGE".to_owned());
        }
        raw
    };
    if json_bytes.is_empty() {
        return Ok(json!({}));
    }
    serde_json::from_slice(&json_bytes).map_err(|e| format!("PMTILES_PARSE_META_FAILED: {e}"))
}

pub fn read_pmtiles_metadata(path: &Path) -> Result<Value, String> {
    let mut file = crate::geodata_tools::open_file_readonly_nofollow(path, "PMTILES_OPEN_FAILED")?;
    let (hdr, _) = read_pmtiles_header_from_file(&mut file)?;
    read_pmtiles_metadata_from_file(&mut file, &hdr)
}

fn find_entry(entries: &[PmTilesDirEntry], target_id: u64) -> Option<PmTilesDirEntry> {
    let idx = entries.partition_point(|e| e.tile_id <= target_id);
    if idx == 0 {
        return None;
    }
    Some(entries[idx - 1])
}

fn read_tile_payload_from_file(
    file: &mut fs::File,
    file_len: u64,
    hdr: &PmTilesHeader,
    entry: PmTilesDirEntry,
) -> Result<Vec<u8>, String> {
    let tile_len = u64::from(entry.length);
    if tile_len > MAX_PMTILES_TILE_BYTES {
        return Err(format!(
            "PMTILES_TILE_TOO_LARGE: {tile_len} > {MAX_PMTILES_TILE_BYTES}"
        ));
    }
    let tile_section_end = entry
        .offset
        .checked_add(tile_len)
        .ok_or_else(|| "PMTILES_TILE_OFFSET_OVERFLOW".to_owned())?;
    if tile_section_end > hdr.tile_data_len {
        return Err(format!(
            "PMTILES_TILE_OUT_OF_SECTION: {tile_section_end} > {}",
            hdr.tile_data_len
        ));
    }
    let tile_off = hdr
        .tile_data_offset
        .checked_add(entry.offset)
        .ok_or_else(|| "PMTILES_TILE_OFFSET_OVERFLOW".to_owned())?;
    let tile_end = tile_off
        .checked_add(tile_len)
        .ok_or_else(|| "PMTILES_TILE_END_OVERFLOW".to_owned())?;
    if tile_end > file_len {
        return Err(format!(
            "PMTILES_TILE_OUT_OF_BOUNDS: {tile_end} > {file_len}"
        ));
    }
    file.seek(SeekFrom::Start(tile_off))
        .map_err(|e| format!("PMTILES_SEEK_TILE_FAILED: {e}"))?;
    let mut tile_buf = vec![0u8; entry.length as usize];
    file.read_exact(&mut tile_buf)
        .map_err(|e| format!("PMTILES_READ_TILE_FAILED: {e}"))?;
    if hdr.tile_compression == COMPRESSION_GZIP {
        gzip_decompress_capped(&tile_buf, MAX_PMTILES_TILE_BYTES as usize)
    } else {
        Ok(tile_buf)
    }
}

pub fn read_pmtiles_tile(path: &Path, z: u8, x: u32, y: u32) -> Result<Option<Vec<u8>>, String> {
    let mut file = crate::geodata_tools::open_file_readonly_nofollow(path, "PMTILES_OPEN_FAILED")?;
    let (hdr, file_len) = read_pmtiles_header_from_file(&mut file)?;
    let target_id = zxy_to_tile_id(z, x, y)?;

    let mut dir_offset = hdr.root_dir_offset;
    let mut dir_len = hdr.root_dir_len;
    for depth in 0..4 {
        let max_dir = if depth == 0 {
            MAX_PMTILES_ROOT_DIR_BYTES
        } else {
            MAX_PMTILES_LEAF_DIR_BYTES
        };
        if dir_len > max_dir {
            return Err(format!("PMTILES_DIR_TOO_LARGE: {dir_len} > {max_dir}"));
        }
        let dir_end = dir_offset
            .checked_add(dir_len)
            .ok_or_else(|| "PMTILES_DIR_OFFSET_OVERFLOW".to_owned())?;
        if dir_end > file_len {
            return Err(format!("PMTILES_DIR_OUT_OF_BOUNDS: {dir_end} > {file_len}"));
        }
        file.seek(SeekFrom::Start(dir_offset))
            .map_err(|e| format!("PMTILES_SEEK_DIR_FAILED: {e}"))?;
        let mut dir_buf = vec![0u8; dir_len as usize];
        file.read_exact(&mut dir_buf)
            .map_err(|e| format!("PMTILES_READ_DIR_FAILED: {e}"))?;
        let entries = deserialize_directory_with_compression(&dir_buf, hdr.internal_compression)?;
        let Some(entry) = find_entry(&entries, target_id) else {
            return Ok(None);
        };
        if entry.run_length == 0 {
            let leaf_section_end = entry
                .offset
                .checked_add(u64::from(entry.length))
                .ok_or_else(|| "PMTILES_LEAF_OFFSET_OVERFLOW".to_owned())?;
            if leaf_section_end > hdr.leaf_dirs_len {
                return Err(format!(
                    "PMTILES_LEAF_OUT_OF_SECTION: {leaf_section_end} > {}",
                    hdr.leaf_dirs_len
                ));
            }
            dir_offset = hdr
                .leaf_dirs_offset
                .checked_add(entry.offset)
                .ok_or_else(|| "PMTILES_LEAF_OFFSET_OVERFLOW".to_owned())?;
            dir_len = u64::from(entry.length);
            continue;
        }
        let run_end = entry
            .tile_id
            .checked_add(u64::from(entry.run_length))
            .ok_or_else(|| "PMTILES_RUN_LENGTH_OVERFLOW".to_owned())?;
        if target_id >= run_end {
            return Ok(None);
        }
        let tile_buf = read_tile_payload_from_file(&mut file, file_len, &hdr, entry)?;
        return Ok(Some(tile_buf));
    }
    Err("PMTILES_DIRECTORY_DEPTH_EXCEEDED".to_owned())
}

fn hex_encode_32(bytes: &[u8; 32]) -> String {
    let mut s = String::with_capacity(64);
    for b in bytes {
        use std::fmt::Write as _;
        let _ = write!(&mut s, "{b:02x}");
    }
    s
}

fn hex_decode_32(hex: &str) -> Option<[u8; 32]> {
    if hex.len() != 64 {
        return None;
    }
    let mut out = [0u8; 32];
    let bytes = hex.as_bytes();
    for (i, slot) in out.iter_mut().enumerate() {
        let hi = (bytes[2 * i] as char).to_digit(16)? as u8;
        let lo = (bytes[2 * i + 1] as char).to_digit(16)? as u8;
        *slot = (hi << 4) | lo;
    }
    Some(out)
}

pub struct PmTilesStreamingSession {
    output_path: PathBuf,
    #[cfg(not(unix))]
    blobs_path: PathBuf,
    #[cfg(not(unix))]
    ckpt_path: PathBuf,
    #[cfg(unix)]
    parent_dir_fd: Arc<std::os::unix::io::OwnedFd>,
    #[cfg(unix)]
    blobs_file_name: OsString,
    #[cfg(unix)]
    ckpt_file_name: OsString,
    blob_writer: Option<BufWriter<fs::File>>,
    ckpt_writer: Option<BufWriter<fs::File>>,
    tile_data_len: u64,
    ckpt_bytes: u64,
    max_archive_bytes: u64,
    completed_tiles: HashSet<(u8, u32, u32)>,
    blob_map: HashMap<[u8; 32], (u64, u32)>,
    tile_records: Vec<(u64, u8, u64, u32)>,
    detected_tile_type: Option<u8>,
    min_zoom: u8,
    max_zoom: u8,
    resumed_count: usize,
    resumed_bytes: u64,
    pending_ckpt_flushes: usize,
    _target_lock: PmTilesTargetLockGuard,
}

pub const PMTILES_DEFAULT_MAX_ARCHIVE_BYTES: u64 = 2 * 1024 * 1024 * 1024;

fn read_bounded_ckpt_line<R: std::io::BufRead>(
    reader: &mut R,
    max_bytes: usize,
) -> Result<Option<String>, String> {
    let mut raw = Vec::new();
    let n = reader
        .take((max_bytes as u64).saturating_add(1))
        .read_until(b'\n', &mut raw)
        .map_err(|e| format!("PMTILES_CKPT_READ_FAILED: {e}"))?;
    if n == 0 {
        return Ok(None);
    }
    if raw.len() > max_bytes {
        return Err(format!(
            "PMTILES_CKPT_OVERSIZED: 检查点单行长度超过上限 ({max_bytes} bytes)"
        ));
    }
    let line = String::from_utf8(raw)
        .map_err(|_| "PMTILES_CKPT_INVALID_UTF8: 检查点包含非法 UTF-8".to_owned())?;
    Ok(Some(line))
}

impl PmTilesStreamingSession {
    pub fn open_or_resume(
        output_path: &Path,
        fingerprint: &str,
        resume: bool,
    ) -> Result<Self, String> {
        Self::open_or_resume_with_quota(
            output_path,
            fingerprint,
            resume,
            PMTILES_DEFAULT_MAX_ARCHIVE_BYTES,
        )
    }

    pub fn open_or_resume_with_quota(
        output_path: &Path,
        fingerprint: &str,
        resume: bool,
        max_archive_bytes: u64,
    ) -> Result<Self, String> {
        let hdr_line = format!("{}\n", json!({ "v": 1, "fingerprint": fingerprint }));
        let hdr_len = hdr_line.len() as u64;
        if hdr_len > max_archive_bytes {
            return Err(format!(
                "PMTILES_QUOTA_EXCEEDED: 检查点超出配额 ({hdr_len} > {max_archive_bytes})"
            ));
        }
        crate::geodata_tools::preflight_safe_output_file(output_path, "PMTILES_OUTPUT")?;
        let parent_dir = output_path
            .parent()
            .filter(|p| !p.as_os_str().is_empty())
            .unwrap_or_else(|| Path::new("."));
        #[cfg(unix)]
        let parent_dir_fd = Arc::new(crate::geodata_tools::open_dir_anchored_nofollow_pub(
            parent_dir,
            true,
            "PMTILES_SCRATCH",
        )?);
        #[cfg(not(unix))]
        if !parent_dir.as_os_str().is_empty() {
            fs::create_dir_all(parent_dir)
                .map_err(|e| format!("PMTILES_CREATE_DIR_FAILED: {e}"))?;
        }
        let target_lock = PmTilesTargetLockGuard::acquire(output_path)?;
        let blobs_path = append_path_suffix(output_path, ".blobs.tmp");
        let ckpt_path = append_path_suffix(output_path, ".ckpt.jsonl");
        #[cfg(unix)]
        let blobs_file_name = blobs_path
            .file_name()
            .ok_or_else(|| "PMTILES_SCRATCH: INVALID_BLOBS_FILENAME".to_owned())?
            .to_os_string();
        #[cfg(unix)]
        let ckpt_file_name = ckpt_path
            .file_name()
            .ok_or_else(|| "PMTILES_CKPT: INVALID_CKPT_FILENAME".to_owned())?
            .to_os_string();
        crate::geodata_tools::preflight_safe_output_file(&blobs_path, "PMTILES_SCRATCH")?;
        crate::geodata_tools::preflight_safe_output_file(&ckpt_path, "PMTILES_CKPT")?;

        let mut completed_tiles: HashSet<(u8, u32, u32)> = HashSet::new();
        let mut blob_map: HashMap<[u8; 32], (u64, u32)> = HashMap::new();
        let mut tile_records: Vec<(u64, u8, u64, u32)> = Vec::new();
        let mut valid_blobs_end: u64 = 0;
        let mut min_zoom = u8::MAX;
        let mut max_zoom = u8::MIN;
        let mut resumed_bytes: u64 = 0;
        let mut detected_tile_type: Option<u8> = None;
        let mut recovered = false;

        let mut recovered_handles: Option<(fs::File, Option<(u64, u64)>)> = None;

        if resume
            && fs::symlink_metadata(&blobs_path).is_ok()
            && fs::symlink_metadata(&ckpt_path).is_ok()
        {
            let mut blobs_f =
                open_existing_regular_nofollow(&blobs_path, true, false, "PMTILES_RESUME")?;
            let ckpt_f = open_existing_regular_nofollow(&ckpt_path, false, false, "PMTILES_CKPT")?;
            let blobs_meta = blobs_f
                .metadata()
                .map_err(|e| format!("PMTILES_RESUME_META_FAILED: {e}"))?;
            let ckpt_meta = ckpt_f
                .metadata()
                .map_err(|e| format!("PMTILES_CKPT_META_FAILED: {e}"))?;
            if ckpt_meta.len() > MAX_PMTILES_CKPT_FILE_BYTES {
                return Err(format!(
                    "PMTILES_CKPT_OVERSIZED: 检查点文件过大 ({} > {MAX_PMTILES_CKPT_FILE_BYTES})",
                    ckpt_meta.len()
                ));
            }
            let blobs_file_len = blobs_meta.len();
            let mut reader = BufReader::new(ckpt_f);
            let mut verify_buf = Vec::new();
            if let Some(header_line) =
                read_bounded_ckpt_line(&mut reader, MAX_PMTILES_CKPT_LINE_BYTES)?
            {
                if let Ok(hdr_val) = serde_json::from_str::<Value>(header_line.trim()) {
                    let version_ok = hdr_val.get("v").and_then(Value::as_u64) == Some(1);
                    let fp_ok =
                        hdr_val.get("fingerprint").and_then(Value::as_str) == Some(fingerprint);
                    if version_ok && fp_ok {
                        let mut valid_lines: Vec<String> = Vec::new();
                        let mut valid_ckpt_bytes: u64 = hdr_len;
                        loop {
                            if valid_lines.len() >= MAX_PMTILES_CKPT_RECORDS {
                                return Err(format!(
                                    "PMTILES_CKPT_OVERSIZED: 检查点记录数超过上限 ({MAX_PMTILES_CKPT_RECORDS})"
                                ));
                            }
                            let Some(line) =
                                read_bounded_ckpt_line(&mut reader, MAX_PMTILES_CKPT_LINE_BYTES)?
                            else {
                                break;
                            };
                            let trimmed = line.trim();
                            if trimmed.is_empty() {
                                continue;
                            }
                            let Ok(rec) = serde_json::from_str::<Value>(trimmed) else {
                                break;
                            };
                            let (Some(z), Some(x), Some(y), Some(off), Some(len), Some(sha_str)) = (
                                rec.get("z")
                                    .and_then(Value::as_u64)
                                    .and_then(|v| u8::try_from(v).ok()),
                                rec.get("x")
                                    .and_then(Value::as_u64)
                                    .and_then(|v| u32::try_from(v).ok()),
                                rec.get("y")
                                    .and_then(Value::as_u64)
                                    .and_then(|v| u32::try_from(v).ok()),
                                rec.get("off").and_then(Value::as_u64),
                                rec.get("len")
                                    .and_then(Value::as_u64)
                                    .and_then(|v| u32::try_from(v).ok()),
                                rec.get("sha").and_then(Value::as_str),
                            ) else {
                                break;
                            };
                            let Some(end) = off.checked_add(u64::from(len)) else {
                                break;
                            };
                            if len == 0
                                || u64::from(len) > MAX_PMTILES_TILE_BYTES
                                || end > blobs_file_len
                            {
                                break;
                            }
                            let Some(hash) = hex_decode_32(sha_str) else {
                                break;
                            };
                            let Ok(tile_id) = zxy_to_tile_id(z, x, y) else {
                                break;
                            };
                            verify_buf.resize(len as usize, 0);
                            if blobs_f.seek(SeekFrom::Start(off)).is_err()
                                || blobs_f.read_exact(&mut verify_buf).is_err()
                            {
                                break;
                            }
                            let actual_hash: [u8; 32] = Sha256::digest(&verify_buf).into();
                            if actual_hash != hash {
                                break;
                            }
                            if completed_tiles.insert((z, x, y)) {
                                blob_map.entry(hash).or_insert((off, len));
                                tile_records.push((tile_id, z, off, len));
                                valid_blobs_end = valid_blobs_end.max(end);
                                min_zoom = min_zoom.min(z);
                                max_zoom = max_zoom.max(z);
                                resumed_bytes = resumed_bytes.saturating_add(u64::from(len));
                                valid_ckpt_bytes = valid_ckpt_bytes
                                    .saturating_add(trimmed.len() as u64)
                                    .saturating_add(1);
                                valid_lines.push(trimmed.to_owned());
                            }
                        }
                        if !tile_records.is_empty() {
                            let projected_peak = valid_blobs_end
                                .saturating_mul(2)
                                .saturating_add(valid_ckpt_bytes);
                            if projected_peak > max_archive_bytes {
                                return Err(format!(
                                    "PMTILES_QUOTA_EXCEEDED: 恢复的暂存与目标写入峰值 ({projected_peak} bytes) 超出上限 ({max_archive_bytes} bytes)"
                                ));
                            }
                            blobs_f
                                .set_len(valid_blobs_end)
                                .map_err(|e| format!("PMTILES_SCRATCH_TRUNC_FAILED: {e}"))?;
                            let first_off = tile_records[0].2;
                            let first_len = (tile_records[0].3 as usize).min(16);
                            if blobs_f.seek(SeekFrom::Start(first_off)).is_ok() {
                                let mut magic = vec![0u8; first_len];
                                if blobs_f.read_exact(&mut magic).is_ok() {
                                    detected_tile_type = Some(detect_tile_type(&magic, ""));
                                }
                            }
                            blobs_f
                                .seek(SeekFrom::Start(valid_blobs_end))
                                .map_err(|e| format!("PMTILES_SCRATCH_SEEK_FAILED: {e}"))?;
                            drop(reader);
                            // Atomically rewrite clean checkpoint without any half-written crash tail
                            let tmp_ckpt_path =
                                append_path_suffix(&ckpt_path, &unique_tmp_suffix("tmp"));
                            let rewrite_res =
                                create_exclusive_writable_file(&tmp_ckpt_path, "PMTILES_CKPT")
                                    .and_then(|cf| {
                                        let mut cw = BufWriter::with_capacity(64 * 1024, cf);
                                        let hdr_json =
                                            json!({ "v": 1, "fingerprint": fingerprint });
                                        writeln!(cw, "{hdr_json}")
                                            .map_err(|e| format!("PMTILES_CKPT_WRITE: {e}"))?;
                                        for vl in &valid_lines {
                                            writeln!(cw, "{vl}")
                                                .map_err(|e| format!("PMTILES_CKPT_WRITE: {e}"))?;
                                        }
                                        cw.flush()
                                            .map_err(|e| format!("PMTILES_CKPT_FLUSH: {e}"))?;
                                        let inner = cw.into_inner().map_err(|e| {
                                            format!("PMTILES_CKPT_FLUSH: {}", e.into_error())
                                        })?;
                                        inner
                                            .sync_all()
                                            .map_err(|e| format!("PMTILES_CKPT_SYNC: {e}"))?;
                                        Ok(inner)
                                    });
                            match rewrite_res {
                                Ok(compacted_cf) => {
                                    let compacted_dev_ino =
                                        crate::geodata_tools::file_dev_ino(&compacted_cf);
                                    #[cfg(not(unix))]
                                    drop(compacted_cf);
                                    let rep_res =
                                        crate::geodata_tools::atomic_replace_verified_file(
                                            &tmp_ckpt_path,
                                            &ckpt_path,
                                            compacted_dev_ino,
                                            "PMTILES_CKPT_RENAME",
                                        );
                                    #[cfg(unix)]
                                    drop(compacted_cf);
                                    if rep_res.is_ok() {
                                        recovered_handles = Some((blobs_f, compacted_dev_ino));
                                        recovered = true;
                                    } else {
                                        let _ = fs::remove_file(&tmp_ckpt_path);
                                    }
                                }
                                Err(_) => {
                                    let _ = fs::remove_file(&tmp_ckpt_path);
                                }
                            }
                        }
                    }
                }
            }
        }

        let (mut blob_file, ckpt_file, ckpt_bytes) = if !recovered {
            drop(recovered_handles);
            completed_tiles.clear();
            blob_map.clear();
            tile_records.clear();
            valid_blobs_end = 0;
            min_zoom = u8::MAX;
            max_zoom = u8::MIN;
            resumed_bytes = 0;
            detected_tile_type = None;
            if fs::symlink_metadata(&blobs_path)
                .ok()
                .is_some_and(|m| !m.file_type().is_symlink())
            {
                let _ = fs::remove_file(&blobs_path);
            }
            if fs::symlink_metadata(&ckpt_path)
                .ok()
                .is_some_and(|m| !m.file_type().is_symlink())
            {
                let _ = fs::remove_file(&ckpt_path);
            }
            let bf = create_exclusive_writable_file(&blobs_path, "PMTILES_SCRATCH_CREATE_FAILED")?;
            let mut cf = create_exclusive_writable_file(&ckpt_path, "PMTILES_CKPT_CREATE_FAILED")?;
            cf.write_all(hdr_line.as_bytes())
                .map_err(|e| format!("PMTILES_CKPT_WRITE_FAILED: {e}"))?;
            cf.flush()
                .map_err(|e| format!("PMTILES_CKPT_FLUSH_FAILED: {e}"))?;
            (bf, cf, hdr_len)
        } else {
            let (bf, expected_ckpt_dev_ino) =
                recovered_handles.ok_or_else(|| "PMTILES_RESUME_MISSING_HANDLE".to_owned())?;
            let cf = open_existing_regular_nofollow(&ckpt_path, false, true, "PMTILES_CKPT")?;
            if let Some(exp) = expected_ckpt_dev_ino {
                if crate::geodata_tools::file_dev_ino(&cf) != Some(exp) {
                    return Err("PMTILES_CKPT_INODE_MISMATCH".to_owned());
                }
            }
            let existing_ckpt_len = cf.metadata().map(|m| m.len()).unwrap_or(0);
            let projected_peak = valid_blobs_end
                .saturating_mul(2)
                .saturating_add(existing_ckpt_len);
            if projected_peak > max_archive_bytes {
                return Err(format!(
                    "PMTILES_QUOTA_EXCEEDED: 恢复的暂存与目标写入峰值 ({projected_peak} bytes) 超出上限 ({max_archive_bytes} bytes)"
                ));
            }
            (bf, cf, existing_ckpt_len)
        };
        let _ = &mut blob_file;

        let resumed_count = completed_tiles.len();
        Ok(Self {
            output_path: output_path.to_path_buf(),
            #[cfg(not(unix))]
            blobs_path,
            #[cfg(not(unix))]
            ckpt_path,
            #[cfg(unix)]
            parent_dir_fd,
            #[cfg(unix)]
            blobs_file_name,
            #[cfg(unix)]
            ckpt_file_name,
            blob_writer: Some(BufWriter::with_capacity(256 * 1024, blob_file)),
            ckpt_writer: Some(BufWriter::with_capacity(64 * 1024, ckpt_file)),
            tile_data_len: valid_blobs_end,
            ckpt_bytes,
            max_archive_bytes,
            completed_tiles,
            blob_map,
            tile_records,
            detected_tile_type,
            min_zoom,
            max_zoom,
            resumed_count,
            resumed_bytes,
            pending_ckpt_flushes: 0,
            _target_lock: target_lock,
        })
    }

    pub fn is_completed(&self, z: u8, x: u32, y: u32) -> bool {
        self.completed_tiles.contains(&(z, x, y))
    }

    pub fn resumed_count(&self) -> usize {
        self.resumed_count
    }

    pub fn resumed_bytes(&self) -> u64 {
        self.resumed_bytes
    }

    pub fn completed_count(&self) -> usize {
        self.completed_tiles.len()
    }

    pub fn ckpt_bytes(&self) -> u64 {
        self.ckpt_bytes
    }

    pub fn tile_data_len(&self) -> u64 {
        self.tile_data_len
    }

    pub fn append_tile(&mut self, z: u8, x: u32, y: u32, bytes: &[u8]) -> Result<bool, String> {
        if bytes.is_empty() {
            return Ok(false);
        }
        if self.completed_tiles.contains(&(z, x, y)) {
            return Ok(false);
        }
        let tile_id = zxy_to_tile_id(z, x, y)?;
        if (bytes.len() as u64) > MAX_PMTILES_TILE_BYTES {
            return Err(format!(
                "PMTILES_TILE_TOO_LARGE: 瓦片字节数 ({}) 超出上限 ({MAX_PMTILES_TILE_BYTES})",
                bytes.len()
            ));
        }
        let len_u32 =
            u32::try_from(bytes.len()).map_err(|_| "PMTILES_TILE_TOO_LARGE".to_owned())?;
        if self.detected_tile_type.is_none() {
            self.detected_tile_type = Some(detect_tile_type(bytes, ""));
        }
        let hash: [u8; 32] = Sha256::digest(bytes).into();
        let sha_hex = hex_encode_32(&hash);
        let projected_blobs_len = if self.blob_map.contains_key(&hash) {
            self.tile_data_len
        } else {
            self.tile_data_len
                .checked_add(u64::from(len_u32))
                .ok_or_else(|| "PMTILES_ARCHIVE_TOO_LARGE".to_owned())?
        };
        let (offset, length) = if let Some(&existing) = self.blob_map.get(&hash) {
            existing
        } else {
            (self.tile_data_len, len_u32)
        };
        let ckpt_line = format!(
            "{{\"z\":{z},\"x\":{x},\"y\":{y},\"off\":{offset},\"len\":{length},\"sha\":\"{sha_hex}\"}}\n"
        );
        let projected_ckpt_len = self.ckpt_bytes.saturating_add(ckpt_line.len() as u64);
        // Reserve 2x headroom so finalize() temp archive copy + atomic replacement stay within cap
        let projected_peak = projected_blobs_len
            .saturating_mul(2)
            .saturating_add(projected_ckpt_len);
        if projected_peak > self.max_archive_bytes {
            return Err(format!(
                "PMTILES_QUOTA_EXCEEDED: 瓦片流式写入及打包峰值 ({projected_peak} bytes) 超出磁盘配额 ({} bytes)",
                self.max_archive_bytes
            ));
        }

        if !self.blob_map.contains_key(&hash) {
            let bw = self
                .blob_writer
                .as_mut()
                .ok_or_else(|| "PMTILES_STREAM_CLOSED".to_owned())?;
            bw.write_all(bytes)
                .map_err(|e| format!("PMTILES_SCRATCH_WRITE_FAILED: {e}"))?;
            // Flush blob writer before checkpoint record so checkpoint never references uncommitted bytes
            bw.flush()
                .map_err(|e| format!("PMTILES_SCRATCH_FLUSH_FAILED: {e}"))?;
            self.tile_data_len = projected_blobs_len;
            self.blob_map.insert(hash, (offset, length));
        }

        let cw = self
            .ckpt_writer
            .as_mut()
            .ok_or_else(|| "PMTILES_CKPT_CLOSED".to_owned())?;
        cw.write_all(ckpt_line.as_bytes())
            .map_err(|e| format!("PMTILES_CKPT_WRITE_FAILED: {e}"))?;
        self.ckpt_bytes = projected_ckpt_len;
        self.pending_ckpt_flushes += 1;
        if self.pending_ckpt_flushes >= 64 {
            cw.flush()
                .map_err(|e| format!("PMTILES_CKPT_FLUSH_FAILED: {e}"))?;
            self.pending_ckpt_flushes = 0;
        }

        self.completed_tiles.insert((z, x, y));
        self.tile_records.push((tile_id, z, offset, length));
        self.min_zoom = self.min_zoom.min(z);
        self.max_zoom = self.max_zoom.max(z);
        Ok(true)
    }

    pub fn flush_checkpoint(&mut self) -> Result<(), String> {
        if let Some(bw) = self.blob_writer.as_mut() {
            bw.flush()
                .map_err(|e| format!("PMTILES_SCRATCH_FLUSH_FAILED: {e}"))?;
        }
        if let Some(cw) = self.ckpt_writer.as_mut() {
            cw.flush()
                .map_err(|e| format!("PMTILES_CKPT_FLUSH_FAILED: {e}"))?;
        }
        self.pending_ckpt_flushes = 0;
        Ok(())
    }

    pub fn finalize(
        self,
        meta: &PmTilesWriteMetadata<'_>,
        max_root_bytes: usize,
    ) -> Result<PmTilesWriteSummary, String> {
        self.finalize_with_quota_reserve(meta, max_root_bytes, |_| Ok(()))
    }

    pub(crate) fn should_preserve_scratch_on_finalize_err(err: &str) -> bool {
        err.contains("POST_PROMOTE_SYNC_DIR_UNCERTAIN")
            || (err.contains("DEST_INODE_MISMATCH_AFTER_PROMOTE")
                && (err.contains("backup preserved")
                    || err.contains("dir sync uncertain")
                    || err.contains("destination state uncertain")))
    }

    pub fn finalize_with_quota_reserve<F>(
        mut self,
        meta: &PmTilesWriteMetadata<'_>,
        max_root_bytes: usize,
        reserve_overhead: F,
    ) -> Result<PmTilesWriteSummary, String>
    where
        F: FnMut(u64) -> Result<(), String>,
    {
        match self.finalize_inner(meta, max_root_bytes, reserve_overhead) {
            Ok(summary) => Ok(summary),
            Err(err) => {
                if !Self::should_preserve_scratch_on_finalize_err(&err) {
                    self.abort_and_cleanup_scratch();
                }
                Err(err)
            }
        }
    }

    fn finalize_inner<F>(
        &mut self,
        meta: &PmTilesWriteMetadata<'_>,
        max_root_bytes: usize,
        mut reserve_overhead: F,
    ) -> Result<PmTilesWriteSummary, String>
    where
        F: FnMut(u64) -> Result<(), String>,
    {
        self.flush_checkpoint()?;
        let mut blob_file = self
            .blob_writer
            .take()
            .ok_or_else(|| "PMTILES_STREAM_CLOSED".to_owned())?
            .into_inner()
            .map_err(|e| format!("PMTILES_SCRATCH_FLUSH_FAILED: {}", e.into_error()))?;
        blob_file
            .sync_data()
            .map_err(|e| format!("PMTILES_SCRATCH_SYNC_FAILED: {e}"))?;
        blob_file
            .seek(SeekFrom::Start(0))
            .map_err(|e| format!("PMTILES_SCRATCH_SEEK_FAILED: {e}"))?;
        self.ckpt_writer = None;

        if self.tile_records.is_empty() {
            return Err("PMTILES_NO_NONEMPTY_TILES: 所有瓦片均为空文件".to_owned());
        }

        self.tile_records.sort_unstable_by_key(|r| r.0);
        self.tile_records.dedup_by_key(|r| r.0);

        let addressed_tiles_count = self.tile_records.len() as u64;
        let mut raw_entries: Vec<PmTilesDirEntry> = Vec::with_capacity(self.tile_records.len());
        for &(tile_id, _, offset, length) in &self.tile_records {
            if let Some(prev) = raw_entries.last_mut() {
                if prev.tile_id + u64::from(prev.run_length) == tile_id
                    && prev.offset == offset
                    && prev.length == length
                {
                    prev.run_length += 1;
                    continue;
                }
            }
            raw_entries.push(PmTilesDirEntry {
                tile_id,
                offset,
                length,
                run_length: 1,
            });
        }

        let tile_type = self
            .detected_tile_type
            .filter(|t| *t != TILE_TYPE_UNKNOWN)
            .unwrap_or_else(|| detect_tile_type(&[], meta.fallback_ext));
        let tile_entries_count = raw_entries.len() as u64;
        let tile_contents_count = self.blob_map.len() as u64;
        let min_zoom = self.min_zoom;
        let max_zoom = self.max_zoom;

        let bounds = meta.bounds_wgs84;
        let center_lon = (bounds[0] + bounds[2]) * 0.5;
        let center_lat = (bounds[1] + bounds[3]) * 0.5;
        let center_zoom = meta.center_zoom.clamp(min_zoom, max_zoom);
        let metadata_bytes = build_pmtiles_metadata_bytes(meta, tile_type, min_zoom, max_zoom)?;
        let (root_bytes, leaf_dirs_bytes) =
            build_pmtiles_root_and_leaf_dirs(&raw_entries, max_root_bytes)?;

        let root_dir_offset = PMTILES_HEADER_LEN as u64;
        let root_dir_len = root_bytes.len() as u64;
        let metadata_offset = root_dir_offset + root_dir_len;
        let metadata_len = metadata_bytes.len() as u64;
        let leaf_dirs_offset = metadata_offset + metadata_len;
        let leaf_dirs_len = leaf_dirs_bytes.len() as u64;
        let tile_data_offset = leaf_dirs_offset + leaf_dirs_len;

        let projected_peak_total = tile_data_offset
            .checked_add(self.tile_data_len.saturating_mul(2))
            .and_then(|v| v.checked_add(self.ckpt_bytes))
            .unwrap_or(u64::MAX);
        if projected_peak_total > self.max_archive_bytes {
            return Err(format!(
                "PMTILES_QUOTA_EXCEEDED: 归档打包总峰值 ({projected_peak_total} bytes, 含头/目录/元数据 {tile_data_offset} bytes) 超出磁盘配额 ({} bytes)",
                self.max_archive_bytes
            ));
        }
        reserve_overhead(tile_data_offset)?;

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
        header[64..72].copy_from_slice(&self.tile_data_len.to_le_bytes());
        header[72..80].copy_from_slice(&addressed_tiles_count.to_le_bytes());
        header[80..88].copy_from_slice(&tile_entries_count.to_le_bytes());
        header[88..96].copy_from_slice(&tile_contents_count.to_le_bytes());
        header[96] = 0; // clustered = false (blobs streamed in concurrent arrival order)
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

        crate::geodata_tools::preflight_safe_output_file(&self.output_path, "PMTILES_OUTPUT")?;
        let part_path = append_path_suffix(&self.output_path, &unique_tmp_suffix("part"));
        #[cfg(unix)]
        let mut part_guard = {
            let fname = part_path
                .file_name()
                .ok_or_else(|| "PMTILES_OUTPUT: INVALID_PART_FILENAME".to_owned())?
                .to_os_string();
            TempFileGuard::from_anchored(Arc::clone(&self.parent_dir_fd), fname, part_path.clone())
        };
        #[cfg(not(unix))]
        let mut part_guard = TempFileGuard::from_path(part_path.clone());

        let part_dev_ino = {
            let mut blob_reader =
                BufReader::with_capacity(256 * 1024, (&mut blob_file).take(self.tile_data_len));
            let out_file = create_exclusive_writable_file(&part_path, "PMTILES_CREATE_FAILED")?;
            let mut out = BufWriter::with_capacity(256 * 1024, out_file);
            out.write_all(&header)
                .and_then(|_| out.write_all(&root_bytes))
                .and_then(|_| out.write_all(&metadata_bytes))
                .and_then(|_| out.write_all(&leaf_dirs_bytes))
                .map_err(|e| format!("PMTILES_WRITE_FAILED: {e}"))?;
            let copied = io::copy(&mut blob_reader, &mut out)
                .map_err(|e| format!("PMTILES_WRITE_FAILED: {e}"))?;
            if copied != self.tile_data_len {
                return Err(format!(
                    "PMTILES_SCRATCH_TRUNCATED: expected {} bytes, copied {copied}",
                    self.tile_data_len
                ));
            }
            out.flush()
                .map_err(|e| format!("PMTILES_WRITE_FAILED: {e}"))?;
            let inner = out
                .into_inner()
                .map_err(|e| format!("PMTILES_FLUSH_FAILED: {e}"))?;
            inner
                .sync_all()
                .map_err(|e| format!("PMTILES_SYNC_FAILED: {e}"))?;
            let dev_ino = crate::geodata_tools::file_dev_ino(&inner);
            (inner, dev_ino)
        };

        drop(blob_file);
        invalidate_local_pmtiles_cache(&self.output_path);
        let (_part_handle, expected_dev_ino) = part_dev_ino;
        #[cfg(not(unix))]
        drop(_part_handle);
        crate::geodata_tools::atomic_replace_verified_file(
            &part_path,
            &self.output_path,
            expected_dev_ino,
            "PMTILES_RENAME",
        )?;
        #[cfg(unix)]
        drop(_part_handle);
        part_guard.disarm();
        self.cleanup_scratch_files_anchored();

        let final_bytes = fs::metadata(&self.output_path)
            .map(|m| m.len())
            .unwrap_or(0);
        Ok(PmTilesWriteSummary {
            output_path: self.output_path.to_string_lossy().to_string(),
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

    fn cleanup_scratch_files_anchored(&mut self) {
        self.blob_writer = None;
        self.ckpt_writer = None;
        #[cfg(unix)]
        {
            use std::os::unix::io::AsRawFd;
            let _ = crate::geodata_tools::unlinkat_anchored_pub(
                self.parent_dir_fd.as_raw_fd(),
                &self.blobs_file_name,
            );
            let _ = crate::geodata_tools::unlinkat_anchored_pub(
                self.parent_dir_fd.as_raw_fd(),
                &self.ckpt_file_name,
            );
        }
        #[cfg(not(unix))]
        {
            let _ = fs::remove_file(&self.blobs_path);
            let _ = fs::remove_file(&self.ckpt_path);
        }
    }

    pub fn abort_and_cleanup_scratch(mut self) {
        self.cleanup_scratch_files_anchored();
    }
}

impl Drop for PmTilesStreamingSession {
    fn drop(&mut self) {
        let _ = self.flush_checkpoint();
    }
}

#[derive(Clone, Debug, Serialize)]
pub struct LocalPmTilesInfo {
    pub archive_id: String,
    pub path: String,
    pub name: String,
    pub format: String,
    pub content_type: String,
    pub min_zoom: u8,
    pub max_zoom: u8,
    pub bounds: [f64; 4],
    pub center: [f64; 3],
    pub addressed_tiles_count: u64,
    pub bytes: u64,
}

#[derive(Default)]
struct BoundedLeafDirCache {
    map: HashMap<(u64, u32), Arc<Vec<PmTilesDirEntry>>>,
    order: VecDeque<(u64, u32)>,
    total_entries: usize,
}

impl BoundedLeafDirCache {
    fn get(&self, key: &(u64, u32)) -> Option<Arc<Vec<PmTilesDirEntry>>> {
        self.map.get(key).cloned()
    }

    fn insert_capped(&mut self, key: (u64, u32), val: Arc<Vec<PmTilesDirEntry>>) {
        let new_len = val.len();
        if new_len > MAX_LOCAL_PMTILES_LEAF_CACHE_ENTRIES {
            return;
        }
        if let Some(old) = self.map.remove(&key) {
            self.total_entries = self.total_entries.saturating_sub(old.len());
            self.order.retain(|k| k != &key);
        }
        while self.order.len() >= MAX_LOCAL_PMTILES_LEAF_CACHE
            || self.total_entries.saturating_add(new_len) > MAX_LOCAL_PMTILES_LEAF_CACHE_ENTRIES
        {
            let Some(evict_key) = self.order.pop_front() else {
                break;
            };
            if let Some(evicted) = self.map.remove(&evict_key) {
                self.total_entries = self.total_entries.saturating_sub(evicted.len());
            }
        }
        self.total_entries = self.total_entries.saturating_add(new_len);
        self.order.push_back(key);
        self.map.insert(key, val);
    }
}

type LeafDirCache = Mutex<BoundedLeafDirCache>;

struct CachedPmTilesArchive {
    canonical_path: PathBuf,
    file_len: u64,
    mtime_nanos: u128,
    file_dev_ino: Option<(u64, u64)>,
    header: PmTilesHeader,
    info: LocalPmTilesInfo,
    root_entries: Arc<Vec<PmTilesDirEntry>>,
    leaf_cache: LeafDirCache,
}

fn meta_dev_ino(meta: &fs::Metadata) -> Option<(u64, u64)> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        Some((meta.dev(), meta.ino()))
    }
    #[cfg(not(unix))]
    {
        let _ = meta;
        None
    }
}

fn meta_mtime_nanos(meta: &fs::Metadata) -> u128 {
    meta.modified()
        .ok()
        .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
        .map(|d| d.as_nanos())
        .unwrap_or(0)
}

#[derive(Default)]
struct LocalPmTilesRegistry {
    entries: HashMap<String, Arc<CachedPmTilesArchive>>,
    path_to_id: HashMap<PathBuf, String>,
    order: VecDeque<String>,
}

fn local_pmtiles_registry() -> &'static Mutex<LocalPmTilesRegistry> {
    static REGISTRY: OnceLock<Mutex<LocalPmTilesRegistry>> = OnceLock::new();
    REGISTRY.get_or_init(|| Mutex::new(LocalPmTilesRegistry::default()))
}

fn has_pmtiles_extension(path: &Path) -> bool {
    path.extension()
        .and_then(|s| s.to_str())
        .is_some_and(|ext| ext.eq_ignore_ascii_case("pmtiles"))
}

fn tile_type_content_type(tile_type: u8) -> &'static str {
    match tile_type {
        TILE_TYPE_PNG => "image/png",
        TILE_TYPE_JPEG => "image/jpeg",
        TILE_TYPE_WEBP => "image/webp",
        _ => "application/octet-stream",
    }
}

fn infer_tile_bytes_content_type(tile_type: u8, bytes: &[u8]) -> &'static str {
    if bytes.starts_with(b"\x89PNG\r\n\x1a\n") {
        return "image/png";
    }
    if bytes.starts_with(&[0xFF, 0xD8, 0xFF]) {
        return "image/jpeg";
    }
    if bytes.len() >= 12 && &bytes[0..4] == b"RIFF" && &bytes[8..12] == b"WEBP" {
        return "image/webp";
    }
    tile_type_content_type(tile_type)
}

pub fn invalidate_local_pmtiles_cache(path: &Path) {
    let canon = fs::canonicalize(path).ok();
    if let Ok(mut reg) = local_pmtiles_registry().lock() {
        let mut ids_to_remove = Vec::new();
        for key_path in [Some(path.to_path_buf()), canon].into_iter().flatten() {
            if let Some(id) = reg.path_to_id.remove(&key_path) {
                ids_to_remove.push(id);
            }
        }
        for id in ids_to_remove {
            reg.entries.remove(&id);
            reg.order.retain(|existing| existing != &id);
        }
    }
}

pub fn inspect_and_register_local_pmtiles(path: &Path) -> Result<LocalPmTilesInfo, String> {
    if !has_pmtiles_extension(path) {
        return Err(
            "PMTILES_INVALID_EXTENSION: 仅支持加载 .pmtiles 后缀的本地瓦片归档文件".to_owned(),
        );
    }
    crate::geodata_tools::check_no_symlink_ancestors_io(path, "PMTILES_SYMLINK_ANCESTOR")?;
    let lmeta = fs::symlink_metadata(path)
        .map_err(|e| format!("PMTILES_STAT_FAILED: 无法访问本地文件 ({e})"))?;
    if lmeta.file_type().is_symlink() {
        return Err(
            "PMTILES_SYMLINK_REJECTED: 出于安全限制，拒绝打开符号链接 PMTiles 文件".to_owned(),
        );
    }
    if !lmeta.is_file() {
        return Err("PMTILES_NOT_A_FILE: 目标路径不是常规文件".to_owned());
    }
    let canonical = fs::canonicalize(path)
        .map_err(|e| format!("PMTILES_CANONICALIZE_FAILED: 无法访问本地文件 ({e})"))?;
    if !has_pmtiles_extension(&canonical) {
        return Err("PMTILES_INVALID_EXTENSION: 符号链接目标必须是 .pmtiles 文件".to_owned());
    }
    let meta = fs::metadata(&canonical).map_err(|e| format!("PMTILES_STAT_FAILED: {e}"))?;
    if !meta.is_file() {
        return Err("PMTILES_NOT_A_FILE: 目标路径不是常规文件".to_owned());
    }
    let file_len = meta.len();
    if file_len < PMTILES_HEADER_LEN as u64 {
        return Err("PMTILES_INVALID_HEADER: 文件长度不足 PMTiles v3 头字节数".to_owned());
    }
    let mtime_nanos = meta_mtime_nanos(&meta);
    let actual_dev_ino = meta_dev_ino(&meta);

    if let Ok(reg) = local_pmtiles_registry().lock() {
        if let Some(existing_id) = reg.path_to_id.get(&canonical) {
            if let Some(cached) = reg.entries.get(existing_id) {
                if cached.file_len == file_len
                    && cached.mtime_nanos == mtime_nanos
                    && cached.file_dev_ino == actual_dev_ino
                {
                    return Ok(cached.info.clone());
                }
            }
        }
    }

    let (hdr, metadata_val, root_entries, file_dev_ino) = {
        let mut file =
            crate::geodata_tools::open_file_readonly_nofollow(&canonical, "PMTILES_OPEN_FAILED")?;
        let open_meta = file
            .metadata()
            .map_err(|e| format!("PMTILES_STAT_FAILED: {e}"))?;
        let f_dev_ino = meta_dev_ino(&open_meta);
        let mut buf = [0u8; PMTILES_HEADER_LEN];
        file.read_exact(&mut buf)
            .map_err(|e| format!("PMTILES_READ_HEADER_FAILED: {e}"))?;
        let hdr = parse_pmtiles_header(&buf)?;
        validate_header_bounds(&hdr, file_len)?;
        if hdr.tile_type == TILE_TYPE_MVT {
            return Err(
                "PMTILES_VECTOR_NOT_SUPPORTED: 当前仅支持栅格底图 PMTiles（PNG/JPEG/WebP），不支持矢量 MVT 瓦片包"
                    .to_owned(),
            );
        }
        let metadata_val = if hdr.metadata_len == 0 {
            json!({})
        } else {
            read_pmtiles_metadata_from_file(&mut file, &hdr)
                .map_err(|e| format!("PMTILES_INVALID_METADATA: {e}"))?
        };
        file.seek(SeekFrom::Start(hdr.root_dir_offset))
            .map_err(|e| format!("PMTILES_SEEK_DIR_FAILED: {e}"))?;
        let mut root_buf = vec![0u8; hdr.root_dir_len as usize];
        file.read_exact(&mut root_buf)
            .map_err(|e| format!("PMTILES_READ_DIR_FAILED: {e}"))?;
        let root_entries =
            deserialize_directory_with_compression(&root_buf, hdr.internal_compression)?;
        (hdr, metadata_val, root_entries, f_dev_ino)
    };

    static ARCHIVE_NONCE: AtomicU64 = AtomicU64::new(1);
    let nonce = ARCHIVE_NONCE.fetch_add(1, Ordering::Relaxed);
    let mut hasher = Sha256::new();
    hasher.update(canonical.to_string_lossy().as_bytes());
    hasher.update(file_len.to_le_bytes());
    hasher.update(mtime_nanos.to_le_bytes());
    hasher.update(nonce.to_le_bytes());
    let digest: [u8; 32] = hasher.finalize().into();
    let archive_id = format!("pmt_{}", &hex_encode_32(&digest)[..16]);

    let fallback_name = canonical
        .file_stem()
        .and_then(|s| s.to_str())
        .unwrap_or("Local PMTiles")
        .to_owned();
    let name = metadata_val
        .get("name")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_owned)
        .unwrap_or(fallback_name);

    let bounds = [
        f64::from(hdr.min_lon_e7) / 10_000_000.0,
        f64::from(hdr.min_lat_e7) / 10_000_000.0,
        f64::from(hdr.max_lon_e7) / 10_000_000.0,
        f64::from(hdr.max_lat_e7) / 10_000_000.0,
    ];
    let center = [
        f64::from(hdr.center_lon_e7) / 10_000_000.0,
        f64::from(hdr.center_lat_e7) / 10_000_000.0,
        f64::from(hdr.center_zoom),
    ];

    let info = LocalPmTilesInfo {
        archive_id: archive_id.clone(),
        path: canonical.to_string_lossy().to_string(),
        name,
        format: tile_format_str(hdr.tile_type).to_owned(),
        content_type: tile_type_content_type(hdr.tile_type).to_owned(),
        min_zoom: hdr.min_zoom,
        max_zoom: hdr.max_zoom,
        bounds,
        center,
        addressed_tiles_count: hdr.addressed_tiles_count,
        bytes: file_len,
    };

    let cached = Arc::new(CachedPmTilesArchive {
        canonical_path: canonical.clone(),
        file_len,
        mtime_nanos,
        file_dev_ino,
        header: hdr,
        info: info.clone(),
        root_entries: Arc::new(root_entries),
        leaf_cache: Mutex::new(BoundedLeafDirCache::default()),
    });

    if let Ok(mut reg) = local_pmtiles_registry().lock() {
        if let Some(old_id) = reg.path_to_id.insert(canonical, archive_id.clone()) {
            reg.entries.remove(&old_id);
            reg.order.retain(|id| id != &old_id);
        }
        reg.entries.insert(archive_id.clone(), cached);
        reg.order.push_back(archive_id);
        while reg.order.len() > MAX_LOCAL_PMTILES_ARCHIVES {
            if let Some(evicted_id) = reg.order.pop_front() {
                if let Some(evicted) = reg.entries.remove(&evicted_id) {
                    if reg.path_to_id.get(&evicted.canonical_path) == Some(&evicted_id) {
                        reg.path_to_id.remove(&evicted.canonical_path);
                    }
                }
            }
        }
    }

    Ok(info)
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct LocalPmTilesTileResponse {
    pub data_base64: String,
    pub content_type: String,
}

pub fn read_registered_local_pmtiles_tile(
    archive_id: &str,
    z: u8,
    x: u32,
    y: u32,
) -> Result<Option<LocalPmTilesTileResponse>, String> {
    let cached = {
        let reg = local_pmtiles_registry()
            .lock()
            .map_err(|_| "PMTILES_REGISTRY_POISONED".to_owned())?;
        reg.entries
            .get(archive_id)
            .cloned()
            .ok_or_else(|| format!("PMTILES_ARCHIVE_NOT_FOUND: {archive_id}"))?
    };

    let hdr = &cached.header;
    if z < hdr.min_zoom || z > hdr.max_zoom {
        return Ok(None);
    }
    let target_id = zxy_to_tile_id(z, x, y)?;

    // Open and verify on-disk archive identity against cached metadata BEFORE consulting
    // cached root/leaf directories so external file replacement can never mix stale directories with new bytes.
    let mut file = crate::geodata_tools::open_file_readonly_nofollow(
        &cached.canonical_path,
        "PMTILES_OPEN_FAILED",
    )?;
    let actual_meta = file
        .metadata()
        .map_err(|e| format!("PMTILES_STAT_FAILED: {e}"))?;
    let actual_len = actual_meta.len();
    let actual_mtime = meta_mtime_nanos(&actual_meta);
    let actual_dev_ino = meta_dev_ino(&actual_meta);
    if actual_len != cached.file_len
        || actual_mtime != cached.mtime_nanos
        || (cached.file_dev_ino.is_some() && actual_dev_ino != cached.file_dev_ino)
    {
        if let Ok(mut reg) = local_pmtiles_registry().lock() {
            if reg
                .entries
                .get(archive_id)
                .is_some_and(|e| Arc::ptr_eq(e, &cached))
            {
                reg.entries.remove(archive_id);
                reg.order.retain(|id| id != archive_id);
                if reg
                    .path_to_id
                    .get(&cached.canonical_path)
                    .map(String::as_str)
                    == Some(archive_id)
                {
                    reg.path_to_id.remove(&cached.canonical_path);
                }
            }
        }
        return Err(
            "PMTILES_ARCHIVE_CHANGED: 本地 PMTiles 文件已在磁盘上发生变更或替换，请重新加载"
                .to_owned(),
        );
    }

    let mut current_entries = Arc::clone(&cached.root_entries);

    for _depth in 0..4 {
        let Some(entry) = find_entry(&current_entries, target_id) else {
            return Ok(None);
        };
        if entry.run_length == 0 {
            let leaf_section_end = entry
                .offset
                .checked_add(u64::from(entry.length))
                .ok_or_else(|| "PMTILES_LEAF_OFFSET_OVERFLOW".to_owned())?;
            if leaf_section_end > hdr.leaf_dirs_len {
                return Err(format!(
                    "PMTILES_LEAF_OUT_OF_SECTION: {leaf_section_end} > {}",
                    hdr.leaf_dirs_len
                ));
            }
            let leaf_key = (entry.offset, entry.length);
            let cached_leaf = cached.leaf_cache.lock().ok().and_then(|c| c.get(&leaf_key));
            if let Some(leaf) = cached_leaf {
                current_entries = leaf;
                continue;
            }
            if u64::from(entry.length) > MAX_PMTILES_LEAF_DIR_BYTES {
                return Err("PMTILES_LEAF_DIR_TOO_LARGE".to_owned());
            }
            let leaf_off = hdr
                .leaf_dirs_offset
                .checked_add(entry.offset)
                .ok_or_else(|| "PMTILES_LEAF_OFFSET_OVERFLOW".to_owned())?;
            let leaf_end = leaf_off
                .checked_add(u64::from(entry.length))
                .ok_or_else(|| "PMTILES_LEAF_END_OVERFLOW".to_owned())?;
            if leaf_end > actual_len {
                return Err("PMTILES_LEAF_OUT_OF_BOUNDS".to_owned());
            }
            file.seek(SeekFrom::Start(leaf_off))
                .map_err(|e| format!("PMTILES_SEEK_LEAF_FAILED: {e}"))?;
            let mut leaf_buf = vec![0u8; entry.length as usize];
            file.read_exact(&mut leaf_buf)
                .map_err(|e| format!("PMTILES_READ_LEAF_FAILED: {e}"))?;
            let parsed = Arc::new(deserialize_directory_with_compression(
                &leaf_buf,
                hdr.internal_compression,
            )?);
            if let Ok(mut lc) = cached.leaf_cache.lock() {
                lc.insert_capped(leaf_key, Arc::clone(&parsed));
            }
            current_entries = parsed;
            continue;
        }
        let run_end = entry
            .tile_id
            .checked_add(u64::from(entry.run_length))
            .ok_or_else(|| "PMTILES_RUN_LENGTH_OVERFLOW".to_owned())?;
        if target_id >= run_end {
            return Ok(None);
        }
        let bytes = read_tile_payload_from_file(&mut file, actual_len, hdr, entry)?;
        let content_type = infer_tile_bytes_content_type(hdr.tile_type, &bytes).to_owned();
        let data_base64 = base64::engine::general_purpose::STANDARD.encode(&bytes);
        return Ok(Some(LocalPmTilesTileResponse {
            data_base64,
            content_type,
        }));
    }
    Err("PMTILES_DIRECTORY_DEPTH_EXCEEDED".to_owned())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn test_temp_dir(name: &str) -> std::path::PathBuf {
        let dir =
            std::env::temp_dir().join(format!("eostage-pmtiles-{name}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn hilbert_curve_matches_spec_vectors_and_round_trips() {
        assert_eq!(zxy_to_tile_id(0, 0, 0).unwrap(), 0);
        assert_eq!(zxy_to_tile_id(1, 0, 0).unwrap(), 1);
        assert_eq!(zxy_to_tile_id(1, 0, 1).unwrap(), 2);
        assert_eq!(zxy_to_tile_id(1, 1, 1).unwrap(), 3);
        assert_eq!(zxy_to_tile_id(1, 1, 0).unwrap(), 4);
        assert_eq!(zxy_to_tile_id(2, 0, 0).unwrap(), 5);
        assert_eq!(zxy_to_tile_id(2, 1, 0).unwrap(), 6);
        assert_eq!(zxy_to_tile_id(2, 1, 1).unwrap(), 7);
        assert_eq!(zxy_to_tile_id(2, 0, 1).unwrap(), 8);

        for z in 0u8..=4 {
            let n = 1u32 << z;
            for x in 0..n {
                for y in 0..n {
                    let id = zxy_to_tile_id(z, x, y).unwrap();
                    assert_eq!(tile_id_to_zxy(id).unwrap(), (z, x, y));
                }
            }
        }
    }

    #[test]
    fn write_and_read_pmtiles_v3_deduplicates_rle_and_splits_leaf_dirs() {
        let dir = test_temp_dir("roundtrip");
        let t1 = dir.join("t1.png");
        let t2 = dir.join("t2.png");
        let mut png1 = b"\x89PNG\r\n\x1a\nPAYLOAD_ONE".to_vec();
        png1.extend_from_slice(&[1u8; 32]);
        let mut png2 = b"\x89PNG\r\n\x1a\nPAYLOAD_TWO".to_vec();
        png2.extend_from_slice(&[2u8; 40]);
        fs::write(&t1, &png1).unwrap();
        fs::write(&t2, &png2).unwrap();

        // Multi-zoom + duplicate payload across adjacent Hilbert IDs (tests RLE + dedup)
        let inputs = vec![
            (1u32, 0u32, 0u32, t1.clone()),
            (1, 0, 1, t1.clone()),
            (1, 1, 1, t1.clone()),
            (2, 2, 3, t2.clone()),
        ];
        let pmt_path = dir.join("test_multi.pmtiles");
        let summary = write_pmtiles_v3(
            &inputs,
            &pmt_path,
            &PmTilesWriteMetadata {
                name: "TestPMTiles",
                description: "Unit test archive",
                bounds_wgs84: [117.0, 31.0, 118.0, 32.0],
                center_zoom: 2,
                fallback_ext: "png",
            },
        )
        .expect("write pmtiles");

        assert_eq!(summary.addressed_tiles_count, 4);
        assert_eq!(summary.tile_contents_count, 2);
        assert_eq!(summary.tile_entries_count, 2); // 3 identical consecutive Hilbert tiles merged into 1 RLE entry!
        assert_eq!(summary.tile_type, TILE_TYPE_PNG);
        assert_eq!(summary.min_zoom, 1);
        assert_eq!(summary.max_zoom, 2);

        let hdr = read_pmtiles_header(&pmt_path).unwrap();
        assert_eq!(hdr.spec_version, 3);
        assert!(hdr.clustered);
        assert_eq!(hdr.addressed_tiles_count, 4);
        assert_eq!(hdr.tile_contents_count, 2);
        let meta = read_pmtiles_metadata(&pmt_path).unwrap();
        assert_eq!(meta["format"], "png");
        assert_eq!(meta["name"], "TestPMTiles");

        assert_eq!(
            read_pmtiles_tile(&pmt_path, 1, 0, 0).unwrap(),
            Some(png1.clone())
        );
        assert_eq!(
            read_pmtiles_tile(&pmt_path, 1, 0, 1).unwrap(),
            Some(png1.clone())
        );
        assert_eq!(read_pmtiles_tile(&pmt_path, 1, 1, 1).unwrap(), Some(png1));
        assert_eq!(read_pmtiles_tile(&pmt_path, 2, 2, 3).unwrap(), Some(png2));
        assert_eq!(read_pmtiles_tile(&pmt_path, 2, 0, 0).unwrap(), None);

        // Force leaf directory splitting across 400 non-contiguous tiles using tight root limit
        let mut leaf_inputs = Vec::new();
        for i in 0..400u32 {
            let p = dir.join(format!("leaf_{i}.jpg"));
            let mut jpg = vec![0xFF, 0xD8, 0xFF, 0xE0];
            jpg.extend_from_slice(&i.to_le_bytes());
            // Vary lengths slightly so serialized directory exceeds 64 bytes
            jpg.resize(8 + ((i * 17) % 64) as usize, (i & 0xff) as u8);
            fs::write(&p, &jpg).unwrap();
            leaf_inputs.push((10u32, (i * 3) % 1024, (i * 7) % 1024, p));
        }
        let leaf_pmt = dir.join("leaf_split.pmtiles");
        let leaf_summary = write_pmtiles_v3_with_root_limit(
            &leaf_inputs,
            &leaf_pmt,
            &PmTilesWriteMetadata {
                name: "LeafSplitTest",
                description: "Leaf dir verification",
                bounds_wgs84: [116.0, 30.0, 119.0, 33.0],
                center_zoom: 10,
                fallback_ext: "jpg",
            },
            64,
        )
        .expect("write leaf-split pmtiles");
        assert!(leaf_summary.leaf_dirs_len > 0, "must emit leaf directories");
        assert!(leaf_summary.root_dir_len <= 64);
        assert_eq!(leaf_summary.tile_type, TILE_TYPE_JPEG);

        for check_idx in [0u32, 173, 399] {
            let got = read_pmtiles_tile(
                &leaf_pmt,
                10,
                (check_idx * 3) % 1024,
                (check_idx * 7) % 1024,
            )
            .unwrap()
            .expect("tile in leaf directory must exist");
            assert_eq!(&got[4..8], &check_idx.to_le_bytes());
        }

        // Empty 0-byte tiles must not count toward addressed_tiles_count or min/max zoom,
        // and scratch .part / .blobs.tmp files must not remain on disk.
        let empty_p = dir.join("empty.png");
        fs::write(&empty_p, []).unwrap();
        let p_z5 = dir.join("z5.png");
        fs::write(&p_z5, [0x89, b'P', b'N', b'G', 0x0D, 0x0A, 0x1A, 0x0A, 99]).unwrap();
        let p_z9 = dir.join("empty_z9.png");
        fs::write(&p_z9, []).unwrap();
        let empty_filter_pmt = dir.join("filtered_empty.custom.dat");
        let empty_summary = write_pmtiles_v3(
            &[
                (2u32, 0u32, 0u32, empty_p),
                (5, 10, 12, p_z5),
                (9, 100, 100, p_z9),
            ],
            &empty_filter_pmt,
            &PmTilesWriteMetadata {
                name: "EmptyFilterTest",
                description: "Skips zero-byte tiles",
                bounds_wgs84: [116.0, 30.0, 118.0, 32.0],
                center_zoom: 5,
                fallback_ext: "png",
            },
        )
        .unwrap();
        assert_eq!(empty_summary.addressed_tiles_count, 1);
        assert_eq!(empty_summary.min_zoom, 5);
        assert_eq!(empty_summary.max_zoom, 5);
        assert!(!append_path_suffix(&empty_filter_pmt, ".blobs.tmp").exists());
        assert!(!append_path_suffix(&empty_filter_pmt, ".part").exists());

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn streaming_session_recovers_crash_truncation_and_resumes_cleanly() {
        let dir = test_temp_dir("streaming-resume");
        let out_pmt = dir.join("streamed.pmtiles");
        let png_a = vec![0x89, b'P', b'N', b'G', 0x0D, 0x0A, 0x1A, 0x0A, 10, 20, 30];
        let png_b = vec![
            0x89, b'P', b'N', b'G', 0x0D, 0x0A, 0x1A, 0x0A, 40, 50, 60, 70,
        ];

        // Phase 1: write 2 tiles (including duplicate blob) then simulate abrupt crash with garbage tail
        {
            let mut s1 =
                PmTilesStreamingSession::open_or_resume(&out_pmt, "fp-hefei-v1", true).unwrap();
            assert_eq!(s1.resumed_count(), 0);
            assert!(s1.append_tile(2, 1, 1, &png_a).unwrap());
            assert!(s1.append_tile(2, 1, 2, &png_a).unwrap());
            s1.flush_checkpoint().unwrap();
        }
        // Append corrupt trailing crash bytes to both blobs.tmp and ckpt.jsonl
        {
            let mut bf = fs::OpenOptions::new()
                .append(true)
                .open(append_path_suffix(&out_pmt, ".blobs.tmp"))
                .unwrap();
            bf.write_all(&[0xDE, 0xAD, 0xBE, 0xEF]).unwrap();
            let mut cf = fs::OpenOptions::new()
                .append(true)
                .open(append_path_suffix(&out_pmt, ".ckpt.jsonl"))
                .unwrap();
            cf.write_all(b"{\"z\":2,\"x\":3,\"y\":3,\"off\":9999")
                .unwrap();
        }

        // Phase 2: resume with matching fingerprint recovers 2 tiles, skips them, appends 3rd tile, finalizes
        let mut s2 =
            PmTilesStreamingSession::open_or_resume(&out_pmt, "fp-hefei-v1", true).unwrap();
        assert_eq!(s2.resumed_count(), 2);
        assert!(s2.is_completed(2, 1, 1));
        assert!(s2.is_completed(2, 1, 2));
        assert!(!s2.is_completed(2, 2, 2));
        assert!(!s2.append_tile(2, 1, 1, &png_b).unwrap()); // already completed
        assert!(s2.append_tile(2, 2, 2, &png_b).unwrap());
        let summary = s2
            .finalize(
                &PmTilesWriteMetadata {
                    name: "StreamResume",
                    description: "Streamed with crash recovery",
                    bounds_wgs84: [117.0, 31.5, 117.5, 32.0],
                    center_zoom: 2,
                    fallback_ext: "png",
                },
                PMTILES_MAX_ROOT_DIR_BYTES,
            )
            .unwrap();
        assert_eq!(summary.addressed_tiles_count, 3);
        assert_eq!(summary.tile_contents_count, 2); // png_a deduplicated + png_b
        assert!(!append_path_suffix(&out_pmt, ".blobs.tmp").exists());
        assert!(!append_path_suffix(&out_pmt, ".ckpt.jsonl").exists());

        let hdr = read_pmtiles_header(&out_pmt).unwrap();
        assert!(!hdr.clustered);
        assert_eq!(
            read_pmtiles_tile(&out_pmt, 2, 1, 1).unwrap(),
            Some(png_a.clone())
        );
        assert_eq!(read_pmtiles_tile(&out_pmt, 2, 1, 2).unwrap(), Some(png_a));
        assert_eq!(read_pmtiles_tile(&out_pmt, 2, 2, 2).unwrap(), Some(png_b));
        assert_eq!(read_pmtiles_tile(&out_pmt, 2, 3, 3).unwrap(), None);

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn local_pmtiles_registry_inspects_reads_invalidates_and_rejects_invalid_inputs() {
        let dir = test_temp_dir("local-registry");
        let txt_path = dir.join("not_archive.txt");
        fs::write(&txt_path, b"hello").unwrap();
        assert!(inspect_and_register_local_pmtiles(&txt_path)
            .unwrap_err()
            .contains("PMTILES_INVALID_EXTENSION"));

        // Corrupt header exceeding file_len must be rejected without panic/OOM
        let corrupt_pmt = dir.join("corrupt.pmtiles");
        let mut bad_hdr = [0u8; PMTILES_HEADER_LEN];
        bad_hdr[0..7].copy_from_slice(b"PMTiles");
        bad_hdr[7] = 3;
        bad_hdr[8..16].copy_from_slice(&127u64.to_le_bytes());
        bad_hdr[16..24].copy_from_slice(&(500_000u64).to_le_bytes()); // exceeds 127-byte file!
        bad_hdr[97] = COMPRESSION_GZIP;
        bad_hdr[98] = COMPRESSION_NONE;
        bad_hdr[99] = TILE_TYPE_PNG;
        fs::write(&corrupt_pmt, bad_hdr).unwrap();
        assert!(inspect_and_register_local_pmtiles(&corrupt_pmt)
            .unwrap_err()
            .contains("OUT_OF_BOUNDS"));

        // Reject MVT vector archives
        let mvt_pmt = dir.join("vector.pmtiles");
        let mut mvt_hdr = [0u8; PMTILES_HEADER_LEN];
        mvt_hdr[0..7].copy_from_slice(b"PMTiles");
        mvt_hdr[7] = 3;
        mvt_hdr[8..16].copy_from_slice(&127u64.to_le_bytes());
        mvt_hdr[16..24].copy_from_slice(&0u64.to_le_bytes());
        mvt_hdr[24..32].copy_from_slice(&127u64.to_le_bytes());
        mvt_hdr[32..40].copy_from_slice(&0u64.to_le_bytes());
        mvt_hdr[40..48].copy_from_slice(&127u64.to_le_bytes());
        mvt_hdr[48..56].copy_from_slice(&0u64.to_le_bytes());
        mvt_hdr[56..64].copy_from_slice(&127u64.to_le_bytes());
        mvt_hdr[64..72].copy_from_slice(&0u64.to_le_bytes());
        mvt_hdr[97] = COMPRESSION_NONE;
        mvt_hdr[98] = COMPRESSION_NONE;
        mvt_hdr[99] = TILE_TYPE_MVT;
        fs::write(&mvt_pmt, mvt_hdr).unwrap();
        assert!(inspect_and_register_local_pmtiles(&mvt_pmt)
            .unwrap_err()
            .contains("PMTILES_VECTOR_NOT_SUPPORTED"));

        // Valid raster PMTiles inspect + tile read + cache invalidation
        let valid_pmt = dir.join("valid_offline.pmtiles");
        let tile_bytes = vec![0x89, b'P', b'N', b'G', 0x0D, 0x0A, 0x1A, 0x0A, 1, 2, 3, 4];
        let mut s = PmTilesStreamingSession::open_or_resume(&valid_pmt, "fp-reg", false).unwrap();
        s.append_tile(3, 5, 4, &tile_bytes).unwrap();
        s.finalize(
            &PmTilesWriteMetadata {
                name: "OfflineDemo",
                description: "Offline test",
                bounds_wgs84: [110.0, 25.0, 120.0, 35.0],
                center_zoom: 3,
                fallback_ext: "png",
            },
            PMTILES_MAX_ROOT_DIR_BYTES,
        )
        .unwrap();

        let info = inspect_and_register_local_pmtiles(&valid_pmt).unwrap();
        assert_eq!(info.name, "OfflineDemo");
        assert_eq!(info.min_zoom, 3);
        assert_eq!(info.max_zoom, 3);
        assert_eq!(info.addressed_tiles_count, 1);

        let hit = read_registered_local_pmtiles_tile(&info.archive_id, 3, 5, 4)
            .unwrap()
            .expect("existing tile must return payload");
        assert_eq!(hit.content_type, "image/png");
        let decoded = base64::engine::general_purpose::STANDARD
            .decode(&hit.data_base64)
            .unwrap();
        assert_eq!(decoded, tile_bytes);

        assert!(
            read_registered_local_pmtiles_tile(&info.archive_id, 3, 0, 0)
                .unwrap()
                .is_none()
        );
        assert!(
            read_registered_local_pmtiles_tile("pmt_unknown_id", 3, 5, 4)
                .unwrap_err()
                .contains("PMTILES_ARCHIVE_NOT_FOUND")
        );

        invalidate_local_pmtiles_cache(&valid_pmt);
        assert!(
            read_registered_local_pmtiles_tile(&info.archive_id, 3, 5, 4)
                .unwrap_err()
                .contains("PMTILES_ARCHIVE_NOT_FOUND")
        );

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn resume_rejects_corrupted_blobs_tmp_record_via_sha256_recompute() {
        let dir = std::env::temp_dir().join(format!(
            "eostage-pmtiles-corrupt-resume-{}",
            std::process::id()
        ));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        let out = dir.join("corrupt_resume.pmtiles");
        let tile_a = vec![0x89, b'P', b'N', b'G', 0x0D, 0x0A, 0x1A, 0x0A, 1, 2, 3, 4];
        let tile_b = vec![0x89, b'P', b'N', b'G', 0x0D, 0x0A, 0x1A, 0x0A, 9, 8, 7, 6];

        {
            let mut s = PmTilesStreamingSession::open_or_resume(&out, "fp-sha", false).unwrap();
            s.append_tile(4, 1, 1, &tile_a).unwrap();
            s.append_tile(4, 1, 2, &tile_b).unwrap();
        }

        // Flip 1 byte inside tile_b in .blobs.tmp without altering file length
        let blobs_path = dir.join("corrupt_resume.pmtiles.blobs.tmp");
        let mut raw = fs::read(&blobs_path).unwrap();
        let last_idx = raw.len() - 1;
        raw[last_idx] ^= 0xFF;
        fs::write(&blobs_path, &raw).unwrap();

        let mut resumed = PmTilesStreamingSession::open_or_resume(&out, "fp-sha", true).unwrap();
        assert_eq!(resumed.resumed_count(), 1);
        assert!(resumed.is_completed(4, 1, 1));
        assert!(
            !resumed.is_completed(4, 1, 2),
            "corrupted tile_b in .blobs.tmp must fail SHA-256 verification on resume"
        );
        resumed.append_tile(4, 1, 2, &tile_b).unwrap();
        resumed
            .finalize(
                &PmTilesWriteMetadata {
                    name: "ShaResume",
                    description: "SHA verified",
                    bounds_wgs84: [110.0, 25.0, 120.0, 35.0],
                    center_zoom: 4,
                    fallback_ext: "png",
                },
                PMTILES_MAX_ROOT_DIR_BYTES,
            )
            .unwrap();
        let info = inspect_and_register_local_pmtiles(&out).unwrap();
        let b_read = read_registered_local_pmtiles_tile(&info.archive_id, 4, 1, 2)
            .unwrap()
            .unwrap();
        let decoded = base64::engine::general_purpose::STANDARD
            .decode(&b_read.data_base64)
            .unwrap();
        assert_eq!(decoded, tile_b);
        invalidate_local_pmtiles_cache(&out);
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn pmtiles_concurrent_target_lock_and_aggregate_quota_fail_closed() {
        let dir =
            std::env::temp_dir().join(format!("eostage-pmtiles-lock-quota-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        let out = dir.join("locked.pmtiles");
        let tile = vec![0x89, b'P', b'N', b'G', 0x0D, 0x0A, 0x1A, 0x0A, 1, 2, 3, 4];

        // 1. Holding a live session blocks any concurrent writer targeting the same archive
        let mut s1 = PmTilesStreamingSession::open_or_resume(&out, "fp-lock", false).unwrap();
        s1.append_tile(3, 1, 1, &tile).unwrap();
        let lock_err = match PmTilesStreamingSession::open_or_resume(&out, "fp-lock", true) {
            Ok(_) => panic!("concurrent writer on same target must fail closed"),
            Err(e) => e,
        };
        assert!(
            lock_err.contains("PMTILES_CONCURRENT_WRITE_LOCKED"),
            "got: {lock_err}"
        );
        // Dropping s1 cleanly releases the lock so finalize/reopen works
        drop(s1);

        // 2. Aggregate disk quota rejects before writing past 2x peak cap
        let quota_out = dir.join("quota.pmtiles");
        let mut qs =
            PmTilesStreamingSession::open_or_resume_with_quota(&quota_out, "fp-quota", false, 512)
                .unwrap();
        let big_tile = vec![0xAAu8; 300];
        let q_err = qs
            .append_tile(4, 1, 1, &big_tile)
            .expect_err("2*300 > 512 must reject");
        assert!(q_err.contains("PMTILES_QUOTA_EXCEEDED"), "got: {q_err}");
        drop(qs);

        // 3. Crafted gzip directory claiming > MAX_PMTILES_DIR_ENTRIES must reject BEFORE Vec alloc
        let mut huge_dir_raw = Vec::new();
        write_varint(&mut huge_dir_raw, (MAX_PMTILES_DIR_ENTRIES + 1) as u64);
        huge_dir_raw.resize((MAX_PMTILES_DIR_ENTRIES + 1) * 4 + huge_dir_raw.len(), 0);
        let huge_dir_gz = gzip_compress(&huge_dir_raw).unwrap();
        let dir_cap_err = deserialize_directory_with_compression(&huge_dir_gz, COMPRESSION_GZIP)
            .expect_err("directory exceeding entry cap must fail closed");
        assert!(
            dir_cap_err.contains("PMTILES_DIR_ENTRY_COUNT_EXCEEDED"),
            "got: {dir_cap_err}"
        );

        // 4. BoundedLeafDirCache evicts oldest entries by both count & total entry budget
        let mut lc = BoundedLeafDirCache::default();
        for idx in 0..8u64 {
            let chunk = Arc::new(vec![
                PmTilesDirEntry {
                    tile_id: idx,
                    offset: 0,
                    length: 1,
                    run_length: 1,
                };
                50_000
            ]);
            lc.insert_capped((idx, 1), chunk);
        }
        assert!(lc.total_entries <= MAX_LOCAL_PMTILES_LEAF_CACHE_ENTRIES);
        assert!(lc.get(&(0, 1)).is_none(), "oldest leaf must be evicted");
        assert!(lc.get(&(7, 1)).is_some(), "newest leaf retained");

        // 5. write_pmtiles_v3 rejects invalid z=27 BEFORE creating parent dir on disk
        let nested_bad_dir = dir.join("nonexistent_pmtiles_parent");
        let bad_z_err = write_pmtiles_v3(
            &[(27, 0, 0, dir.join("missing.png"))],
            &nested_bad_dir.join("out.pmtiles"),
            &PmTilesWriteMetadata {
                name: "bad",
                description: "bad",
                bounds_wgs84: [0.0, 0.0, 1.0, 1.0],
                center_zoom: 1,
                fallback_ext: "png",
            },
        )
        .expect_err("z=27 must fail validation");
        assert!(bad_z_err.contains("PMTILES"), "got: {bad_z_err}");
        assert!(
            !nested_bad_dir.exists(),
            "rejected z=27 must create zero parent directories"
        );

        // 6. Malformed non-empty PMTiles metadata fails closed instead of silently becoming {}
        let valid_tile = dir.join("ok_meta.png");
        fs::write(&valid_tile, &tile).unwrap();
        let meta_pmt = dir.join("bad_meta.pmtiles");
        write_pmtiles_v3(
            &[(3, 1, 1, &valid_tile)],
            &meta_pmt,
            &PmTilesWriteMetadata {
                name: "ValidName",
                description: "ValidDesc",
                bounds_wgs84: [110.0, 25.0, 120.0, 35.0],
                center_zoom: 3,
                fallback_ext: "png",
            },
        )
        .unwrap();
        let hdr_check = read_pmtiles_header(&meta_pmt).unwrap();
        assert!(hdr_check.metadata_len > 0);
        let mut pmt_bytes = fs::read(&meta_pmt).unwrap();
        let m_off = hdr_check.metadata_offset as usize;
        for b in &mut pmt_bytes[m_off..m_off + (hdr_check.metadata_len as usize)] {
            *b ^= 0xFF;
        }
        fs::write(&meta_pmt, &pmt_bytes).unwrap();
        let meta_err = inspect_and_register_local_pmtiles(&meta_pmt)
            .expect_err("corrupted non-empty metadata must fail closed");
        assert!(
            meta_err.contains("PMTILES_INVALID_METADATA"),
            "got: {meta_err}"
        );

        // 7. 10-byte overflowing varint ([0x80; 9] + 0x02) must fail closed (Major 8)
        let mut ovf_cur = 0usize;
        let ovf_bytes = [0x80, 0x80, 0x80, 0x80, 0x80, 0x80, 0x80, 0x80, 0x80, 0x02];
        let ovf_err = read_varint(&ovf_bytes, &mut ovf_cur).expect_err("varint >64b must overflow");
        assert!(
            ovf_err.contains("PMTILES_VARINT_OVERFLOW"),
            "got: {ovf_err}"
        );

        // 8. 135-byte forged PMTiles with tile_data_len=0 and 1 trailing byte must NOT read trailing byte (Major 8)
        let forged_sec_pmt = dir.join("forged_section.pmtiles");
        let mut forged = vec![0u8; 135];
        forged[0..7].copy_from_slice(b"PMTiles");
        forged[7] = 3;
        forged[8..16].copy_from_slice(&127u64.to_le_bytes()); // root_dir_offset = 127
        forged[16..24].copy_from_slice(&5u64.to_le_bytes()); // root_dir_len = 5
        forged[24..32].copy_from_slice(&132u64.to_le_bytes()); // metadata_offset = 132
        forged[32..40].copy_from_slice(&2u64.to_le_bytes()); // metadata_len = 2 ("{}")
        forged[40..48].copy_from_slice(&134u64.to_le_bytes()); // leaf_dirs_offset = 134
        forged[48..56].copy_from_slice(&0u64.to_le_bytes()); // leaf_dirs_len = 0
        forged[56..64].copy_from_slice(&134u64.to_le_bytes()); // tile_data_offset = 134
        forged[64..72].copy_from_slice(&0u64.to_le_bytes()); // tile_data_len = 0
        forged[97] = COMPRESSION_NONE;
        forged[98] = COMPRESSION_NONE;
        forged[99] = TILE_TYPE_PNG;
        forged[100] = 0;
        forged[101] = 0;
        forged[127..132].copy_from_slice(&[1, 0, 1, 1, 0]); // count=1, tile_id=0, run_length=1, length=1, offset=0
        forged[132..134].copy_from_slice(b"{}");
        forged[134] = 0xAA;
        fs::write(&forged_sec_pmt, &forged).unwrap();
        let forged_info = inspect_and_register_local_pmtiles(&forged_sec_pmt).unwrap();
        let forged_tile_err = read_registered_local_pmtiles_tile(&forged_info.archive_id, 0, 0, 0)
            .expect_err("tile entry outside tile_data_len must fail closed");
        assert!(
            forged_tile_err.contains("PMTILES_TILE_OUT_OF_SECTION"),
            "got: {forged_tile_err}"
        );

        // 9. Replacing registered archive on disk causes read_registered_local_pmtiles_tile to reject & evict (Major 9)
        let swap_pmt = dir.join("swap_target.pmtiles");
        write_pmtiles_v3(
            &[(3, 1, 1, &valid_tile)],
            &swap_pmt,
            &PmTilesWriteMetadata {
                name: "ArchiveA",
                description: "A",
                bounds_wgs84: [110.0, 25.0, 120.0, 35.0],
                center_zoom: 3,
                fallback_ext: "png",
            },
        )
        .unwrap();
        let swap_info = inspect_and_register_local_pmtiles(&swap_pmt).unwrap();
        assert!(
            read_registered_local_pmtiles_tile(&swap_info.archive_id, 3, 1, 1)
                .unwrap()
                .is_some()
        );
        let mut tile_b = tile.clone();
        tile_b.extend_from_slice(b"EXTRA_B");
        let valid_tile_b = dir.join("ok_meta_b.png");
        fs::write(&valid_tile_b, &tile_b).unwrap();
        let tmp_b_pmt = dir.join("archive_b.pmtiles");
        write_pmtiles_v3(
            &[(3, 1, 1, &valid_tile_b)],
            &tmp_b_pmt,
            &PmTilesWriteMetadata {
                name: "ArchiveB",
                description: "B",
                bounds_wgs84: [110.0, 25.0, 120.0, 35.0],
                center_zoom: 3,
                fallback_ext: "png",
            },
        )
        .unwrap();
        fs::rename(&tmp_b_pmt, &swap_pmt).unwrap();
        let swap_err = read_registered_local_pmtiles_tile(&swap_info.archive_id, 3, 1, 1)
            .expect_err("replaced archive must reject stale cached read");
        assert!(
            swap_err.contains("PMTILES_ARCHIVE_CHANGED"),
            "got: {swap_err}"
        );

        // 10. Streaming quota < hdr_len creates zero dir/scratch files, and oversized ckpt line rejects before allocation (Major 10 & MIN-1)
        let zero_side_dir = dir.join("pmt_quota_zero_side_effect");
        let q_err = PmTilesStreamingSession::open_or_resume_with_quota(
            &zero_side_dir.join("q.pmtiles"),
            "fp-q",
            false,
            10,
        )
        .err()
        .expect("hdr exceeding quota must fail");
        assert!(q_err.contains("PMTILES_QUOTA_EXCEEDED"), "got: {q_err}");
        assert!(
            !zero_side_dir.exists(),
            "rejected initial quota must create zero parent directories"
        );

        let ckpt_bad_out = dir.join("oversized_ckpt.pmtiles");
        fs::write(append_path_suffix(&ckpt_bad_out, ".blobs.tmp"), b"1234").unwrap();
        fs::write(
            append_path_suffix(&ckpt_bad_out, ".ckpt.jsonl"),
            vec![b'a'; MAX_PMTILES_CKPT_LINE_BYTES + 256],
        )
        .unwrap();
        let ckpt_err = PmTilesStreamingSession::open_or_resume_with_quota(
            &ckpt_bad_out,
            "fp-ckpt",
            true,
            1024 * 1024,
        )
        .err()
        .expect("oversized checkpoint line must reject");
        assert!(
            ckpt_err.contains("PMTILES_CKPT_OVERSIZED"),
            "got: {ckpt_err}"
        );

        // 11. Codex R6 Major 5 & Internal Minor 2: symlinks on .blobs.tmp / .ckpt.jsonl / .pmtiles
        // must fail closed without following or overwriting the symlink target.
        #[cfg(unix)]
        {
            let sym_pmt = dir.join("sym_resume.pmtiles");
            let mut sess1 = PmTilesStreamingSession::open_or_resume_with_quota(
                &sym_pmt,
                "fp-sym-res",
                true,
                1024 * 1024,
            )
            .unwrap();
            sess1.append_tile(2, 1, 1, &tile).unwrap();
            sess1.flush_checkpoint().unwrap();
            drop(sess1);

            let victim = dir.join("victim_secret.bin");
            fs::write(&victim, b"DO_NOT_TOUCH").unwrap();
            let blobs_p = append_path_suffix(&sym_pmt, ".blobs.tmp");
            let ckpt_p = append_path_suffix(&sym_pmt, ".ckpt.jsonl");
            fs::remove_file(&blobs_p).unwrap();
            std::os::unix::fs::symlink(&victim, &blobs_p).unwrap();
            let err_blobs = PmTilesStreamingSession::open_or_resume_with_quota(
                &sym_pmt,
                "fp-sym-res",
                true,
                1024 * 1024,
            )
            .err()
            .expect("symlinked .blobs.tmp must reject");
            assert!(
                err_blobs.contains("PMTILES_SCRATCH")
                    || err_blobs.contains("symlink")
                    || err_blobs.contains("符号链接"),
                "got: {err_blobs}"
            );
            assert_eq!(fs::read(&victim).unwrap(), b"DO_NOT_TOUCH");
            let _ = fs::remove_file(&blobs_p);
            fs::write(&blobs_p, &tile).unwrap();
            fs::remove_file(&ckpt_p).unwrap();
            std::os::unix::fs::symlink(&victim, &ckpt_p).unwrap();
            assert!(PmTilesStreamingSession::open_or_resume_with_quota(
                &sym_pmt,
                "fp-sym-res",
                true,
                1024 * 1024,
            )
            .is_err());
            assert_eq!(fs::read(&victim).unwrap(), b"DO_NOT_TOUCH");

            let sym_read = dir.join("sym_read.pmtiles");
            std::os::unix::fs::symlink(&swap_pmt, &sym_read).unwrap();
            assert!(read_pmtiles_metadata(&sym_read).is_err());
            assert!(read_pmtiles_tile(&sym_read, 3, 1, 1).is_err());
        }

        // 7. R7 Major 5: finalize() enforces max_archive_bytes including header+root+metadata+leaf_dirs and cleans scratch on error.
        let overflow_dir = dir.join("pmt_leaf_overflow");
        fs::create_dir_all(&overflow_dir).unwrap();
        let tiny_tile = vec![0x89, b'P', b'N', b'G', 0x0D, 0x0A, 0x1A, 0x0A, 1, 2, 3, 4];
        // Add enough distinct tiles/entries so with max_root_bytes = 64 leaf dirs push tile_data_offset above tight archive budget.
        let mut meas_s = PmTilesStreamingSession::open_or_resume_with_quota(
            &overflow_dir.join("probe.pmtiles"),
            "fp-probe",
            false,
            1024 * 1024,
        )
        .unwrap();
        for x in 0..40u32 {
            meas_s
                .append_tile(
                    10,
                    x * 2,
                    10,
                    &[
                        0x89,
                        b'P',
                        b'N',
                        b'G',
                        0x0D,
                        0x0A,
                        0x1A,
                        0x0A,
                        (x as u8).wrapping_add(1),
                    ],
                )
                .unwrap();
        }
        let mut seen_overhead = 0u64;
        let meas_sum = meas_s
            .finalize_with_quota_reserve(
                &PmTilesWriteMetadata {
                    name: "LeafProbe",
                    description: "Measure header+root+metadata+leaf_dirs overhead",
                    bounds_wgs84: [117.0, 31.5, 117.5, 32.0],
                    center_zoom: 10,
                    fallback_ext: "png",
                },
                64,
                |oh| {
                    seen_overhead = oh;
                    Ok(())
                },
            )
            .unwrap();
        assert!(meas_sum.leaf_dirs_len > 0);
        let expected_overhead = PMTILES_HEADER_LEN as u64
            + meas_sum.root_dir_len
            + meas_sum.leaf_dirs_len
            + (meas_sum.bytes
                - (PMTILES_HEADER_LEN as u64
                    + meas_sum.root_dir_len
                    + meas_sum.leaf_dirs_len
                    + (40 * 9)));
        assert_eq!(seen_overhead, expected_overhead);

        // Compute tight quota: large enough for append_tile (blobs*2 + ckpt) + small slack, smaller than total + tile_data_offset.
        let mut s_over = PmTilesStreamingSession::open_or_resume_with_quota(
            &overflow_dir.join("over.pmtiles"),
            "fp-over",
            false,
            1024 * 1024,
        )
        .unwrap();
        for x in 0..40u32 {
            s_over
                .append_tile(
                    10,
                    x * 2,
                    10,
                    &[
                        0x89,
                        b'P',
                        b'N',
                        b'G',
                        0x0D,
                        0x0A,
                        0x1A,
                        0x0A,
                        (x as u8).wrapping_add(1),
                    ],
                )
                .unwrap();
        }
        let append_peak = s_over.tile_data_len() * 2 + s_over.ckpt_bytes();
        drop(s_over);
        let _ = fs::remove_file(overflow_dir.join("over.pmtiles.blobs.tmp"));
        let _ = fs::remove_file(overflow_dir.join("over.pmtiles.ckpt.jsonl"));
        let _ = fs::remove_file(overflow_dir.join("over.pmtiles.pmtiles.lock"));

        let tight_cap = append_peak + (seen_overhead / 2);
        let over_pmt = overflow_dir.join("over_reject.pmtiles");
        let mut s_tight = PmTilesStreamingSession::open_or_resume_with_quota(
            &over_pmt, "fp-tight", false, tight_cap,
        )
        .unwrap();
        for x in 0..40u32 {
            s_tight
                .append_tile(
                    10,
                    x * 2,
                    10,
                    &[
                        0x89,
                        b'P',
                        b'N',
                        b'G',
                        0x0D,
                        0x0A,
                        0x1A,
                        0x0A,
                        (x as u8).wrapping_add(1),
                    ],
                )
                .unwrap();
        }
        let tight_err = s_tight
            .finalize(
                &PmTilesWriteMetadata {
                    name: "TightOverflow",
                    description: "Must fail max_archive_bytes check",
                    bounds_wgs84: [117.0, 31.5, 117.5, 32.0],
                    center_zoom: 10,
                    fallback_ext: "png",
                },
                64,
            )
            .expect_err(
                "finalize must reject when header+dirs+meta pushes peak above max_archive_bytes",
            );
        assert!(tight_err.contains("PMTILES_QUOTA_EXCEEDED"), "{tight_err}");
        assert!(!over_pmt.exists(), "rejected archive must not exist");
        assert!(
            !append_path_suffix(&over_pmt, ".blobs.tmp").exists(),
            "failed finalize must clean .blobs.tmp scratch"
        );
        assert!(
            !append_path_suffix(&over_pmt, ".ckpt.jsonl").exists(),
            "failed finalize must clean .ckpt.jsonl scratch"
        );

        let cb_pmt = overflow_dir.join("cb_reject.pmtiles");
        let mut s_cb = PmTilesStreamingSession::open_or_resume_with_quota(
            &cb_pmt,
            "fp-cb",
            false,
            1024 * 1024,
        )
        .unwrap();
        s_cb.append_tile(3, 1, 1, &tiny_tile).unwrap();
        let cb_err = s_cb
            .finalize_with_quota_reserve(
                &PmTilesWriteMetadata {
                    name: "CbReject",
                    description: "Callback rejection cleans scratch",
                    bounds_wgs84: [117.0, 31.5, 117.5, 32.0],
                    center_zoom: 3,
                    fallback_ext: "png",
                },
                PMTILES_MAX_ROOT_DIR_BYTES,
                |_| Err("CALLER_OVERHEAD_REJECT".to_owned()),
            )
            .expect_err("callback rejection must abort finalize");
        assert!(cb_err.contains("CALLER_OVERHEAD_REJECT"), "{cb_err}");
        assert!(!cb_pmt.exists());
        assert!(!append_path_suffix(&cb_pmt, ".blobs.tmp").exists());
        assert!(!append_path_suffix(&cb_pmt, ".ckpt.jsonl").exists());

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn test_r8_adversarial_pmtiles_caps_leaf_split_truncation_and_symlink_cleanup() {
        let dir = std::env::temp_dir().join(format!(
            "pmtiles_r8_adv_{}_{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap_or_default()
                .as_nanos()
        ));
        fs::create_dir_all(&dir).unwrap();
        let tiny_png = vec![0x89, b'P', b'N', b'G', 0x0D, 0x0A, 0x1A, 0x0A, 1, 2, 3];

        // 1. Truncated .blobs.tmp MUST preserve pre-existing .pmtiles and fail with PMTILES_SCRATCH_TRUNCATED
        let trunc_pmt = dir.join("preserve_existing.pmtiles");
        fs::write(&trunc_pmt, b"GOOD_EXISTING_PMTILES").unwrap();
        let mut s_trunc = PmTilesStreamingSession::open_or_resume_with_quota(
            &trunc_pmt,
            "fp-trunc",
            false,
            1024 * 1024,
        )
        .unwrap();
        s_trunc.append_tile(10, 5, 6, &tiny_png).unwrap();
        let blobs_path = append_path_suffix(&trunc_pmt, ".blobs.tmp");
        fs::OpenOptions::new()
            .write(true)
            .truncate(true)
            .open(&blobs_path)
            .unwrap();
        let trunc_err = s_trunc
            .finalize(
                &PmTilesWriteMetadata {
                    name: "TruncCheck",
                    description: "Should fail on truncated blobs scratch",
                    bounds_wgs84: [117.0, 31.5, 117.5, 32.0],
                    center_zoom: 10,
                    fallback_ext: "png",
                },
                PMTILES_MAX_ROOT_DIR_BYTES,
            )
            .expect_err("truncated .blobs.tmp must fail finalize");
        assert!(
            trunc_err.contains("PMTILES_SCRATCH_TRUNCATED"),
            "got: {trunc_err}"
        );
        assert_eq!(
            fs::read(&trunc_pmt).unwrap(),
            b"GOOD_EXISTING_PMTILES",
            "existing destination .pmtiles must remain intact after truncated scratch failure"
        );

        // 2. Oversized > 8 MiB tile MUST be rejected immediately by append_tile
        let cap_pmt = dir.join("cap_reject.pmtiles");
        let mut s_cap = PmTilesStreamingSession::open_or_resume_with_quota(
            &cap_pmt,
            "fp-cap",
            false,
            32 * 1024 * 1024,
        )
        .unwrap();
        let huge_tile = vec![0xAB; (MAX_PMTILES_TILE_BYTES as usize) + 1];
        let tile_err = s_cap
            .append_tile(10, 1, 1, &huge_tile)
            .expect_err("> 8 MiB tile must be rejected by append_tile");
        assert!(tile_err.contains("PMTILES_TILE_TOO_LARGE"), "{tile_err}");
        s_cap.append_tile(10, 1, 1, &tiny_png).unwrap();

        // 3. > 4 MiB uncompressed metadata MUST be rejected by finalize
        let huge_desc = "x".repeat(MAX_PMTILES_UNCOMPRESSED_META_BYTES + 1);
        let meta_err = s_cap
            .finalize(
                &PmTilesWriteMetadata {
                    name: "MetaOverflow",
                    description: &huge_desc,
                    bounds_wgs84: [117.0, 31.5, 117.5, 32.0],
                    center_zoom: 10,
                    fallback_ext: "png",
                },
                PMTILES_MAX_ROOT_DIR_BYTES,
            )
            .expect_err("> 4 MiB metadata must be rejected");
        assert!(
            meta_err.contains("PMTILES_METADATA_TOO_LARGE"),
            "{meta_err}"
        );

        // 4. 65,537 non-contiguous entries MUST split into readable leaf directories
        let leaf_pmt = dir.join("leaf_split_65537.pmtiles");
        let mut s_leaf = PmTilesStreamingSession::open_or_resume_with_quota(
            &leaf_pmt,
            "fp-leaf",
            false,
            32 * 1024 * 1024,
        )
        .unwrap();
        for i in 0..65_537u32 {
            s_leaf.append_tile(18, i * 2, 0, &tiny_png).unwrap();
        }
        let leaf_summary = s_leaf
            .finalize(
                &PmTilesWriteMetadata {
                    name: "LeafSplit",
                    description: "65537 alternating entries",
                    bounds_wgs84: [117.0, 31.5, 117.5, 32.0],
                    center_zoom: 18,
                    fallback_ext: "png",
                },
                PMTILES_MAX_ROOT_DIR_BYTES,
            )
            .expect("65,537 entries must succeed via leaf directory splitting");
        assert_eq!(leaf_summary.addressed_tiles_count, 65_537);
        assert_eq!(
            read_pmtiles_tile(&leaf_pmt, 18, 65_536 * 2, 0)
                .unwrap()
                .as_deref(),
            Some(tiny_png.as_slice()),
            "last tile in split leaf directory must be readable"
        );

        // 5. Swapped symlink parent on abort_and_cleanup_scratch must NOT delete files inside symlink target
        #[cfg(unix)]
        {
            use std::os::unix::fs::symlink;
            let victim_dir = dir.join("victim_dir");
            fs::create_dir_all(&victim_dir).unwrap();
            let victim_blobs = victim_dir.join("sym_clean.pmtiles.blobs.tmp");
            let victim_ckpt = victim_dir.join("sym_clean.pmtiles.ckpt.jsonl");
            fs::write(&victim_blobs, b"KEEP_VICTIM_BLOB").unwrap();
            fs::write(&victim_ckpt, b"KEEP_VICTIM_CKPT").unwrap();

            let staging_dir = dir.join("swap_stage");
            fs::create_dir_all(&staging_dir).unwrap();
            let sym_pmt = staging_dir.join("sym_clean.pmtiles");
            let sess = PmTilesStreamingSession::open_or_resume_with_quota(
                &sym_pmt,
                "fp-sym",
                false,
                1024 * 1024,
            )
            .unwrap();
            fs::remove_dir_all(&staging_dir).unwrap();
            symlink(&victim_dir, &staging_dir).unwrap();
            sess.abort_and_cleanup_scratch();
            assert_eq!(
                fs::read(&victim_blobs).unwrap(),
                b"KEEP_VICTIM_BLOB",
                "abort_and_cleanup_scratch must use anchored dir_fd and never delete via swapped symlink parent"
            );
            assert_eq!(
                fs::read(&victim_ckpt).unwrap(),
                b"KEEP_VICTIM_CKPT",
                "abort_and_cleanup_scratch must never delete .ckpt.jsonl via swapped symlink parent"
            );
        }

        // 6. Unix lockfile unlink-inode race: unlink by Drop only removes the exact locked inode
        #[cfg(unix)]
        {
            let race_dir = dir.join("lock_inode_race");
            fs::create_dir_all(&race_dir).unwrap();
            let target = race_dir.join("out.pmtiles");
            let lock_path = race_dir.join("out.pmtiles.pmtiles.lock");
            let guard = PmTilesTargetLockGuard::acquire(&target).unwrap();
            assert!(lock_path.exists());
            // Another opener attempting lock while guard holds flock sees Contended (or Cannot acquire)
            let Err(err) = PmTilesTargetLockGuard::acquire(&target) else {
                panic!("contended lockfile must fail immediately");
            };
            assert!(
                err.contains("PMTILES_CONCURRENT_WRITE_LOCKED"),
                "unexpected lock error: {err}"
            );
            // If path was replaced underneath by an external inode while guard ran, Drop must NOT unlink new inode
            let replacement = race_dir.join("replacement.lock");
            fs::write(&replacement, b"NEW_INODE").unwrap();
            fs::rename(&replacement, &lock_path).unwrap();
            drop(guard);
            assert!(
                lock_path.exists(),
                "PmTilesTargetLockGuard::drop must NOT unlink replacement inode when dev/ino changed"
            );
            let _ = fs::remove_file(&lock_path);
        }

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn r10_write_pmtiles_v3_acquires_target_lock_and_blocks_contended_writer() {
        let dir = test_temp_dir("r10_write_pmtiles_v3_lock");
        let tile_path = dir.join("0_0_0.png");
        let tiny_png = [
            0x89u8, b'P', b'N', b'G', 0x0D, 0x0A, 0x1A, 0x0A, 0, 0, 0, 0x0D, b'I', b'H', b'D',
            b'R', 0, 0, 0, 1, 0, 0, 0, 1, 8, 2, 0, 0, 0, 0x90, 0x77, 0x53, 0xDE, 0, 0, 0, 0, b'I',
            b'E', b'N', b'D', 0xAE, 0x42, 0x60, 0x82,
        ];
        fs::write(&tile_path, tiny_png).unwrap();

        let target = dir.join("locked.pmtiles");
        fs::write(&target, b"PREEXISTING_ARCHIVE").unwrap();
        let meta = PmTilesWriteMetadata {
            name: "LockCheck",
            description: "lock contention check",
            bounds_wgs84: [117.0, 31.5, 117.5, 32.0],
            center_zoom: 2,
            fallback_ext: "png",
        };

        let guard = PmTilesTargetLockGuard::acquire(&target).unwrap();
        let err = write_pmtiles_v3_with_root_limit(
            &[(0, 0, 0, tile_path.as_path())],
            &target,
            &meta,
            PMTILES_MAX_ROOT_DIR_BYTES,
        )
        .expect_err("write_pmtiles_v3_with_root_limit must fail while target lock is held");
        assert!(
            err.contains("PMTILES_CONCURRENT_WRITE_LOCKED"),
            "unexpected contended error: {err}"
        );
        assert_eq!(
            fs::read(&target).unwrap(),
            b"PREEXISTING_ARCHIVE",
            "contended write must not alter preexisting PMTiles target"
        );

        drop(guard);
        let summary = write_pmtiles_v3_with_root_limit(
            &[(0, 0, 0, tile_path.as_path())],
            &target,
            &meta,
            PMTILES_MAX_ROOT_DIR_BYTES,
        )
        .expect("write_pmtiles_v3_with_root_limit must succeed once lock guard is released");
        assert_eq!(summary.addressed_tiles_count, 1);
        assert_ne!(fs::read(&target).unwrap(), b"PREEXISTING_ARCHIVE");

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn r11_finalize_preserves_scratch_on_post_promote_uncertain_error() {
        assert!(PmTilesStreamingSession::should_preserve_scratch_on_finalize_err(
            "PMTILES_RENAME: POST_PROMOTE_SYNC_DIR_UNCERTAIN (destination replaced; backup preserved): EIO"
        ));
        assert!(
            PmTilesStreamingSession::should_preserve_scratch_on_finalize_err(
                "PMTILES_RENAME: DEST_INODE_MISMATCH_AFTER_PROMOTE (backup preserved)"
            )
        );
        assert!(
            !PmTilesStreamingSession::should_preserve_scratch_on_finalize_err(
                "PMTILES_RENAME: RENAME_FAILED: ENOENT"
            ),
            "pre-promote rename failures must still clean scratch files"
        );
        assert!(
            !PmTilesStreamingSession::should_preserve_scratch_on_finalize_err(
                "PMTILES_RENAME: SYNC_DIR_FAILED (reverted): EIO"
            ),
            "reverted directory sync failures do not preserve dirty scratch"
        );
    }
}
